//! Tiện ích socket dùng chung cho các listener.

use std::net::SocketAddr;
use std::os::windows::io::AsRawSocket;

use tokio::net::{TcpListener, TcpSocket};
use windows::Win32::Networking::WinSock::{setsockopt, SOCKET, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};

/// Bind một socket lắng nghe với `SO_EXCLUSIVEADDRUSE`, để tiến trình khác không
/// thể chen vào cùng cổng trên một địa chỉ cụ thể hơn và nhận kết nối thay máy chủ.
pub fn bind_exclusive(target: SocketAddr, backlog: u32) -> std::io::Result<TcpListener> {
    let socket = if target.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    let enable = 1i32.to_ne_bytes();
    // SAFETY: socket vừa tạo còn mở; giá trị tùy chọn là 4 byte hợp lệ.
    let rc = unsafe {
        setsockopt(
            SOCKET(socket.as_raw_socket() as usize),
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            Some(&enable),
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    socket.bind(target)?;
    socket.listen(backlog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_same_port_cannot_be_bound_twice() {
        let first = bind_exclusive("127.0.0.1:0".parse().unwrap(), 8).unwrap();
        let address = first.local_addr().unwrap();
        assert!(bind_exclusive(address, 8).is_err());
        drop(first);
        // Windows nhả cổng sau khi vòng I/O xử lý xong việc đóng socket, không phải ngay lập tức.
        let mut rebound = bind_exclusive(address, 8);
        for _ in 0..50 {
            if rebound.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            rebound = bind_exclusive(address, 8);
        }
        rebound.unwrap();
    }
}
