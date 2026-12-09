//! Client của kênh điều khiển, dùng chung cho desktop và công cụ dòng lệnh.
//!
//! Client mở pipe ở mức `SECURITY_IDENTIFICATION` (mặc định của tokio) nên phía
//! service chỉ xác minh được danh tính chứ không thể hành động thay người dùng.
//! Trước khi gửi dữ liệu, client kiểm tra chủ sở hữu của pipe để tránh việc một
//! tiến trình không đáng tin tạo sẵn pipe cùng tên rồi giả làm service.

use std::collections::HashMap;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{ReadHalf, WriteHalf};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::{mpsc, oneshot};

use crate::frame::{read_frame, write_frame, FrameError};
use crate::model::CallerInfo;
use crate::protocol::{ClientFrame, Event, IpcError, Request, Response, ServerFrame};
use crate::PROTOCOL_VERSION;

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;

/// Thời gian chờ tối đa cho một yêu cầu. Mọi yêu cầu của service đều trả lời nhanh;
/// thao tác dài như dừng máy chủ kiểu "đợi" chỉ khởi động rồi báo tiến độ qua sự kiện.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("FyleServer service is not running (control pipe not found)")]
    NotRunning,
    #[error("access to the FyleServer control pipe was denied")]
    AccessDenied,
    #[error("the control pipe is owned by an untrusted account")]
    UntrustedServer,
    #[error("connection to the service was lost")]
    Disconnected,
    #[error("the service did not answer in time")]
    Timeout,
    #[error("the service speaks protocol version {server}, this client speaks {client}")]
    Incompatible { server: u32, client: u32 },
    #[error(transparent)]
    Api(#[from] IpcError),
    #[error("{0}")]
    Frame(FrameError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl From<FrameError> for ClientError {
    fn from(err: FrameError) -> Self {
        match err {
            FrameError::Closed => ClientError::Disconnected,
            other => ClientError::Frame(other),
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Response, IpcError>>>>>;

/// Thông tin service trả về khi bắt tay.
#[derive(Clone, Debug)]
pub struct HelloInfo {
    pub server_version: String,
    pub protocol_version: u32,
    pub caller: CallerInfo,
}

pub struct IpcClient {
    writer: tokio::sync::Mutex<WriteHalf<NamedPipeClient>>,
    pending: Pending,
    next_id: AtomicU64,
    hello: HelloInfo,
}

impl IpcClient {
    /// Nối tới service, xác minh chủ pipe và bắt tay. Trả về client cùng luồng sự kiện.
    /// Luồng sự kiện kết thúc khi mất kết nối.
    pub async fn connect(
        pipe_name: &str,
        client_name: &str,
    ) -> Result<(Arc<IpcClient>, mpsc::UnboundedReceiver<(u64, Event)>), ClientError> {
        let pipe = open_pipe(pipe_name).await?;
        verify_server_owner(&pipe)?;

        let (reader, writer) = tokio::io::split(pipe);
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        tokio::spawn(read_loop(reader, pending.clone(), event_tx));

        let mut client = IpcClient {
            writer: tokio::sync::Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
            hello: HelloInfo {
                server_version: String::new(),
                protocol_version: 0,
                caller: CallerInfo {
                    user: String::new(),
                    is_admin: false,
                    can_administer: false,
                },
            },
        };

        let response = client
            .request(Request::Hello {
                protocol_version: PROTOCOL_VERSION,
                client: client_name.to_string(),
            })
            .await?;
        match response {
            Response::Hello {
                protocol_version,
                server_version,
                caller,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    return Err(ClientError::Incompatible {
                        server: protocol_version,
                        client: PROTOCOL_VERSION,
                    });
                }
                client.hello = HelloInfo {
                    server_version,
                    protocol_version,
                    caller,
                };
            }
            _ => {
                return Err(ClientError::Api(IpcError::internal(
                    "unexpected response to hello",
                )))
            }
        }
        Ok((Arc::new(client), event_rx))
    }

    pub fn hello(&self) -> &HelloInfo {
        &self.hello
    }

    pub async fn request(&self, request: Request) -> Result<Response, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);

        let frame = ClientFrame { id, request };
        let write_result = {
            let mut writer = self.writer.lock().await;
            write_frame(&mut *writer, &frame).await
        };
        if let Err(err) = write_result {
            self.pending.lock().unwrap().remove(&id);
            return Err(err.into());
        }

        match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(result)) => result.map_err(ClientError::Api),
            Ok(Err(_)) => Err(ClientError::Disconnected),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(ClientError::Timeout)
            }
        }
    }
}

