//! Kênh điều khiển qua Named Pipe giữa desktop/công cụ dòng lệnh và service.
//!
//! Bảo vệ:
//!
//! * pipe được tạo với `PIPE_REJECT_REMOTE_CLIENTS` và ACL từ chối token đăng
//!   nhập qua mạng, nên chỉ tiến trình trên chính máy này nối được;
//! * danh tính máy khách do Windows xác nhận qua token của kết nối, không dựa vào
//!   bất kỳ dữ liệu nào máy khách tự khai;
//! * mọi yêu cầu thay đổi cấu hình, tài khoản hay quyền đều bị từ chối nếu máy
//!   khách không phải quản trị viên cục bộ đã nâng quyền. Riêng chế độ console
//!   (phát triển) cho phép chính người dùng đã chạy tiến trình service.

use std::io;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::sync::Arc;
use std::time::Duration;

use fyle_shared::frame::{read_frame, write_frame, FrameError};
use fyle_shared::{
    codes, CallerInfo, ClientFrame, Event, IpcError, Request, Response, RunMode, ServerFrame,
    PROTOCOL_VERSION,
};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{broadcast, mpsc, watch};

use crate::app::App;
use crate::winsec::{self, SecurityDescriptor};

/// Số máy khách điều khiển đồng thời tối đa.
const MAX_CLIENTS: usize = 32;
const PIPE_BUFFER: u32 = 64 * 1024;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const ERROR_PIPE_BUSY: i32 = 231;

pub struct IpcServer {
    app: Arc<App>,
    pipe_name: String,
    security: SecurityDescriptor,
    first: Option<NamedPipeServer>,
}

impl IpcServer {
    /// Tạo pipe. Thất bại nếu đã có tiến trình khác giữ tên này, kể cả một bản
    /// service khác đang chạy.
    pub fn bind(app: Arc<App>, pipe_name: &str) -> io::Result<Self> {
        let security = winsec::pipe_security(&app.identity.sid)?;
        let mut server = Self {
            app,
            pipe_name: pipe_name.to_string(),
            security,
            first: None,
        };
        server.first = Some(server.create_instance(true)?);
        tracing::info!(pipe = %server.pipe_name, "kênh điều khiển đã mở");
        Ok(server)
    }

    fn create_instance(&self, first: bool) -> io::Result<NamedPipeServer> {
        let mut options = ServerOptions::new();
        options
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(MAX_CLIENTS)
            .in_buffer_size(PIPE_BUFFER)
            .out_buffer_size(PIPE_BUFFER);
        // SAFETY: con trỏ SECURITY_ATTRIBUTES hợp lệ chừng nào `self.security` còn sống,
        // và CreateNamedPipe sao chép descriptor trước khi trả về.
        unsafe {
            options.create_with_security_attributes_raw(
                &self.pipe_name,
                self.security.attributes_ptr(),
            )
        }
    }

    /// Nhận kết nối cho tới khi `shutdown` báo dừng.
    pub async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        let mut pending = self.first.take();
        loop {
            let server = match pending.take() {
                Some(server) => server,
                None => match self.create_instance(false) {
                    Ok(server) => server,
                    Err(err) => {
                        // Hết số kết nối cho phép: đợi một máy khách rời đi.
                        if err.raw_os_error() != Some(ERROR_PIPE_BUSY) {
                            tracing::warn!(error = %err, "không tạo được kết nối pipe mới");
                        }
                        tokio::select! {
                            _ = shutdown.changed() => break,
                            () = tokio::time::sleep(Duration::from_millis(200)) => continue,
                        }
                    }
                },
            };
            tokio::select! {
                _ = shutdown.changed() => break,
                connected = server.connect() => match connected {
                    Ok(()) => {
                        tokio::spawn(serve_client(self.app.clone(), server));
                    }
                    Err(err) => tracing::debug!(error = %err, "máy khách pipe bỏ kết nối"),
                },
            }
        }
        tracing::info!(pipe = %self.pipe_name, "kênh điều khiển đã đóng");
    }
}

fn response_frame(id: u64, result: Result<Response, IpcError>) -> ServerFrame {
    ServerFrame::Response {
        id,
        outcome: result.into(),
    }
}

