//! Quy tắc Tường lửa Windows cho FyleServer.
//!
//! FyleServer không bao giờ tự mở cổng. Quy tắc chỉ được tạo khi quản trị viên chủ
//! động yêu cầu và luôn gắn với đúng tệp thực thi của service. Có hai phạm vi:
//!
//! - `lan` (mặc định): chỉ nhận kết nối TCP đến từ **cùng mạng con** (`LocalSubnet`) và
//!   chỉ áp dụng cho hồ sơ mạng Riêng tư và Miền. Hồ sơ Công cộng và địa chỉ từ Internet
//!   vẫn bị chặn.
//! - `any`: nhận kết nối từ mọi địa chỉ trên mọi hồ sơ mạng. Cần khi máy khách ở ngoài
//!   mạng LAN (chuyển tiếp cổng trên router, VPN) hoặc khi Windows xếp mạng đang dùng là
//!   mạng Công cộng.
//!
//! Hai phạm vi dùng hai tên quy tắc khác nhau và không bao giờ cùng tồn tại, nên chỉ cần
//! xem quy tắc nào có mặt là biết phạm vi hiện tại, không phải đọc đầu ra (bị dịch theo
//! ngôn ngữ của Windows) của `netsh`.

use std::path::PathBuf;
use std::process::Command;

use anyhow::{bail, Context};
use fyle_shared::SERVICE_EXE_NAME;

pub const RULE_NAME: &str = "FyleServer (LAN)";
pub const RULE_NAME_ANY: &str = "FyleServer (all networks)";
/// Tên quy tắc phạm vi LAN của các bản trước, khi FyleServer mới chỉ có SFTP. Vẫn được nhận
/// ra và được gỡ cùng lúc với quy tắc hiện tại.
const LEGACY_LAN_RULE_NAMES: [&str; 1] = ["FyleServer SFTP (LAN)"];

/// Mọi tên quy tắc mà FyleServer từng tạo.
fn all_rule_names() -> impl Iterator<Item = &'static str> {
    [RULE_NAME, RULE_NAME_ANY]
        .into_iter()
        .chain(LEGACY_LAN_RULE_NAMES)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Chưa có quy tắc nào của FyleServer.
    #[value(skip)]
    None,
    /// Chỉ máy cùng mạng con, trên mạng Riêng tư và Miền.
    Lan,
    /// Mọi địa chỉ, trên mọi hồ sơ mạng.
    Any,
}

