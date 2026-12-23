use netdev::interface::types::InterfaceType;
use serde::{Deserialize, Serialize};

const TUN_KEYWORDS: &[&str] = &[
    "utun", "tun", "tap", "wintun", "clash", "mihomo", "meta", "surge",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterfaceKind {
    Ethernet,
    Wifi,
    Loopback,
    VirtualTunTap,
    Other,
}

impl InterfaceKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ethernet => "以太网",
            Self::Wifi => "Wi-Fi",
            Self::Loopback => "回环",
            Self::VirtualTunTap => "虚拟 TUN/TAP",
            Self::Other => "其他",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceSummary {
    pub name: String,
    pub friendly_name: Option<String>,
    pub kind: InterfaceKind,
    pub is_up: bool,
    pub is_default: bool,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkDiagnostics {
    pub interfaces: Vec<InterfaceSummary>,
    pub active_link_hint: String,
    pub tun_detected: bool,
    pub tun_names: Vec<String>,
    pub system_proxy_enabled: bool,
    pub system_proxy_summary: String,
    pub advice: Vec<String>,
}

pub fn matches_tun_keyword(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    TUN_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

pub fn classify_interface_kind(
    name: &str,
    friendly_name: Option<&str>,
    description: Option<&str>,
    if_type: InterfaceType,
    is_loopback: bool,
    is_tun_flag: bool,
) -> InterfaceKind {
    if is_loopback || if_type == InterfaceType::Loopback {
        return InterfaceKind::Loopback;
    }

    let name_is_tun = matches_tun_keyword(name)
        || friendly_name.is_some_and(matches_tun_keyword)
        || description.is_some_and(matches_tun_keyword);

    if name_is_tun || if_type == InterfaceType::Tunnel || is_tun_flag {
        return InterfaceKind::VirtualTunTap;
    }

    match if_type {
        InterfaceType::Wireless80211 | InterfaceType::PeerToPeerWireless => InterfaceKind::Wifi,
        InterfaceType::Ethernet
        | InterfaceType::GigabitEthernet
        | InterfaceType::FastEthernetT
        | InterfaceType::FastEthernetFx
        | InterfaceType::Ethernet3Megabit => InterfaceKind::Ethernet,
        _ => {
            let label = format!(
                "{} {} {}",
                name.to_ascii_lowercase(),
                friendly_name.unwrap_or_default().to_ascii_lowercase(),
                description.unwrap_or_default().to_ascii_lowercase()
            );
            if label.contains("wi-fi") || label.contains("wifi") || label.contains("wlan") {
                InterfaceKind::Wifi
            } else if label.contains("ethernet") || label.contains("以太网") {
                InterfaceKind::Ethernet
            } else {
                InterfaceKind::Other
            }
        }
    }
}

pub fn build_diagnostics_from_snapshots(
    interfaces: Vec<InterfaceSummary>,
    proxy: Option<(bool, String, u16, String)>,
    proxy_err: Option<String>,
) -> NetworkDiagnostics {
    let tun_names: Vec<String> = interfaces
        .iter()
        .filter(|i| i.kind == InterfaceKind::VirtualTunTap && i.is_up)
        .map(|i| match &i.friendly_name {
            Some(friendly) if !friendly.is_empty() && friendly != &i.name => {
                format!("{} ({})", i.name, friendly)
            }
            _ => i.name.clone(),
        })
        .collect();
    let tun_detected = !tun_names.is_empty();

    let active_link_hint = interfaces
        .iter()
        .find(|i| i.is_default && i.is_up)
        .or_else(|| {
            interfaces.iter().find(|i| {
                i.is_up
                    && matches!(i.kind, InterfaceKind::Ethernet | InterfaceKind::Wifi)
                    && (!i.ipv4.is_empty() || !i.ipv6.is_empty())
            })
        })
        .map(|i| {
            let display = i.friendly_name.as_deref().unwrap_or(&i.name);
            format!("{} · {}", i.kind.label(), display)
        })
        .unwrap_or_else(|| "未检测到活跃物理链路".to_string());

    let (system_proxy_enabled, system_proxy_summary) = match (proxy, proxy_err) {
        (Some((true, host, port, bypass)), _) => {
            let endpoint = if host.is_empty() {
                "已启用".to_string()
            } else {
                format!("{host}:{port}")
            };
            let summary = if bypass.trim().is_empty() {
                format!("系统代理已开启（{endpoint}）")
            } else {
                format!("系统代理已开启（{endpoint}，已配置绕过规则）")
            };
            (true, summary)
        }
        (Some((false, _, _, _)), _) => (false, "系统代理未开启".to_string()),
        (None, Some(err)) => (false, format!("系统代理状态读取失败：{err}")),
        (None, None) => (false, "系统代理状态不可用".to_string()),
    };

    let mut advice = Vec::new();
    if tun_detected {
        advice.push(format!(
            "检测到虚拟 TUN/TAP 网卡（{}），可能劫持局域网直连或 mDNS 发现。",
            tun_names.join("、")
        ));
        advice.push(
            "建议在代理工具的 bypass-tun（TUN 绕过网段）中添加：192.168.0.0/16、10.0.0.0/8、172.16.0.0/12。"
                .to_string(),
        );
    }
    if system_proxy_enabled {
        advice.push(
            "系统 HTTP/SOCKS 代理已开启；若局域网直连异常，请确认私网网段已加入代理绕过列表。"
                .to_string(),
        );
    }
    if advice.is_empty() {
        advice.push("未检测到 TUN 劫持风险，可直接尝试局域网直连或中继互联。".to_string());
    }

    NetworkDiagnostics {
        interfaces,
        active_link_hint,
        tun_detected,
        tun_names,
        system_proxy_enabled,
        system_proxy_summary,
        advice,
    }
}

pub fn diagnose_network() -> NetworkDiagnostics {
    let raw_ifaces = netdev::get_interfaces();
    let interfaces = raw_ifaces
        .into_iter()
        .map(|iface| {
            let kind = classify_interface_kind(
                &iface.name,
                iface.friendly_name.as_deref(),
                iface.description.as_deref(),
                iface.if_type,
                iface.is_loopback(),
                iface.is_tun(),
            );
            InterfaceSummary {
                name: iface.name.clone(),
                friendly_name: iface.friendly_name.clone(),
                kind,
                is_up: iface.is_up(),
                is_default: iface.default,
                ipv4: iface.ipv4.iter().map(|n| n.addr().to_string()).collect(),
                ipv6: iface.ipv6.iter().map(|n| n.addr().to_string()).collect(),
            }
        })
        .collect();

    let (proxy, proxy_err) = if sysproxy::Sysproxy::is_support() {
        match sysproxy::Sysproxy::get_system_proxy() {
            Ok(p) => (Some((p.enable, p.host, p.port, p.bypass)), None),
            Err(err) => (None, Some(err.to_string())),
        }
    } else {
        (None, Some("当前平台不支持读取系统代理".to_string()))
    };

    build_diagnostics_from_snapshots(interfaces, proxy, proxy_err)
}