async fn read_loop(
    mut reader: ReadHalf<NamedPipeClient>,
    pending: Pending,
    events: mpsc::UnboundedSender<(u64, Event)>,
) {
    loop {
        match read_frame::<_, ServerFrame>(&mut reader).await {
            Ok(ServerFrame::Response { id, outcome }) => {
                if let Some(tx) = pending.lock().unwrap().remove(&id) {
                    let _ = tx.send(outcome.into());
                }
            }
            Ok(ServerFrame::Event { seq, event }) => {
                // Không còn ai nghe sự kiện thì vẫn tiếp tục đọc để phục vụ các yêu cầu.
                let _ = events.send((seq, event));
            }
            Err(_) => break,
        }
    }
    // Hủy các yêu cầu đang chờ: người gọi nhận `Disconnected`.
    pending.lock().unwrap().clear();
}

async fn open_pipe(pipe_name: &str) -> Result<NamedPipeClient, ClientError> {
    let mut attempts = 0;
    loop {
        match ClientOptions::new().open(pipe_name) {
            Ok(pipe) => return Ok(pipe),
            Err(err) => match err.raw_os_error() {
                Some(ERROR_FILE_NOT_FOUND) => return Err(ClientError::NotRunning),
                Some(ERROR_ACCESS_DENIED) => return Err(ClientError::AccessDenied),
                Some(ERROR_PIPE_BUSY) if attempts < 40 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                _ => return Err(ClientError::Io(err)),
            },
        }
    }
}

/// Chỉ tin pipe do SYSTEM, LocalService, nhóm Administrators hoặc chính người dùng
/// hiện tại (chế độ console) tạo ra.
fn verify_server_owner(pipe: &NamedPipeClient) -> Result<(), ClientError> {
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows::Win32::Security::{
        IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalServiceSid, WinLocalSystemSid,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };

    let handle = HANDLE(pipe.as_raw_handle());
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: các con trỏ ra trỏ tới biến cục bộ hợp lệ; descriptor được giải phóng bên dưới.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(ClientError::Io(std::io::Error::from_raw_os_error(
            rc.0 as i32,
        )));
    }

    // SAFETY: `owner` trỏ vào trong `descriptor`, còn hợp lệ cho tới khi LocalFree.
    let trusted = unsafe {
        IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
            || IsWellKnownSid(owner, WinLocalServiceSid).as_bool()
            || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool()
            || is_current_user(owner)
    };
    // SAFETY: descriptor do GetSecurityInfo cấp phát bằng LocalAlloc.
    unsafe {
        LocalFree(Some(HLOCAL(descriptor.0)));
    }

    if trusted {
        Ok(())
    } else {
        Err(ClientError::UntrustedServer)
    }
}

/// So sánh một SID với SID người dùng của tiến trình hiện tại.
///
/// # Safety
/// `sid` phải trỏ tới một SID hợp lệ.
unsafe fn is_current_user(sid: windows::Win32::Security::PSID) -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = HANDLE::default();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
        return false;
    }
    // TOKEN_USER kèm SID tối đa 68 byte; 256 byte căn theo 8 là dư.
    let mut buffer = [0u64; 32];
    let mut returned = 0u32;
    let ok = GetTokenInformation(
        token,
        TokenUser,
        Some(buffer.as_mut_ptr().cast()),
        std::mem::size_of_val(&buffer) as u32,
        &mut returned,
    )
    .is_ok();
    let _ = CloseHandle(token);
    if !ok {
        return false;
    }
    let user = &*(buffer.as_ptr() as *const TOKEN_USER);
    EqualSid(sid, user.User.Sid).is_ok()
}
