//! Thông tin mạng của máy: địa chỉ có thể bind, địa chỉ để máy khác kết nối và
//! tiến trình đang giữ một cổng.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use fyle_shared::{ConnectHost, NetInterface, PortHolder};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GetExtendedTcpTable, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK,
    IP_ADAPTER_ADDRESSES_LH, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

const AF_UNSPEC: u32 = 0;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// Các địa chỉ đang hoạt động trên máy, giao diện có gateway xếp trước.
pub fn interfaces() -> Vec<NetInterface> {
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u64> = Vec::new();
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    for _ in 0..4 {
        buffer.resize((size as usize).div_ceil(8), 0);
        // SAFETY: bộ đệm có ít nhất `size` byte và căn 8 byte.
        let rc = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC,
                flags,
                None,
                Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut size,
            )
        };
        match rc {
            0 => return parse_adapters(buffer.as_ptr().cast()),
            ERROR_BUFFER_OVERFLOW => {}
            _ => return Vec::new(),
        }
    }
    Vec::new()
}

fn parse_adapters(first: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<NetInterface> {
    let mut result = Vec::new();
    let mut adapter_ptr = first;
    while !adapter_ptr.is_null() {
        // SAFETY: danh sách liên kết do GetAdaptersAddresses ghi vào bộ đệm còn sống.
        let adapter = unsafe { &*adapter_ptr };
        adapter_ptr = adapter.Next;
        if adapter.OperStatus != IfOperStatusUp {
            continue;
        }
        // SAFETY: FriendlyName là chuỗi UTF-16 kết thúc bằng NUL trong cùng bộ đệm.
        let name = unsafe { adapter.FriendlyName.to_string() }.unwrap_or_default();
        let is_loopback = adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK;
        let has_gateway = !adapter.FirstGatewayAddress.is_null();

        let mut unicast_ptr = adapter.FirstUnicastAddress;
        while !unicast_ptr.is_null() {
            // SAFETY: như trên.
            let unicast = unsafe { &*unicast_ptr };
            unicast_ptr = unicast.Next;
            // SAFETY: lpSockaddr trỏ tới sockaddr hợp lệ dài iSockaddrLength byte.
            let Some(address) = (unsafe {
                read_sockaddr(
                    unicast.Address.lpSockaddr as *const u8,
                    unicast.Address.iSockaddrLength,
                )
            }) else {
                continue;
            };
            if !is_usable(&address) {
                continue;
            }
            result.push(NetInterface {
                name: name.clone(),
                address: address.to_string(),
                is_loopback,
                has_gateway,
                is_ipv6: address.is_ipv6(),
            });
        }
    }
    result.sort_by_key(|item| {
        (
            item.is_loopback,
            item.is_ipv6,
            !item.has_gateway,
            item.name.clone(),
            item.address.clone(),
        )
    });
    result
}

/// # Safety
/// `sockaddr` phải trỏ tới `len` byte hợp lệ.
unsafe fn read_sockaddr(sockaddr: *const u8, len: i32) -> Option<IpAddr> {
    if sockaddr.is_null() || len < 8 {
        return None;
    }
    let family = std::ptr::read_unaligned(sockaddr as *const u16);
    match family {
        AF_INET if len >= 16 => {
            let bytes = std::ptr::read_unaligned(sockaddr.add(4) as *const [u8; 4]);
            Some(IpAddr::V4(Ipv4Addr::from(bytes)))
        }
        AF_INET6 if len >= 28 => {
            let bytes = std::ptr::read_unaligned(sockaddr.add(8) as *const [u8; 16]);
            Some(IpAddr::V6(Ipv6Addr::from(bytes)))
        }
        _ => None,
    }
}

/// Bỏ địa chỉ tự cấp (169.254.x.x, fe80::) vì máy khác trong LAN không dùng được.
fn is_usable(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_unspecified(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80 && !v6.is_unspecified(),
    }
}

/// Địa chỉ nên đưa cho người dùng để kết nối tới socket đang lắng nghe. Nếu bind
/// mọi giao diện thì liệt kê các địa chỉ LAN thật thay cho `0.0.0.0`.
pub fn connect_hosts(bound: &SocketAddr) -> Vec<ConnectHost> {
    let all = interfaces();
    if bound.ip().is_unspecified() {
        let want_v6 = bound.is_ipv6();
        let mut hosts: Vec<ConnectHost> = all
            .iter()
            .filter(|item| !item.is_loopback && item.is_ipv6 == want_v6)
            .map(|item| ConnectHost {
                address: item.address.clone(),
                interface: item.name.clone(),
                primary: item.has_gateway,
            })
            .collect();
        if hosts.is_empty() {
            // Máy không có mạng: chỉ kết nối được từ chính nó.
            hosts.push(ConnectHost {
                address: if want_v6 { "::1" } else { "127.0.0.1" }.to_string(),
                interface: "Loopback".to_string(),
                primary: false,
            });
        }
        hosts
    } else {
        let address = bound.ip().to_string();
        let interface = all
            .iter()
            .find(|item| item.address == address)
            .map(|item| item.name.clone())
            .unwrap_or_default();
        vec![ConnectHost {
            address,
            interface,
            primary: true,
        }]
    }
}

/// Địa chỉ có đang được gán cho một giao diện đang hoạt động không.
pub fn is_local_address(address: &IpAddr) -> bool {
    if address.is_unspecified() || address.is_loopback() {
        return true;
    }
    let text = address.to_string();
    interfaces().iter().any(|item| item.address == text)
}

/// Tìm tiến trình đang lắng nghe trên một cổng TCP (IPv4).
pub fn port_holder(port: u16) -> Option<PortHolder> {
    let mut size: u32 = 0;
    let mut buffer: Vec<u32> = Vec::new();
    for _ in 0..4 {
        // SAFETY: bộ đệm có ít nhất `size` byte (hoặc rỗng khi dò kích thước), căn 4 byte.
        let rc = unsafe {
            GetExtendedTcpTable(
                (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast()),
                &mut size,
                false,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        match rc {
            0 if !buffer.is_empty() => break,
            0 | ERROR_INSUFFICIENT_BUFFER => buffer.resize((size as usize).div_ceil(4) + 16, 0),
            _ => return None,
        }
    }
    if buffer.is_empty() {
        return None;
    }
    let count = buffer[0] as usize;
    let row_words = std::mem::size_of::<MIB_TCPROW_OWNER_PID>() / 4;
    let rows = buffer.get(1..)?;
    for index in 0..count {
        let row = rows.get(index * row_words..(index + 1) * row_words)?;
        // dwLocalPort (từ thứ 3) giữ cổng theo thứ tự byte mạng trong 16 bit thấp.
        let local_port = u16::from_be(row[2] as u16);
        if local_port == port {
            let pid = row[5];
            return Some(PortHolder {
                pid,
                process_name: process_name(pid),
            });
        }
    }
    None
}

fn process_name(pid: u32) -> Option<String> {
    // SAFETY: tạo ảnh chụp danh sách tiến trình; handle được đóng trước khi trả về.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32ProcessID == pid {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                found = Some(String::from_utf16_lossy(&entry.szExeFile[..len]));
                break;
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interfaces_are_listed_and_never_link_local() {
        let all = interfaces();
        assert!(!all.is_empty(), "the loopback interface is always up");
        assert!(all.iter().any(|item| item.address == "127.0.0.1"));
        for item in &all {
            let address: IpAddr = item.address.parse().expect("valid address");
            assert!(is_usable(&address), "{item:?}");
            assert_eq!(address.is_ipv6(), item.is_ipv6);
        }
        // Giao diện loopback xếp sau các giao diện thật.
        if let Some(first) = all.first() {
            if all.iter().any(|item| !item.is_loopback) {
                assert!(!first.is_loopback);
            }
        }
    }

    #[test]
    fn wildcard_bind_never_yields_wildcard_hosts() {
        let hosts = connect_hosts(&"0.0.0.0:2222".parse().unwrap());
        assert!(!hosts.is_empty());
        for host in &hosts {
            assert_ne!(host.address, "0.0.0.0");
            assert!(host.address.parse::<Ipv4Addr>().is_ok(), "{host:?}");
        }
        let specific = connect_hosts(&"127.0.0.1:2222".parse().unwrap());
        assert_eq!(specific.len(), 1);
        assert_eq!(specific[0].address, "127.0.0.1");
    }

    #[test]
    fn local_address_detection() {
        assert!(is_local_address(&"127.0.0.1".parse().unwrap()));
        assert!(is_local_address(&"0.0.0.0".parse().unwrap()));
        // TEST-NET-3 không bao giờ được gán cho máy thật.
        assert!(!is_local_address(&"203.0.113.77".parse().unwrap()));
    }

    #[test]
    fn finds_the_process_listening_on_a_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let holder = port_holder(port).expect("our own listener must be found");
        assert_eq!(holder.pid, std::process::id());
        let name = holder.process_name.unwrap_or_default().to_lowercase();
        assert!(name.ends_with(".exe"), "{name}");
        drop(listener);
        assert!(port_holder(port).is_none());
    }
}
