//! Lớp đệm giữa kênh SSH và vòng xử lý SFTP.
//!
//! Vòng xử lý SFTP làm tuần tự: đọc một yêu cầu, xử lý, ghi phản hồi. Khi máy khách
//! gửi dồn nhiều yêu cầu (pipelining) trong lúc đang tải xuống, phản hồi lớn có thể
//! phải đợi máy khách mở thêm cửa sổ SSH. Nếu trong lúc đợi không ai đọc hàng đợi
//! của kênh, hàng đợi đầy và vòng lặp của phiên SSH bị chặn, không xử lý được chính
//! gói mở cửa sổ đang chờ: cả hai bên kẹt vĩnh viễn.
//!
//! Lớp này tránh điều đó bằng một tác vụ bơm luôn rút dữ liệu khỏi kênh SSH vào
//! một ống trong bộ nhớ có giới hạn dung lượng. Nó cũng gắn mọi thao tác đọc/ghi
//! với tín hiệu hủy của phiên, để khi phiên kết thúc (mất kết nối, bị ngắt, máy
//! chủ dừng) vòng xử lý SFTP thoát ngay và các tệp đang mở được kết thúc đúng cách
//! thay vì treo trong một thao tác ghi không bao giờ hoàn tất.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use russh::server::Msg;
use russh::{Channel, ChannelStream};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, SimplexStream, WriteHalf,
};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

/// Dung lượng yêu cầu chờ xử lý tối đa giữ trong bộ nhớ cho mỗi kênh. Vượt mức
/// này thì bơm dừng đọc và áp lực ngược truyền về TCP.
const PIPE_CAPACITY: usize = 4 * 1024 * 1024;
const PUMP_BUFFER: usize = 64 * 1024;

/// Luồng dữ liệu của một kênh SFTP, đã chống kẹt và hủy được.
pub struct GuardedStream {
    reader: ReadHalf<SimplexStream>,
    writer: WriteHalf<ChannelStream<Msg>>,
    cancelled: Pin<Box<WaitForCancellationFutureOwned>>,
    /// Hủy khi luồng này bị bỏ để tác vụ bơm dừng theo.
    channel_token: CancellationToken,
}

impl GuardedStream {
    /// Bọc một kênh phiên SSH. `session_cancel` được kích hoạt khi phiên kết thúc.
    pub fn new(channel: Channel<Msg>, session_cancel: &CancellationToken) -> Self {
        let channel_token = session_cancel.child_token();
        let (mut source, writer) = tokio::io::split(channel.into_stream());
        let (reader, mut sink) = tokio::io::simplex(PIPE_CAPACITY);

        let pump_token = channel_token.clone();
        tokio::spawn(async move {
            let mut buffer = vec![0u8; PUMP_BUFFER];
            loop {
                let read = tokio::select! {
                    () = pump_token.cancelled() => break,
                    read = source.read(&mut buffer) => read,
                };
                match read {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let forwarded = tokio::select! {
                            () = pump_token.cancelled() => break,
                            written = sink.write_all(&buffer[..count]) => written,
                        };
                        if forwarded.is_err() {
                            break;
                        }
                    }
                }
            }
            // Báo hết dữ liệu cho vòng xử lý SFTP.
            let _ = sink.shutdown().await;
        });

        Self {
            reader,
            writer,
            cancelled: Box::pin(channel_token.clone().cancelled_owned()),
            channel_token,
        }
    }

    fn is_cancelled(&mut self, cx: &mut Context<'_>) -> bool {
        self.channel_token.is_cancelled() || self.cancelled.as_mut().poll(cx).is_ready()
    }
}

impl Drop for GuardedStream {
    fn drop(&mut self) {
        self.channel_token.cancel();
    }
}

impl AsyncRead for GuardedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.is_cancelled(cx) {
            // Trả về "hết dữ liệu" để vòng xử lý SFTP kết thúc êm.
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.reader).poll_read(cx, buf)
    }
}

impl AsyncWrite for GuardedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.is_cancelled(cx) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        Pin::new(&mut self.writer).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.is_cancelled(cx) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        Pin::new(&mut self.writer).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.is_cancelled(cx) {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}