async fn serve_client(app: Arc<App>, pipe: NamedPipeServer) {
    // RawHandle không `Send`; giữ dưới dạng số nguyên qua các điểm await.
    let raw_handle = pipe.as_raw_handle() as usize;
    let (mut reader, mut writer) = tokio::io::split(pipe);

    // Yêu cầu đầu tiên phải là Hello. Windows chỉ cho xác minh danh tính sau khi
    // đã đọc dữ liệu từ pipe.
    let first = match tokio::time::timeout(HELLO_TIMEOUT, read_frame::<_, ClientFrame>(&mut reader))
        .await
    {
        Ok(Ok(frame)) => frame,
        _ => return,
    };
    let caller = match winsec::identify_pipe_client(raw_handle as RawHandle) {
        Ok(caller) => caller,
        Err(err) => {
            tracing::warn!(error = %err, "không xác minh được danh tính máy khách pipe");
            let reply = response_frame(
                first.id,
                Err(IpcError::internal(
                    "the caller identity could not be verified",
                )),
            );
            let _ = write_frame(&mut writer, &reply).await;
            return;
        }
    };
    let caller_info = CallerInfo {
        user: caller.identity.account.clone(),
        is_admin: caller.is_admin,
        can_administer: caller.is_admin || (app.mode == RunMode::Console && caller.is_service_user),
    };

    let hello = match &first.request {
        Request::Hello {
            protocol_version, ..
        } if *protocol_version == PROTOCOL_VERSION => Ok(Response::Hello {
            protocol_version: PROTOCOL_VERSION,
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            caller: caller_info.clone(),
        }),
        Request::Hello {
            protocol_version, ..
        } => Err(IpcError::new(
            codes::UNSUPPORTED_VERSION,
            format!("service speaks protocol {PROTOCOL_VERSION}, client speaks {protocol_version}"),
        )),
        _ => Err(IpcError::new(
            codes::HELLO_REQUIRED,
            "the first request must be hello",
        )),
    };
    let accepted = hello.is_ok();
    if write_frame(&mut writer, &response_frame(first.id, hello))
        .await
        .is_err()
        || !accepted
    {
        return;
    }
    if let Request::Hello { client, .. } = &first.request {
        tracing::debug!(user = %caller_info.user, admin = caller_info.is_admin, client = %client,
            "máy khách điều khiển đã kết nối");
    }

    // Một tác vụ ghi duy nhất để phản hồi và sự kiện không xen vào nhau.
    let (out_tx, mut out_rx) = mpsc::channel::<ServerFrame>(256);
    let writer_task = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            if write_frame(&mut writer, &frame).await.is_err() {
                break;
            }
        }
    });

    let forwarder = tokio::spawn(forward_events(app.clone(), app.subscribe(), out_tx.clone()));

    loop {
        match read_frame::<_, ClientFrame>(&mut reader).await {
            Ok(frame) => {
                let result = app.handle(frame.request, &caller_info).await;
                if out_tx.send(response_frame(frame.id, result)).await.is_err() {
                    break;
                }
            }
            Err(FrameError::Closed) => break,
            Err(err) => {
                tracing::debug!(error = %err, "khung IPC không hợp lệ, đóng kết nối");
                break;
            }
        }
    }
    forwarder.abort();
    drop(out_tx);
    let _ = writer_task.await;
}

/// Chuyển sự kiện của service tới một máy khách. Máy khách đọc chậm đến mức bỏ lỡ
/// sự kiện sẽ nhận lại toàn bộ trạng thái hiện hành.
async fn forward_events(
    app: Arc<App>,
    mut events: broadcast::Receiver<(u64, Event)>,
    out: mpsc::Sender<ServerFrame>,
) {
    loop {
        let batch = match events.recv().await {
            Ok(item) => vec![item],
            Err(broadcast::error::RecvError::Lagged(_)) => {
                // Lấy số thứ tự trước khi đọc trạng thái (xem `App::current_seq`).
                let seq = app.current_seq();
                let mut resync = vec![
                    (
                        seq,
                        Event::Status {
                            status: Box::new(app.status()),
                        },
                    ),
                    (seq, Event::Live { live: app.live() }),
                ];
                let state = app.clone();
                let lists = tokio::task::spawn_blocking(move || {
                    (state.accounts_view(), state.folders_view())
                })
                .await;
                if let Ok((Ok(accounts), Ok(folders))) = lists {
                    resync.push((seq, Event::Accounts { accounts }));
                    resync.push((seq, Event::Folders { folders }));
                }
                resync
            }
            Err(broadcast::error::RecvError::Closed) => break,
        };
        for (seq, event) in batch {
            if out.send(ServerFrame::Event { seq, event }).await.is_err() {
                return;
            }
        }
    }
}
