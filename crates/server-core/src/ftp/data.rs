//! Luồng TCP hoặc TLS của FTP và việc mở kết nối dữ liệu.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio_rustls::server::TlsStream;

use crate::net::bind_exclusive;

/// Sau khi gửi xong, giữ kết nối dữ liệu mở tối đa chừng này để máy khách kịp đọc hết và tự đóng.
const LINGER: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
/// Sau một bản ghi TLS không hợp lệ, đợi tối đa chừng này để thấy máy khách đóng kết nối.
const UNCLEAN_END_GRACE: Duration = Duration::from_millis(500);

/// Kết nối điều khiển hoặc dữ liệu, có hoặc không có TLS.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
    /// Đang được nâng cấp lên TLS hoặc đã đóng.
    Closed,
}

impl Stream {
    pub fn is_tls(&self) -> bool {
        matches!(self, Stream::Tls(_))
    }

    /// Sau một lỗi đọc trên kết nối TLS: có phải phía bên kia đã đóng kết nối, chỉ là
    /// không kết thúc TLS đúng cách?
    ///
    /// Nhiều máy khách không gửi được close_notify hợp lệ khi đóng kết nối dữ liệu. curl
    /// với Schannel chẳng hạn, khi bộ đệm gửi còn đầy (mạng chậm hơn máy khách), bỏ qua
    /// close_notify hoặc gửi một close_notify sai số thứ tự (không giải mã được) rồi đóng.
    /// Mọi bản ghi dữ liệu trước đó vẫn đã được xác thực đầy đủ.
    pub async fn peer_finished_uncleanly(&self, error: &io::Error) -> bool {
        let Stream::Tls(stream) = self else {
            return false;
        };
        match error.kind() {
            // TCP đã đóng mà không có close_notify.
            io::ErrorKind::UnexpectedEof => true,
            // Bản ghi cuối không hợp lệ: chỉ chấp nhận nếu sau nó máy khách không gửi gì thêm
            // và đã đóng kết nối.
            io::ErrorKind::InvalidData => {
                let tcp = stream.get_ref().0;
                let closed = async {
                    let mut scratch = [0u8; 256];
                    loop {
                        match tcp.try_read(&mut scratch) {
                            Ok(0) => return true,
                            // Vẫn còn dữ liệu đến: bản ghi hỏng nằm giữa chừng.
                            Ok(_) => return false,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                if tcp.readable().await.is_err() {
                                    return false;
                                }
                            }
                            // Máy khách đã đóng socket từ trước: cảnh báo TLS mà máy chủ vừa gửi
                            // lại bị hệ điều hành của nó trả bằng RST.
                            Err(error) => {
                                return matches!(
                                    error.kind(),
                                    io::ErrorKind::ConnectionReset
                                        | io::ErrorKind::ConnectionAborted
                                        | io::ErrorKind::BrokenPipe
                                )
                            }
                        }
                    }
                };
                tokio::time::timeout(UNCLEAN_END_GRACE, closed)
                    .await
                    .unwrap_or(false)
            }
            _ => false,
        }
    }
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "the connection is closed")
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
            Stream::Closed => Poll::Ready(Err(closed())),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
            Stream::Closed => Poll::Ready(Err(closed())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
            Stream::Closed => Poll::Ready(Err(closed())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
            Stream::Closed => Poll::Ready(Ok(())),
        }
    }
}

/// Kết thúc phía gửi sau khi đã ghi hết dữ liệu: đẩy bộ đệm, gửi TLS close_notify
/// (nếu có) và FIN. Kết nối được giữ ở nền cho tới khi máy khách đóng: đóng ngay
/// trong lúc máy khách còn gửi (ví dụ close_notify của nó) khiến hệ điều hành trả
/// RST, và RST có thể xóa phần dữ liệu máy khách chưa kịp đọc.
pub async fn finish_sending(mut stream: Stream) -> io::Result<()> {
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, stream.shutdown()).await {
        Ok(result) => result?,
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "shutdown timed out",
            ))
        }
    }
    tokio::spawn(async move {
        let mut sink = [0u8; 1024];
        let drain = async { while matches!(stream.read(&mut sink).await, Ok(read) if read > 0) {} };
        let _ = tokio::time::timeout(LINGER, drain).await;
    });
    Ok(())
}

/// Đáp lại close_notify của máy khách rồi đóng kết nối dữ liệu sau một lượt tải lên.
pub async fn finish_receiving(mut stream: Stream) {
    if stream.is_tls() {
        let _ = tokio::time::timeout(Duration::from_secs(2), stream.shutdown()).await;
    }
}

/// Nơi kết nối dữ liệu kế tiếp sẽ được mở.
pub enum Endpoint {
    None,
    /// Máy chủ chờ máy khách kết nối tới (PASV, EPSV).
    Passive(TcpListener),
    /// Máy chủ kết nối tới máy khách (PORT, EPRT).
    Active(SocketAddr),
}

/// Mở socket chờ kết nối dữ liệu trên `ip`, lấy cổng trong dải `ports` (tính cả
/// hai đầu) hoặc để hệ điều hành chọn khi không có dải.
pub fn bind_passive(ip: IpAddr, ports: Option<(u16, u16)>) -> io::Result<TcpListener> {
    let Some((low, high)) = ports else {
        return bind_exclusive(SocketAddr::new(ip, 0), 4);
    };
    let span = u32::from(high.saturating_sub(low)) + 1;
    let start = rand::random::<u32>() % span;
    let mut last = None;
    for step in 0..span {
        let port = low + ((start + step) % span) as u16;
        // Cổng đang bận (kể cả do một kết nối dữ liệu cũ chưa đóng hẳn): thử cổng kế.
        match bind_exclusive(SocketAddr::new(ip, port), 4) {
            Ok(listener) => return Ok(listener),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "no passive port")))
}