/// Cách Windows xếp loại một mạng đang kết nối.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Public,
    Private,
    Domain,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Network {
    pub name: String,
    pub category: Category,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct FirewallStatus {
    /// Có một quy tắc của FyleServer trong Tường lửa Windows.
    pub rule_present: bool,
    pub rule_name: &'static str,
    pub scope: Scope,
    /// Các mạng đang kết nối. Rỗng nếu không đọc được.
    pub networks: Vec<Network>,
    /// Tên các mạng mà quy tắc hiện tại không áp dụng: máy khác trên những mạng này
    /// bị Tường lửa Windows chặn dù quy tắc đã có.
    pub blocked_networks: Vec<String>,
}

impl FirewallStatus {
    fn new(scope: Scope, networks: Vec<Network>) -> Self {
        // Quy tắc phạm vi LAN chỉ gắn với hồ sơ Riêng tư và Miền.
        let blocked_networks = networks
            .iter()
            .filter(|network| scope == Scope::Lan && network.category == Category::Public)
            .map(|network| network.name.clone())
            .collect();
        Self {
            rule_present: scope != Scope::None,
            rule_name: if scope == Scope::Any {
                RULE_NAME_ANY
            } else {
                RULE_NAME
            },
            scope,
            networks,
            blocked_networks,
        }
    }
}

fn netsh(args: &[&str]) -> anyhow::Result<std::process::Output> {
    Command::new("netsh")
        .args(["advfirewall", "firewall"])
        .args(args)
        .output()
        .context("không chạy được netsh")
}

fn rule_exists(name: &str) -> anyhow::Result<bool> {
    Ok(netsh(&["show", "rule", &format!("name={name}")])?
        .status
        .success())
}

/// Đường dẫn tệp thực thi của service mà quy tắc gắn vào.
fn service_executable() -> anyhow::Result<PathBuf> {
    let current = std::env::current_exe()?;
    let sibling = current.with_file_name(SERVICE_EXE_NAME);
    Ok(if sibling.exists() { sibling } else { current })
}

fn legacy_lan_rule_exists() -> anyhow::Result<bool> {
    for name in LEGACY_LAN_RULE_NAMES {
        if rule_exists(name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn status() -> anyhow::Result<FirewallStatus> {
    let scope = if rule_exists(RULE_NAME_ANY)? {
        Scope::Any
    } else if rule_exists(RULE_NAME)? || legacy_lan_rule_exists()? {
        Scope::Lan
    } else {
        Scope::None
    };
    Ok(FirewallStatus::new(
        scope,
        networks::connected().unwrap_or_default(),
    ))
}

pub fn allow(scope: Scope) -> anyhow::Result<()> {
    // Tạo lại từ đầu để đường dẫn chương trình luôn đúng sau khi cập nhật, và để hai
    // phạm vi không cùng tồn tại.
    for name in all_rule_names() {
        let _ = netsh(&["delete", "rule", &format!("name={name}")]);
    }
    let program = service_executable()?;
    let (name, remote, profile, description) = match scope {
        Scope::Any => (
            RULE_NAME_ANY,
            "any",
            "any",
            "Cho phép mọi máy, kể cả từ Internet, kết nối tới FyleServer.",
        ),
        Scope::Lan | Scope::None => (
            RULE_NAME,
            "localsubnet",
            "private,domain",
            "Cho phép máy trong cùng mạng LAN kết nối tới FyleServer.",
        ),
    };
    let output = netsh(&[
        "add",
        "rule",
        &format!("name={name}"),
        "dir=in",
        "action=allow",
        "protocol=TCP",
        &format!("remoteip={remote}"),
        &format!("profile={profile}"),
        "enable=yes",
        &format!("program={}", program.display()),
        &format!("description={description}"),
    ])?;
    if !output.status.success() {
        bail!(
            "không tạo được quy tắc tường lửa (cần quyền quản trị): {}",
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }
    Ok(())
}

pub fn remove() -> anyhow::Result<()> {
    for name in all_rule_names() {
        if !rule_exists(name)? {
            continue;
        }
        let output = netsh(&["delete", "rule", &format!("name={name}")])?;
        if !output.status.success() {
            bail!(
                "không gỡ được quy tắc tường lửa (cần quyền quản trị): {}",
                String::from_utf8_lossy(&output.stdout).trim()
            );
        }
    }
    Ok(())
}

/// Đọc danh sách mạng đang kết nối qua Network List Manager của Windows.
mod networks {
    use windows::Win32::Networking::NetworkListManager::{
        INetworkListManager, NetworkListManager, NLM_ENUM_NETWORK_CONNECTED,
        NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED, NLM_NETWORK_CATEGORY_PRIVATE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    use super::{Category, Network};

    pub fn connected() -> anyhow::Result<Vec<Network>> {
        // SAFETY: COM được khởi tạo và hủy trên cùng luồng; mọi con trỏ giao diện được
        // giải phóng trước `CoUninitialize` vì chúng không ra khỏi `read`.
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let result = read();
            if initialized {
                CoUninitialize();
            }
            result
        }
    }

    unsafe fn read() -> anyhow::Result<Vec<Network>> {
        let manager: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
        let list = manager.GetNetworks(NLM_ENUM_NETWORK_CONNECTED)?;
        let mut found = Vec::new();
        loop {
            let mut item = [None];
            let mut fetched = 0u32;
            list.Next(&mut item, Some(&mut fetched))?;
            let Some(network) = item[0].take() else {
                break;
            };
            let category = match network.GetCategory()? {
                NLM_NETWORK_CATEGORY_PRIVATE => Category::Private,
                NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED => Category::Domain,
                _ => Category::Public,
            };
            found.push(Network {
                name: network.GetName()?.to_string(),
                category,
            });
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(name: &str, category: Category) -> Network {
        Network {
            name: name.to_string(),
            category,
        }
    }

    #[test]
    fn lan_scope_does_not_cover_public_networks() {
        let networks = vec![
            network("Quán cà phê", Category::Public),
            network("Văn phòng", Category::Private),
        ];
        let lan = FirewallStatus::new(Scope::Lan, networks.clone());
        assert_eq!(lan.blocked_networks, ["Quán cà phê"]);
        assert!(lan.rule_present);
        // Phạm vi "mọi mạng" áp dụng cho cả hồ sơ Công cộng; chưa có quy tắc thì cảnh báo
        // "chưa có quy tắc" đã đủ, không báo thêm từng mạng.
        assert!(FirewallStatus::new(Scope::Any, networks.clone())
            .blocked_networks
            .is_empty());
        let none = FirewallStatus::new(Scope::None, networks);
        assert!(none.blocked_networks.is_empty() && !none.rule_present);
    }

    #[test]
    fn status_json_matches_what_the_desktop_reads() {
        let status = FirewallStatus::new(Scope::Lan, vec![network("Wi-Fi", Category::Public)]);
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({
                "rule_present": true,
                "rule_name": RULE_NAME,
                "scope": "lan",
                "networks": [{ "name": "Wi-Fi", "category": "public" }],
                "blocked_networks": ["Wi-Fi"],
            })
        );
    }

    #[test]
    fn connected_networks_can_be_read() {
        // Không khẳng định có mạng nào (máy CI có thể khác), chỉ khẳng định lời gọi COM chạy được.
        networks::connected().unwrap();
    }
}
