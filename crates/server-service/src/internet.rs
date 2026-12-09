//! Kết nối từ Internet: hỏi router của mạng này (UPnP IGD) địa chỉ WAN và mở hoặc đóng
//! cổng chuyển tiếp về máy này.
//!
//! FyleServer không gọi dịch vụ nào trên Internet để biết địa chỉ công cộng; nguồn duy
//! nhất là router. Từ địa chỉ WAN của router suy ra được trường hợp nhà mạng dùng chung
//! địa chỉ cho nhiều khách hàng (CGNAT) hoặc còn một router khác ở phía trước: khi đó mở
//! cổng trên router này cũng không giúp người ở xa kết nối được.
//!
//! Chỉ cổng SFTP được chuyển tiếp. FTP cần thêm cả dải cổng dữ liệu và địa chỉ công cộng
//! trong trả lời PASV, nên không được mở ra Internet ở đây.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Duration;

use anyhow::Context;
use igd_next::{search_gateway, Gateway, PortMappingProtocol, SearchOptions};

const DESCRIPTION: &str = "FyleServer SFTP";
const SEARCH_TIMEOUT: Duration = Duration::from_secs(3);
/// Số mục tối đa đọc từ bảng chuyển tiếp của router khi tìm cổng của mình.
const MAX_ENTRIES: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Router có địa chỉ công cộng: mở cổng là người ở xa kết nối được.
    Public,
    /// Địa chỉ WAN thuộc 100.64.0.0/10: nhà mạng dùng chung địa chỉ cho nhiều khách hàng.
    CarrierNat,
    /// Địa chỉ WAN là địa chỉ nội bộ: còn một router khác ở phía trước.
    DoubleNat,
    /// Không tìm thấy router hỗ trợ UPnP, hoặc router không cho biết địa chỉ WAN.
    NoUpnp,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct InternetStatus {
    pub reach: Reach,
    /// Địa chỉ WAN mà router báo.
    pub external_address: Option<IpAddr>,
    /// Địa chỉ của máy này trên mạng LAN, là đích của cổng chuyển tiếp.
    pub local_address: Option<IpAddr>,
    pub port: u16,
    /// Router đang chuyển tiếp cổng này về máy này.
    pub port_open: bool,
    /// Router đang chuyển tiếp cổng này về một máy khác (địa chỉ của máy đó).
    pub port_taken_by: Option<String>,
    /// Lý do không hỏi được router.
    pub detail: Option<String>,
}

/// Xếp loại địa chỉ WAN của router.
pub fn classify(address: IpAddr) -> Reach {
    match address {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            if v4.is_unspecified() {
                Reach::NoUpnp
            } else if first == 100 && (64..128).contains(&second) {
                Reach::CarrierNat
            } else if v4.is_private() || v4.is_loopback() || v4.is_link_local() {
                Reach::DoubleNat
            } else {
                Reach::Public
            }
        }
        IpAddr::V6(_) => Reach::Public,
    }
}

fn gateway() -> anyhow::Result<Gateway> {
    let mut options = SearchOptions::default();
    options.timeout = Some(SEARCH_TIMEOUT);
    search_gateway(options).context("không tìm thấy router hỗ trợ UPnP trong mạng này")
}

/// Địa chỉ mà máy này dùng để đi tới router.
fn local_address(gateway: &Gateway) -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect(gateway.addr).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Cổng TCP `port` trên router đang trỏ về đâu: `(về máy này, địa chỉ máy khác)`.
fn mapping(gateway: &Gateway, port: u16, local: Option<IpAddr>) -> (bool, Option<String>) {
    for index in 0..MAX_ENTRIES {
        let Ok(entry) = gateway.get_generic_port_mapping_entry(index) else {
            break;
        };
        if entry.external_port != port || entry.protocol != PortMappingProtocol::TCP {
            continue;
        }
        let ours = entry.internal_port == port
            && local.is_some_and(|address| entry.internal_client == address.to_string());
        return if ours {
            (true, None)
        } else {
            (false, Some(entry.internal_client))
        };
    }
    (false, None)
}

pub fn status(port: u16) -> InternetStatus {
    let unknown = |detail: String| InternetStatus {
        reach: Reach::NoUpnp,
        external_address: None,
        local_address: None,
        port,
        port_open: false,
        port_taken_by: None,
        detail: Some(detail),
    };
    let gateway = match gateway() {
        Ok(gateway) => gateway,
        Err(error) => return unknown(format!("{error:#}")),
    };
    let external = match gateway.get_external_ip() {
        Ok(address) => address,
        Err(error) => return unknown(error.to_string()),
    };
    let local = local_address(&gateway);
    let (port_open, port_taken_by) = mapping(&gateway, port, local);
    InternetStatus {
        reach: classify(external),
        external_address: Some(external),
        local_address: local,
        port,
        port_open,
        port_taken_by,
        detail: None,
    }
}

/// Nhờ router chuyển tiếp cổng TCP `port` về cùng cổng trên máy này, không thời hạn.
pub fn open(port: u16) -> anyhow::Result<()> {
    let gateway = gateway()?;
    let local = local_address(&gateway).context("không xác định được địa chỉ LAN của máy này")?;
    gateway
        .add_port(
            PortMappingProtocol::TCP,
            port,
            SocketAddr::new(local, port),
            0,
            DESCRIPTION,
        )
        .context("router từ chối mở cổng")
}

pub fn close(port: u16) -> anyhow::Result<()> {
    gateway()?
        .remove_port(PortMappingProtocol::TCP, port)
        .context("router từ chối đóng cổng")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wan_addresses_are_classified() {
        let reach = |text: &str| classify(text.parse().unwrap());
        assert_eq!(reach("113.161.20.5"), Reach::Public);
        assert_eq!(reach("100.64.0.1"), Reach::CarrierNat);
        assert_eq!(reach("100.96.12.34"), Reach::CarrierNat);
        assert_eq!(reach("100.127.255.254"), Reach::CarrierNat);
        // 100.128.0.0 trở lên không còn thuộc dải dùng chung của nhà mạng.
        assert_eq!(reach("100.128.0.1"), Reach::Public);
        assert_eq!(reach("100.63.255.1"), Reach::Public);
        assert_eq!(reach("192.168.0.2"), Reach::DoubleNat);
        assert_eq!(reach("10.20.30.40"), Reach::DoubleNat);
        assert_eq!(reach("172.16.5.5"), Reach::DoubleNat);
        assert_eq!(reach("0.0.0.0"), Reach::NoUpnp);
    }

    #[test]
    fn status_json_matches_what_the_desktop_reads() {
        let status = InternetStatus {
            reach: Reach::CarrierNat,
            external_address: Some("100.72.3.4".parse().unwrap()),
            local_address: Some("192.168.1.17".parse().unwrap()),
            port: 2222,
            port_open: false,
            port_taken_by: None,
            detail: None,
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({
                "reach": "carrier_nat",
                "external_address": "100.72.3.4",
                "local_address": "192.168.1.17",
                "port": 2222,
                "port_open": false,
                "port_taken_by": null,
                "detail": null,
            })
        );
    }
}