/// Nhận kết nối dữ liệu từ đúng địa chỉ của máy khách. Kết nối từ địa chỉ khác
/// bị bỏ: nếu không, máy khác có thể chen vào lấy hoặc gửi dữ liệu thay máy khách.
pub async fn accept_from(listener: &TcpListener, peer: IpAddr) -> io::Result<TcpStream> {
    loop {
        let (stream, address) = listener.accept().await?;
        if address.ip().to_canonical() == peer.to_canonical() {
            return Ok(stream);
        }
        tracing::warn!(expected = %peer, got = %address, "bỏ kết nối dữ liệu FTP từ địa chỉ lạ");
    }
}

/// Kết nối từ địa chỉ của máy chủ tới cổng dữ liệu mà máy khách đã khai (chế độ chủ động).
pub async fn connect_active(local: IpAddr, target: SocketAddr) -> io::Result<TcpStream> {
    let socket = if target.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    if local.is_ipv4() == target.is_ipv4() {
        socket.bind(SocketAddr::new(local, 0))?;
    }
    socket.connect(target).await
}

/// Đọc tham số `h1,h2,h3,h4,p1,p2` của lệnh PORT.
pub fn parse_port(argument: &str) -> Option<SocketAddr> {
    let numbers = argument
        .split(',')
        .map(|part| part.trim().parse::<u8>().ok())
        .collect::<Option<Vec<u8>>>()?;
    let [a, b, c, d, high, low] = numbers[..] else {
        return None;
    };
    Some(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(a, b, c, d)),
        u16::from(high) << 8 | u16::from(low),
    ))
}

/// Đọc tham số `|1|địa chỉ|cổng|` của lệnh EPRT (RFC 2428). Ký tự phân cách do máy khách chọn.
pub fn parse_eprt(argument: &str) -> Option<SocketAddr> {
    let delimiter = argument.chars().next()?;
    let fields: Vec<&str> = argument.split(delimiter).collect();
    let [_, family, address, port, _] = fields[..] else {
        return None;
    };
    let address: IpAddr = address.parse().ok()?;
    let expected = match family {
        "1" => address.is_ipv4(),
        "2" => address.is_ipv6(),
        _ => false,
    };
    expected.then(|| port.parse().ok().map(|port| SocketAddr::new(address, port)))?
}

/// Tham số của trả lời 227: `h1,h2,h3,h4,p1,p2`.
pub fn pasv_tuple(ip: Ipv4Addr, port: u16) -> String {
    let [a, b, c, d] = ip.octets();
    format!("{a},{b},{c},{d},{},{}", port >> 8, port & 0xff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_and_eprt_arguments_are_parsed_strictly() {
        assert_eq!(
            parse_port("192,168,1,20,195,80"),
            Some("192.168.1.20:50000".parse().unwrap())
        );
        for bad in [
            "",
            "1,2,3,4,5",
            "1,2,3,4,5,6,7",
            "256,1,1,1,1,1",
            "a,b,c,d,e,f",
        ] {
            assert_eq!(parse_port(bad), None, "{bad}");
        }
        assert_eq!(
            parse_eprt("|1|192.168.1.20|50000|"),
            Some("192.168.1.20:50000".parse().unwrap())
        );
        assert_eq!(
            parse_eprt("|2|::1|50000|"),
            Some("[::1]:50000".parse().unwrap())
        );
        for bad in [
            "",
            "|1|::1|50000|",
            "|2|10.0.0.1|1|",
            "|3|10.0.0.1|1|",
            "|1|10.0.0.1|x|",
            "|1|10.0.0.1|",
        ] {
            assert_eq!(parse_eprt(bad), None, "{bad}");
        }
        assert_eq!(
            pasv_tuple(Ipv4Addr::new(192, 168, 1, 17), 50000),
            "192,168,1,17,195,80"
        );
    }

    #[tokio::test]
    async fn passive_ports_come_from_the_configured_range() {
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        // Tìm ba cổng liền nhau còn trống để làm dải thử.
        let probe = bind_passive(ip, None).unwrap();
        let low = probe.local_addr().unwrap().port().clamp(20_000, 60_000);
        drop(probe);
        let range = Some((low, low + 2));
        let listeners: Vec<TcpListener> = (0..3)
            .filter_map(|_| bind_passive(ip, range).ok())
            .collect();
        let mut ports: Vec<u16> = listeners
            .iter()
            .map(|listener| listener.local_addr().unwrap().port())
            .collect();
        ports.sort_unstable();
        ports.dedup();
        assert!(
            !ports.is_empty() && ports.iter().all(|port| (low..=low + 2).contains(port)),
            "{ports:?}"
        );
        if ports.len() == 3 {
            // Hết cổng trong dải thì báo lỗi thay vì lấy cổng ngoài dải.
            assert!(bind_passive(ip, range).is_err());
        }
    }

    #[tokio::test]
    async fn data_connections_from_other_addresses_are_dropped() {
        let listener = bind_passive("127.0.0.1".parse().unwrap(), None).unwrap();
        let address = listener.local_addr().unwrap();
        let stranger = tokio::spawn(async move { TcpStream::connect(address).await });
        // 127.0.0.2 không phải địa chỉ của kết nối tới, nên không bao giờ được nhận.
        let waited = tokio::time::timeout(
            Duration::from_millis(300),
            accept_from(&listener, "127.0.0.2".parse().unwrap()),
        )
        .await;
        assert!(waited.is_err());
        stranger.await.unwrap().unwrap();
        let friend = tokio::spawn(async move { TcpStream::connect(address).await });
        accept_from(&listener, "127.0.0.1".parse().unwrap())
            .await
            .unwrap();
        friend.await.unwrap().unwrap();
    }
}
