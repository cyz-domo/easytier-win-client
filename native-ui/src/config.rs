//! NetworkConfig model and TOML codec, mirroring src/network-config.ts and
//! src/toml-codec.ts so configs stay interchangeable with the Tauri client.

use toml_edit::{DocumentMut, Item};

#[derive(Clone, Debug)]
pub struct PortForward {
    pub bind_ip: String,
    pub bind_port: u16,
    pub dst_ip: String,
    pub dst_port: u16,
    pub proto: String,
    pub comment: String,
}

impl Default for PortForward {
    fn default() -> Self {
        Self {
            bind_ip: "0.0.0.0".to_owned(),
            bind_port: 12345,
            dst_ip: "10.126.126.1".to_owned(),
            dst_port: 23456,
            proto: "tcp".to_owned(),
            comment: String::new(),
        }
    }
}

impl PortForward {
    fn bind_addr(&self) -> String {
        format!("{}:{}", self.bind_ip, self.bind_port)
    }

    fn dst_addr(&self) -> String {
        format!("{}:{}", self.dst_ip, self.dst_port)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AclChainType {
    Inbound = 1,
    Outbound = 2,
    Forward = 3,
}

impl AclChainType {
    pub fn to_i32(self) -> i32 {
        self as i32
    }

    pub fn from_value(v: &toml::Value) -> Self {
        if let Some(n) = v.as_integer() {
            return match n {
                2 => Self::Outbound,
                3 => Self::Forward,
                _ => Self::Inbound,
            };
        }
        if let Some(s) = v.as_str() {
            return match s.trim().to_ascii_lowercase().as_str() {
                "outbound" | "out" => Self::Outbound,
                "forward" | "fwd" => Self::Forward,
                _ => Self::Inbound,
            };
        }
        Self::Inbound
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AclAction {
    Noop = 0,
    Allow = 1,
    Drop = 2,
}

impl AclAction {
    pub fn to_i32(self) -> i32 {
        self as i32
    }

    pub fn from_value(v: &toml::Value) -> Self {
        if let Some(n) = v.as_integer() {
            return match n {
                0 => Self::Noop,
                2 => Self::Drop,
                _ => Self::Allow,
            };
        }
        if let Some(s) = v.as_str() {
            return match s.trim().to_ascii_lowercase().as_str() {
                "noop" | "unspecified" => Self::Noop,
                "drop" | "deny" | "reject" | "block" => Self::Drop,
                _ => Self::Allow,
            };
        }
        Self::Allow
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AclProtocol {
    Tcp = 1,
    Udp = 2,
    Icmp = 3,
    Icmpv6 = 4,
    Any = 5,
}

impl AclProtocol {
    pub fn to_i32(self) -> i32 {
        self as i32
    }

    pub fn from_value(v: &toml::Value) -> Self {
        if let Some(n) = v.as_integer() {
            return match n {
                1 => Self::Tcp,
                2 => Self::Udp,
                3 => Self::Icmp,
                4 => Self::Icmpv6,
                _ => Self::Any,
            };
        }
        if let Some(s) = v.as_str() {
            return match s.trim().to_ascii_lowercase().as_str() {
                "tcp" => Self::Tcp,
                "udp" => Self::Udp,
                "icmp" => Self::Icmp,
                "icmpv6" => Self::Icmpv6,
                _ => Self::Any,
            };
        }
        Self::Any
    }
}

#[derive(Clone, Debug, Default)]
pub struct AclGroupDeclare {
    pub group_name: String,
    pub group_secret: String,
}

#[derive(Clone, Debug, Default)]
pub struct AclGroupConfig {
    pub declares: Vec<AclGroupDeclare>,
    pub members: Vec<String>,
}

impl AclGroupConfig {
    pub fn is_empty(&self) -> bool {
        self.members.iter().all(|m| m.trim().is_empty())
            && self
                .declares
                .iter()
                .all(|d| d.group_name.trim().is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct AclRule {
    pub name: String,
    pub description: String,
    pub priority: u32,
    pub enabled: bool,
    pub protocol: AclProtocol,
    pub ports: Vec<String>,
    pub source_ips: Vec<String>,
    pub destination_ips: Vec<String>,
    pub source_ports: Vec<String>,
    pub action: AclAction,
    pub rate_limit: u32,
    pub burst_limit: u32,
    pub stateful: bool,
    pub source_groups: Vec<String>,
    pub destination_groups: Vec<String>,
}

impl Default for AclRule {
    fn default() -> Self {
        Self {
            name: "rule_1".to_owned(),
            description: String::new(),
            priority: 100,
            enabled: true,
            protocol: AclProtocol::Any,
            ports: Vec::new(),
            source_ips: Vec::new(),
            destination_ips: Vec::new(),
            source_ports: Vec::new(),
            action: AclAction::Allow,
            rate_limit: 0,
            burst_limit: 0,
            stateful: false,
            source_groups: Vec::new(),
            destination_groups: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AclChain {
    pub name: String,
    pub chain_type: AclChainType,
    pub description: String,
    pub enabled: bool,
    pub default_action: AclAction,
    pub rules: Vec<AclRule>,
}

impl AclChain {
    pub fn new_default(chain_type: AclChainType, index: usize) -> Self {
        let prefix = match chain_type {
            AclChainType::Inbound => "inbound",
            AclChainType::Outbound => "outbound",
            AclChainType::Forward => "forward",
        };
        Self {
            name: format!("{prefix}_{index}"),
            chain_type,
            description: String::new(),
            enabled: true,
            default_action: AclAction::Allow,
            rules: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AclConfig {
    pub chains: Vec<AclChain>,
    pub group: AclGroupConfig,
}

impl AclConfig {
    pub fn is_empty(&self) -> bool {
        self.chains.is_empty() && self.group.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct NetworkConfig {
    pub instance_id: String,
    pub dhcp: bool,
    pub dhcpv6: Option<bool>,
    pub virtual_ipv4: String,
    pub network_length: u8,
    pub hostname: String,
    pub network_name: String,
    pub network_secret: String,
    pub credential_file: String,
    pub networking_method: u8,
    pub public_server_url: String,
    pub peer_urls: Vec<String>,
    pub proxy_cidrs: Vec<String>,
    pub enable_vpn_portal: bool,
    pub vpn_portal_listen_port: u16,
    pub vpn_portal_client_network_addr: String,
    pub vpn_portal_client_network_len: u8,
    pub listener_urls: Vec<String>,
    pub mapped_listeners: Vec<String>,
    pub latency_first: bool,
    pub use_smoltcp: Option<bool>,
    pub disable_ipv6: Option<bool>,
    pub ipv6_public_addr_auto: Option<bool>,
    pub enable_kcp_proxy: Option<bool>,
    pub disable_kcp_input: Option<bool>,
    pub enable_quic_proxy: Option<bool>,
    pub disable_quic_input: Option<bool>,
    pub disable_p2p: Option<bool>,
    pub p2p_only: Option<bool>,
    pub lazy_p2p: Option<bool>,
    pub bind_device: Option<bool>,
    pub no_tun: Option<bool>,
    pub enable_exit_node: Option<bool>,
    pub relay_all_peer_rpc: Option<bool>,
    pub need_p2p: Option<bool>,
    pub multi_thread: Option<bool>,
    pub multi_thread_count: Option<u32>,
    pub prefer_peer_relay: Option<bool>,
    pub enable_udp_fec: Option<bool>,
    pub enable_udp_fec_kcp: Option<bool>,
    pub enable_udp_fec_quic: Option<bool>,
    pub default_protocol: String,
    pub encryption_algorithm: String,
    pub data_compress_algo: String,
    pub foreign_relay_bps_limit: Option<u64>,
    pub stun_servers: Vec<String>,
    pub tcp_stun_servers: Vec<String>,
    pub proxy_forward_by_system: Option<bool>,
    pub disable_encryption: Option<bool>,
    pub disable_tcp_hole_punching: Option<bool>,
    pub disable_udp_hole_punching: Option<bool>,
    pub disable_upnp: Option<bool>,
    pub enable_udp_broadcast_relay: Option<bool>,
    pub disable_sym_hole_punching: Option<bool>,
    pub enable_relay_network_whitelist: Option<bool>,
    pub relay_network_whitelist: Vec<String>,
    pub enable_manual_routes: bool,
    pub routes: Vec<String>,
    pub exit_nodes: Vec<String>,
    pub enable_socks5: Option<bool>,
    pub socks5_port: u16,
    pub mtu: Option<u32>,
    pub instance_recv_bps_limit: Option<u64>,
    pub enable_magic_dns: Option<bool>,
    pub enable_private_mode: Option<bool>,
    pub dev_name: String,
    pub port_forwards: Vec<PortForward>,
    pub magic_dns_zone: String,
    pub acl: AclConfig,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            instance_id: String::new(),
            dhcp: true,
            dhcpv6: None,
            virtual_ipv4: String::new(),
            network_length: 24,
            hostname: "localhost".to_owned(),
            network_name: "easytier".to_owned(),
            network_secret: String::new(),
            credential_file: String::new(),
            networking_method: 1,
            public_server_url: String::new(),
            peer_urls: Vec::new(),
            proxy_cidrs: Vec::new(),
            enable_vpn_portal: false,
            vpn_portal_listen_port: 22022,
            vpn_portal_client_network_addr: String::new(),
            vpn_portal_client_network_len: 24,
            listener_urls: vec![
                "tcp://0.0.0.0:11010".to_owned(),
                "udp://0.0.0.0:11010".to_owned(),
                "wg://0.0.0.0:11011".to_owned(),
            ],
            mapped_listeners: Vec::new(),
            latency_first: false,
            use_smoltcp: None,
            disable_ipv6: None,
            ipv6_public_addr_auto: None,
            enable_kcp_proxy: None,
            disable_kcp_input: None,
            enable_quic_proxy: None,
            disable_quic_input: None,
            disable_p2p: None,
            p2p_only: None,
            lazy_p2p: None,
            bind_device: None,
            no_tun: None,
            enable_exit_node: None,
            relay_all_peer_rpc: None,
            need_p2p: None,
            multi_thread: None,
            multi_thread_count: None,
            prefer_peer_relay: None,
            enable_udp_fec: None,
            enable_udp_fec_kcp: None,
            enable_udp_fec_quic: None,
            default_protocol: String::new(),
            encryption_algorithm: String::new(),
            data_compress_algo: String::new(),
            foreign_relay_bps_limit: None,
            stun_servers: Vec::new(),
            tcp_stun_servers: Vec::new(),
            proxy_forward_by_system: None,
            disable_encryption: None,
            disable_tcp_hole_punching: None,
            disable_udp_hole_punching: None,
            disable_upnp: None,
            enable_udp_broadcast_relay: None,
            disable_sym_hole_punching: None,
            enable_relay_network_whitelist: None,
            relay_network_whitelist: Vec::new(),
            enable_manual_routes: false,
            routes: Vec::new(),
            exit_nodes: Vec::new(),
            enable_socks5: None,
            socks5_port: 1080,
            mtu: None,
            instance_recv_bps_limit: None,
            enable_magic_dns: None,
            enable_private_mode: None,
            dev_name: String::new(),
            port_forwards: Vec::new(),
            magic_dns_zone: String::new(),
            acl: AclConfig::default(),
        }
    }
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn array(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|v| quote(v)).collect();
    format!("[{}]", items.join(", "))
}

fn str_value(table: &toml::Table, key: &str) -> Option<String> {
    table.get(key).and_then(toml::Value::as_str).map(str::to_owned)
}

fn bool_value(table: &toml::Table, key: &str) -> Option<bool> {
    table.get(key).and_then(toml::Value::as_bool)
}

fn string_list(table: &toml::Table, key: &str) -> Option<Vec<String>> {
    table.get(key).and_then(toml::Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(toml::Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

fn table_array<'a>(table: &'a toml::Table, key: &str) -> &'a [toml::Value] {
    table
        .get(key)
        .and_then(toml::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn split_last_colon(text: &str) -> (String, u16) {
    match text.rsplit_once(':') {
        Some((head, tail)) => (head.to_owned(), tail.trim().parse().unwrap_or(0)),
        None => (text.to_owned(), 0),
    }
}

pub fn listener_port(url: &str) -> Option<u16> {
    url.rsplit_once(':')?.1.parse().ok()
}

pub fn decode_toml(text: &str) -> Result<NetworkConfig, String> {
    let doc: toml::Table = text
        .parse()
        .map_err(|e| format!("配置解析失败：{e}"))?;
    let mut cfg = NetworkConfig::default();

    if let Some(id) = str_value(&doc, "instance_id") {
        cfg.instance_id = id;
    }
    cfg.dhcp = bool_value(&doc, "dhcp").unwrap_or(true);
    cfg.dhcpv6 = bool_value(&doc, "dhcpv6");
    if let Some(list) = string_list(&doc, "stun_servers") {
        cfg.stun_servers = list;
    }
    if let Some(list) = string_list(&doc, "tcp_stun_servers") {
        cfg.tcp_stun_servers = list;
    }
    if let Some(ipv4) = str_value(&doc, "ipv4") {
        if !ipv4.trim().is_empty() {
            if let Some((addr, len)) = ipv4.split_once('/') {
                cfg.virtual_ipv4 = addr.trim().to_owned();
                if let Ok(len) = len.trim().parse::<u8>() {
                    cfg.network_length = len;
                }
            } else {
                cfg.virtual_ipv4 = ipv4.trim().to_owned();
            }
            cfg.dhcp = false;
        }
    }
    cfg.ipv6_public_addr_auto = bool_value(&doc, "ipv6_public_addr_auto");
    if let Some(host) = str_value(&doc, "hostname") {
        cfg.hostname = host;
    }
    if let Some(list) = string_list(&doc, "listeners") {
        if !list.is_empty() {
            cfg.listener_urls = list;
        }
    }
    if let Some(list) = string_list(&doc, "mapped_listeners") {
        cfg.mapped_listeners = list;
    }
    if let Some(list) = string_list(&doc, "routes") {
        if !list.is_empty() {
            cfg.routes = list;
            cfg.enable_manual_routes = true;
        }
    }
    if let Some(list) = string_list(&doc, "exit_nodes") {
        cfg.exit_nodes = list;
    }
    if let Some(mtu) = doc.get("mtu").and_then(toml::Value::as_integer) {
        if mtu > 0 {
            cfg.mtu = Some(mtu as u32);
        }
    }
    if let Some(file) = str_value(&doc, "credential_file") {
        cfg.credential_file = file;
    }
    if let Some(socks) = str_value(&doc, "socks5_proxy") {
        if !socks.trim().is_empty() {
            cfg.enable_socks5 = Some(true);
            let port = socks
                .rsplit_once(':')
                .and_then(|(_, p)| p.trim().parse::<u16>().ok())
                .unwrap_or(1080);
            cfg.socks5_port = port;
        }
    }

    if let Some(identity) = doc.get("network_identity").and_then(toml::Value::as_table) {
        if let Some(name) = str_value(identity, "network_name") {
            if !name.is_empty() {
                cfg.network_name = name;
            }
        }
        if let Some(secret) = str_value(identity, "network_secret") {
            cfg.network_secret = secret;
        }
    } else if let Some(name) = str_value(&doc, "instance_name") {
        if !name.is_empty() {
            cfg.network_name = name;
        }
    }

    for entry in table_array(&doc, "peer") {
        if let Some(table) = entry.as_table() {
            if let Some(uri) = str_value(table, "uri") {
                if !uri.is_empty() {
                    cfg.peer_urls.push(uri);
                }
            }
        }
    }
    for entry in table_array(&doc, "proxy_network") {
        if let Some(table) = entry.as_table() {
            if let Some(cidr) = str_value(table, "cidr") {
                if !cidr.is_empty() {
                    cfg.proxy_cidrs.push(cidr);
                }
            }
        }
    }
    if let Some(vpn) = doc.get("vpn_portal_config").and_then(toml::Value::as_table) {
        cfg.enable_vpn_portal = true;
        if let Some(cidr) = str_value(vpn, "client_cidr") {
            if let Some((addr, len)) = cidr.split_once('/') {
                cfg.vpn_portal_client_network_addr = addr.to_owned();
                if let Ok(len) = len.trim().parse::<u8>() {
                    cfg.vpn_portal_client_network_len = len;
                }
            } else if !cidr.is_empty() {
                cfg.vpn_portal_client_network_addr = cidr;
            }
        }
        if let Some(addr) = str_value(vpn, "client_network_addr") {
            if !addr.is_empty() {
                cfg.vpn_portal_client_network_addr = addr;
            }
        }
        if let Some(len) = vpn.get("client_network_len").and_then(toml::Value::as_integer) {
            if len > 0 && len <= 32 {
                cfg.vpn_portal_client_network_len = len as u8;
            }
        }
        if let Some(listen) = str_value(vpn, "wireguard_listen") {
            if let Some((_, port)) = listen.rsplit_once(':') {
                if let Ok(port) = port.trim().parse::<u16>() {
                    cfg.vpn_portal_listen_port = port;
                }
            }
        }
    }
    for entry in table_array(&doc, "port_forward") {
        if let Some(table) = entry.as_table() {
            let (bind_ip, bind_port) = split_last_colon(&str_value(table, "bind_addr").unwrap_or_default());
            let (dst_ip, dst_port) = split_last_colon(&str_value(table, "dst_addr").unwrap_or_default());
            let proto = str_value(table, "proto").unwrap_or_else(|| "tcp".to_owned());
            let comment = str_value(table, "comment").unwrap_or_default();
            cfg.port_forwards.push(PortForward {
                bind_ip,
                bind_port,
                dst_ip,
                dst_port,
                proto,
                comment,
            });
        }
    }

    if let Some(flags) = doc.get("flags").and_then(toml::Value::as_table) {
        cfg.latency_first = bool_value(flags, "latency_first").unwrap_or(false);
        cfg.use_smoltcp = bool_value(flags, "use_smoltcp");
        cfg.disable_ipv6 = bool_value(flags, "enable_ipv6").map(|v| !v);
        cfg.enable_kcp_proxy = bool_value(flags, "enable_kcp_proxy");
        cfg.disable_kcp_input = bool_value(flags, "disable_kcp_input");
        cfg.enable_quic_proxy = bool_value(flags, "enable_quic_proxy");
        cfg.disable_quic_input = bool_value(flags, "disable_quic_input");
        cfg.disable_p2p = bool_value(flags, "disable_p2p");
        cfg.p2p_only = bool_value(flags, "p2p_only");
        cfg.lazy_p2p = bool_value(flags, "lazy_p2p");
        cfg.bind_device = bool_value(flags, "bind_device");
        cfg.no_tun = bool_value(flags, "no_tun");
        cfg.enable_exit_node = bool_value(flags, "enable_exit_node");
        cfg.relay_all_peer_rpc = bool_value(flags, "relay_all_peer_rpc");
        cfg.need_p2p = bool_value(flags, "need_p2p");
        cfg.multi_thread = bool_value(flags, "multi_thread");
        if let Some(cnt) = flags.get("multi_thread_count").and_then(toml::Value::as_integer) {
            if cnt > 0 {
                cfg.multi_thread_count = Some(cnt as u32);
            }
        }
        cfg.prefer_peer_relay = bool_value(flags, "prefer_peer_relay");
        cfg.enable_udp_fec = bool_value(flags, "enable_udp_fec");
        cfg.enable_udp_fec_kcp = bool_value(flags, "enable_udp_fec_kcp");
        cfg.enable_udp_fec_quic = bool_value(flags, "enable_udp_fec_quic");
        if let Some(proto) = str_value(flags, "default_protocol") {
            cfg.default_protocol = proto;
        }
        if let Some(alg) = str_value(flags, "encryption_algorithm") {
            cfg.encryption_algorithm = alg;
        }
        if let Some(comp) = flags.get("data_compress_algo") {
            if let Some(s) = comp.as_str() {
                cfg.data_compress_algo = match s.trim().to_ascii_lowercase().as_str() {
                    "zstd" => "Zstd".to_owned(),
                    "lzo" => "Lzo".to_owned(),
                    _ => String::new(),
                };
            } else if let Some(n) = comp.as_integer() {
                cfg.data_compress_algo = match n {
                    2 => "Zstd".to_owned(),
                    3 => "Lzo".to_owned(),
                    _ => String::new(),
                };
            }
        }
        if let Some(limit) = flags.get("foreign_relay_bps_limit") {
            if let Some(n) = limit.as_integer() {
                if n >= 0 {
                    cfg.foreign_relay_bps_limit = Some(n as u64);
                }
            } else if let Some(s) = limit.as_str() {
                if let Ok(v) = s.trim().parse::<u64>() {
                    cfg.foreign_relay_bps_limit = Some(v);
                }
            }
        }
        cfg.proxy_forward_by_system = bool_value(flags, "proxy_forward_by_system");
        cfg.disable_encryption = bool_value(flags, "enable_encryption").map(|v| !v);
        cfg.disable_tcp_hole_punching = bool_value(flags, "disable_tcp_hole_punching");
        cfg.disable_udp_hole_punching = bool_value(flags, "disable_udp_hole_punching");
        cfg.disable_upnp = bool_value(flags, "disable_upnp");
        cfg.enable_udp_broadcast_relay = bool_value(flags, "enable_udp_broadcast_relay");
        cfg.disable_sym_hole_punching = bool_value(flags, "disable_sym_hole_punching");
        cfg.enable_magic_dns = bool_value(flags, "accept_dns");
        cfg.enable_private_mode = bool_value(flags, "private_mode");
        if let Some(zone) = str_value(flags, "tld_dns_zone") {
            if !zone.is_empty() {
                cfg.magic_dns_zone = zone;
            }
        }
        if let Some(whitelist) = str_value(flags, "relay_network_whitelist") {
            if whitelist == "*" {
                cfg.enable_relay_network_whitelist = Some(false);
                cfg.relay_network_whitelist.clear();
            } else {
                cfg.enable_relay_network_whitelist = Some(true);
                cfg.relay_network_whitelist = whitelist
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
            }
        }
        if let Some(dev) = str_value(flags, "dev_name") {
            if !dev.is_empty() {
                cfg.dev_name = dev;
            }
        }
        if let Some(limit) = flags.get("instance_recv_bps_limit").and_then(toml::Value::as_integer) {
            if limit >= 0 {
                cfg.instance_recv_bps_limit = Some(limit as u64);
            }
        }
    }

    if let Some(acl_table) = doc.get("acl").and_then(toml::Value::as_table) {
        if let Some(v1) = acl_table.get("acl_v1").and_then(toml::Value::as_table) {
            cfg.acl = decode_acl_v1(v1);
        }
    }

    Ok(cfg)
}

fn decode_acl_v1(v1: &toml::Table) -> AclConfig {
    let mut acl = AclConfig::default();
    if let Some(group) = v1.get("group").and_then(toml::Value::as_table) {
        if let Some(members) = string_list(group, "members") {
            acl.group.members = members;
        }
        for item in table_array(group, "declares") {
            if let Some(t) = item.as_table() {
                let name = str_value(t, "group_name").unwrap_or_default();
                let secret = str_value(t, "group_secret").unwrap_or_default();
                if !name.is_empty() || !secret.is_empty() {
                    acl.group.declares.push(AclGroupDeclare {
                        group_name: name,
                        group_secret: secret,
                    });
                }
            }
        }
    }
    for (ci, item) in table_array(v1, "chains").iter().enumerate() {
        let Some(ct) = item.as_table() else { continue };
        let chain_type = ct
            .get("chain_type")
            .map(AclChainType::from_value)
            .unwrap_or(AclChainType::Inbound);
        let name = str_value(ct, "name")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("chain_{}", ci + 1));
        let description = str_value(ct, "description").unwrap_or_default();
        let enabled = bool_value(ct, "enabled").unwrap_or(true);
        let default_action = ct
            .get("default_action")
            .map(AclAction::from_value)
            .unwrap_or(AclAction::Allow);
        let mut rules = Vec::new();
        for (ri, ritem) in table_array(ct, "rules").iter().enumerate() {
            let Some(rt) = ritem.as_table() else { continue };
            let rname = str_value(rt, "name")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("rule_{}", ri + 1));
            let priority = rt
                .get("priority")
                .and_then(toml::Value::as_integer)
                .map(|n| n.clamp(0, u32::MAX as i64) as u32)
                .unwrap_or(100);
            let renabled = bool_value(rt, "enabled").unwrap_or(true);
            let protocol = rt
                .get("protocol")
                .map(AclProtocol::from_value)
                .unwrap_or(AclProtocol::Any);
            let action = rt
                .get("action")
                .map(AclAction::from_value)
                .unwrap_or(AclAction::Allow);
            let rate_limit = rt
                .get("rate_limit")
                .and_then(toml::Value::as_integer)
                .map(|n| n.clamp(0, u32::MAX as i64) as u32)
                .unwrap_or(0);
            let burst_limit = rt
                .get("burst_limit")
                .and_then(toml::Value::as_integer)
                .map(|n| n.clamp(0, u32::MAX as i64) as u32)
                .unwrap_or(0);
            let stateful = bool_value(rt, "stateful").unwrap_or(false);
            rules.push(AclRule {
                name: rname,
                description: str_value(rt, "description").unwrap_or_default(),
                priority,
                enabled: renabled,
                protocol,
                ports: string_list(rt, "ports").unwrap_or_default(),
                source_ips: string_list(rt, "source_ips").unwrap_or_default(),
                destination_ips: string_list(rt, "destination_ips").unwrap_or_default(),
                source_ports: string_list(rt, "source_ports").unwrap_or_default(),
                action,
                rate_limit,
                burst_limit,
                stateful,
                source_groups: string_list(rt, "source_groups").unwrap_or_default(),
                destination_groups: string_list(rt, "destination_groups").unwrap_or_default(),
            });
        }
        acl.chains.push(AclChain {
            name,
            chain_type,
            description,
            enabled,
            default_action,
            rules,
        });
    }
    acl
}

fn fallback_dev_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    let safe = if safe.is_empty() {
        "default".to_owned()
    } else {
        safe
    };
    format!("et_{safe}")
}

/// Serializes the config in the same document layout as src/toml-codec.ts.
pub fn encode_toml(cfg: &NetworkConfig, include_instance_id: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    let instance_name = if cfg.network_name.trim().is_empty() {
        cfg.instance_id.clone()
    } else {
        cfg.network_name.clone()
    };
    lines.push(format!("instance_name = {}", quote(&instance_name)));
    if include_instance_id && !cfg.instance_id.is_empty() {
        lines.push(format!("instance_id = {}", quote(&cfg.instance_id)));
    }
    lines.push(format!("dhcp = {}", cfg.dhcp));
    if cfg.dhcpv6 == Some(true) {
        lines.push("dhcpv6 = true".to_owned());
    }
    let stun = clean_list(&cfg.stun_servers);
    if !stun.is_empty() {
        lines.push(format!("stun_servers = {}", array(&stun)));
    }
    let tcp_stun = clean_list(&cfg.tcp_stun_servers);
    if !tcp_stun.is_empty() {
        lines.push(format!("tcp_stun_servers = {}", array(&tcp_stun)));
    }
    if !cfg.dhcp && !cfg.virtual_ipv4.trim().is_empty() {
        lines.push(format!(
            "ipv4 = {}",
            quote(&format!(
                "{}/{}",
                cfg.virtual_ipv4.trim(),
                cfg.network_length
            ))
        ));
    }
    if cfg.ipv6_public_addr_auto == Some(true) {
        lines.push("ipv6_public_addr_auto = true".to_owned());
    }
    if !cfg.hostname.trim().is_empty() {
        lines.push(format!("hostname = {}", quote(cfg.hostname.trim())));
    }
    if !cfg.listener_urls.is_empty() {
        lines.push(format!("listeners = {}", array(&cfg.listener_urls)));
    }
    if !cfg.mapped_listeners.is_empty() {
        lines.push(format!("mapped_listeners = {}", array(&cfg.mapped_listeners)));
    }
    if cfg.enable_manual_routes && !cfg.routes.is_empty() {
        lines.push(format!("routes = {}", array(&cfg.routes)));
    }
    if !cfg.exit_nodes.is_empty() {
        lines.push(format!("exit_nodes = {}", array(&cfg.exit_nodes)));
    }
    if let Some(mtu) = cfg.mtu {
        lines.push(format!("mtu = {mtu}"));
    }
    if !cfg.credential_file.trim().is_empty() {
        lines.push(format!("credential_file = {}", quote(cfg.credential_file.trim())));
    }
    if cfg.enable_socks5 == Some(true) {
        lines.push(format!(
            "socks5_proxy = {}",
            quote(&format!("socks5://127.0.0.1:{}", cfg.socks5_port))
        ));
    }

    lines.push(String::new());
    lines.push("[network_identity]".to_owned());
    lines.push(format!("network_name = {}", quote(&cfg.network_name)));
    if !cfg.network_secret.is_empty() {
        lines.push(format!("network_secret = {}", quote(&cfg.network_secret)));
    }

    for uri in &cfg.peer_urls {
        if uri.trim().is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push("[[peer]]".to_owned());
        lines.push(format!("uri = {}", quote(uri.trim())));
    }
    for cidr in &cfg.proxy_cidrs {
        if cidr.trim().is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push("[[proxy_network]]".to_owned());
        lines.push(format!("cidr = {}", quote(cidr.trim())));
        lines.push("allow = [\"tcp\", \"udp\", \"icmp\"]".to_owned());
    }
    if cfg.enable_vpn_portal {
        lines.push(String::new());
        lines.push("[vpn_portal_config]".to_owned());
        if !cfg.vpn_portal_client_network_addr.trim().is_empty() {
            lines.push(format!(
                "client_cidr = {}",
                quote(&format!(
                    "{}/{}",
                    cfg.vpn_portal_client_network_addr.trim(),
                    cfg.vpn_portal_client_network_len
                ))
            ));
        }
        lines.push(format!(
            "wireguard_listen = {}",
            quote(&format!("0.0.0.0:{}", cfg.vpn_portal_listen_port))
        ));
    }
    for fwd in &cfg.port_forwards {
        if fwd.bind_ip.trim().is_empty() || fwd.dst_ip.trim().is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push("[[port_forward]]".to_owned());
        lines.push(format!("bind_addr = {}", quote(&fwd.bind_addr())));
        lines.push(format!("dst_addr = {}", quote(&fwd.dst_addr())));
        lines.push(format!("proto = {}", quote(&fwd.proto)));
        if !fwd.comment.trim().is_empty() {
            lines.push(format!("comment = {}", quote(fwd.comment.trim())));
        }
    }

    lines.push(String::new());
    lines.push("[flags]".to_owned());
    lines.push(format!("latency_first = {}", cfg.latency_first));
    let mut push_opt = |key: &str, value: Option<bool>| {
        if let Some(v) = value {
            lines.push(format!("{key} = {v}"));
        }
    };
    push_opt("use_smoltcp", cfg.use_smoltcp);
    push_opt("enable_ipv6", cfg.disable_ipv6.map(|v| !v));
    push_opt("enable_kcp_proxy", cfg.enable_kcp_proxy);
    push_opt("disable_kcp_input", cfg.disable_kcp_input);
    push_opt("enable_quic_proxy", cfg.enable_quic_proxy);
    push_opt("disable_quic_input", cfg.disable_quic_input);
    push_opt("disable_p2p", cfg.disable_p2p);
    push_opt("p2p_only", cfg.p2p_only);
    push_opt("lazy_p2p", cfg.lazy_p2p);
    push_opt("bind_device", cfg.bind_device);
    push_opt("no_tun", cfg.no_tun);
    push_opt("enable_exit_node", cfg.enable_exit_node);
    push_opt("relay_all_peer_rpc", cfg.relay_all_peer_rpc);
    push_opt("need_p2p", cfg.need_p2p);
    push_opt("multi_thread", cfg.multi_thread);
    push_opt("prefer_peer_relay", cfg.prefer_peer_relay);
    if cfg.enable_udp_fec == Some(true) {
        push_opt("enable_udp_fec", Some(true));
    }
    if cfg.enable_udp_fec_kcp == Some(true) {
        push_opt("enable_udp_fec_kcp", Some(true));
    }
    if cfg.enable_udp_fec_quic == Some(true) {
        push_opt("enable_udp_fec_quic", Some(true));
    }
    push_opt("proxy_forward_by_system", cfg.proxy_forward_by_system);
    push_opt("enable_encryption", cfg.disable_encryption.map(|v| !v));
    push_opt("disable_tcp_hole_punching", cfg.disable_tcp_hole_punching);
    push_opt("disable_udp_hole_punching", cfg.disable_udp_hole_punching);
    push_opt("disable_upnp", cfg.disable_upnp);
    push_opt(
        "enable_udp_broadcast_relay",
        cfg.enable_udp_broadcast_relay,
    );
    push_opt("disable_sym_hole_punching", cfg.disable_sym_hole_punching);
    push_opt("accept_dns", cfg.enable_magic_dns);
    push_opt("private_mode", cfg.enable_private_mode);
    drop(push_opt);
    if !cfg.magic_dns_zone.trim().is_empty() {
        lines.push(format!("tld_dns_zone = {}", quote(cfg.magic_dns_zone.trim())));
    }
    if cfg.enable_relay_network_whitelist == Some(true) && !cfg.relay_network_whitelist.is_empty()
    {
        lines.push(format!(
            "relay_network_whitelist = {}",
            quote(&cfg.relay_network_whitelist.join(" "))
        ));
    }
    let dev_name = if cfg.dev_name.trim().is_empty() {
        fallback_dev_name(&cfg.instance_id)
    } else {
        cfg.dev_name.trim().to_owned()
    };
    lines.push(format!("dev_name = {}", quote(&dev_name)));
    if let Some(limit) = cfg.instance_recv_bps_limit {
        lines.push(format!("instance_recv_bps_limit = {limit}"));
    }
    if let Some(limit) = cfg.foreign_relay_bps_limit {
        lines.push(format!("foreign_relay_bps_limit = {limit}"));
    }
    if let Some(cnt) = cfg.multi_thread_count {
        if cnt > 0 {
            lines.push(format!("multi_thread_count = {cnt}"));
        }
    }
    if !cfg.default_protocol.trim().is_empty() {
        lines.push(format!("default_protocol = {}", quote(cfg.default_protocol.trim())));
    }
    if !cfg.encryption_algorithm.trim().is_empty() {
        lines.push(format!(
            "encryption_algorithm = {}",
            quote(cfg.encryption_algorithm.trim())
        ));
    }
    if !cfg.data_compress_algo.trim().is_empty() && cfg.data_compress_algo != "None" {
        lines.push(format!(
            "data_compress_algo = {}",
            quote(cfg.data_compress_algo.trim())
        ));
    }

    encode_acl_v1(&cfg.acl, &mut lines);

    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn clean_list(values: &[String]) -> Vec<String> {
    values
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn encode_acl_v1(acl: &AclConfig, lines: &mut Vec<String>) {
    if acl.is_empty() {
        return;
    }
    if !acl.group.is_empty() {
        lines.push(String::new());
        lines.push("[acl.acl_v1.group]".to_owned());
        let members = clean_list(&acl.group.members);
        if !members.is_empty() {
            lines.push(format!("members = {}", array(&members)));
        }
        for decl in &acl.group.declares {
            let gname = decl.group_name.trim();
            if gname.is_empty() {
                continue;
            }
            lines.push(String::new());
            lines.push("[[acl.acl_v1.group.declares]]".to_owned());
            lines.push(format!("group_name = {}", quote(gname)));
            lines.push(format!("group_secret = {}", quote(decl.group_secret.trim())));
        }
    }
    for (ci, chain) in acl.chains.iter().enumerate() {
        let cname = if chain.name.trim().is_empty() {
            format!("chain_{}", ci + 1)
        } else {
            chain.name.trim().to_owned()
        };
        lines.push(String::new());
        lines.push("[[acl.acl_v1.chains]]".to_owned());
        lines.push(format!("name = {}", quote(&cname)));
        lines.push(format!("chain_type = {}", chain.chain_type.to_i32()));
        if !chain.description.trim().is_empty() {
            lines.push(format!("description = {}", quote(chain.description.trim())));
        }
        lines.push(format!("enabled = {}", chain.enabled));
        lines.push(format!("default_action = {}", chain.default_action.to_i32()));
        for (ri, rule) in chain.rules.iter().enumerate() {
            let rname = if rule.name.trim().is_empty() {
                format!("rule_{}", ri + 1)
            } else {
                rule.name.trim().to_owned()
            };
            lines.push(String::new());
            lines.push("[[acl.acl_v1.chains.rules]]".to_owned());
            lines.push(format!("name = {}", quote(&rname)));
            if !rule.description.trim().is_empty() {
                lines.push(format!("description = {}", quote(rule.description.trim())));
            }
            lines.push(format!("priority = {}", rule.priority));
            lines.push(format!("enabled = {}", rule.enabled));
            lines.push(format!("protocol = {}", rule.protocol.to_i32()));
            lines.push(format!("action = {}", rule.action.to_i32()));
            if rule.stateful {
                lines.push("stateful = true".to_owned());
            }
            let ports = clean_list(&rule.ports);
            if !ports.is_empty() {
                lines.push(format!("ports = {}", array(&ports)));
            }
            let src_ports = clean_list(&rule.source_ports);
            if !src_ports.is_empty() {
                lines.push(format!("source_ports = {}", array(&src_ports)));
            }
            let src_ips = clean_list(&rule.source_ips);
            if !src_ips.is_empty() {
                lines.push(format!("source_ips = {}", array(&src_ips)));
            }
            let dst_ips = clean_list(&rule.destination_ips);
            if !dst_ips.is_empty() {
                lines.push(format!("destination_ips = {}", array(&dst_ips)));
            }
            let src_groups = clean_list(&rule.source_groups);
            if !src_groups.is_empty() {
                lines.push(format!("source_groups = {}", array(&src_groups)));
            }
            let dst_groups = clean_list(&rule.destination_groups);
            if !dst_groups.is_empty() {
                lines.push(format!("destination_groups = {}", array(&dst_groups)));
            }
            if rule.rate_limit > 0 {
                lines.push(format!("rate_limit = {}", rule.rate_limit));
            }
            if rule.burst_limit > 0 {
                lines.push(format!("burst_limit = {}", rule.burst_limit));
            }
        }
    }
}

const TOP_LEVEL_KNOWN: &[&str] = &[
    "instance_name",
    "instance_id",
    "dhcp",
    "dhcpv6",
    "ipv4",
    "ipv6_public_addr_auto",
    "hostname",
    "listeners",
    "mapped_listeners",
    "routes",
    "exit_nodes",
    "mtu",
    "credential_file",
    "socks5_proxy",
    "stun_servers",
    "tcp_stun_servers",
    "peer",
    "proxy_network",
    "port_forward",
];

const FLAG_KNOWN: &[&str] = &[
    "latency_first",
    "use_smoltcp",
    "enable_ipv6",
    "enable_kcp_proxy",
    "disable_kcp_input",
    "enable_quic_proxy",
    "disable_quic_input",
    "disable_p2p",
    "p2p_only",
    "lazy_p2p",
    "bind_device",
    "no_tun",
    "enable_exit_node",
    "relay_all_peer_rpc",
    "need_p2p",
    "multi_thread",
    "multi_thread_count",
    "prefer_peer_relay",
    "enable_udp_fec",
    "enable_udp_fec_kcp",
    "enable_udp_fec_quic",
    "default_protocol",
    "encryption_algorithm",
    "data_compress_algo",
    "foreign_relay_bps_limit",
    "proxy_forward_by_system",
    "enable_encryption",
    "disable_tcp_hole_punching",
    "disable_udp_hole_punching",
    "disable_upnp",
    "enable_udp_broadcast_relay",
    "disable_sym_hole_punching",
    "accept_dns",
    "private_mode",
    "tld_dns_zone",
    "relay_network_whitelist",
    "dev_name",
    "instance_recv_bps_limit",
];

const IDENTITY_KNOWN: &[&str] = &["network_name", "network_secret"];

const VPN_KNOWN: &[&str] = &[
    "client_cidr",
    "client_network_addr",
    "client_network_len",
    "wireguard_listen",
];

fn table_is_empty(item: Option<&Item>) -> bool {
    item.and_then(Item::as_table)
        .map(|table| table.iter().next().is_none())
        .unwrap_or(false)
}

/// Keeps every key the structured editor does not understand, so parameters
/// added to EasyTier later survive a round trip through the form.
pub fn extras_from_toml(text: &str) -> Result<DocumentMut, String> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|e| format!("配置解析失败：{e}"))?;
    for key in TOP_LEVEL_KNOWN {
        doc.remove(key);
    }
    if let Some(table) = doc
        .as_table_mut()
        .get_mut("network_identity")
        .and_then(Item::as_table_mut)
    {
        for key in IDENTITY_KNOWN {
            table.remove(key);
        }
    }
    if let Some(table) = doc
        .as_table_mut()
        .get_mut("flags")
        .and_then(Item::as_table_mut)
    {
        for key in FLAG_KNOWN {
            table.remove(key);
        }
    }
    if let Some(table) = doc
        .as_table_mut()
        .get_mut("vpn_portal_config")
        .and_then(Item::as_table_mut)
    {
        for key in VPN_KNOWN {
            table.remove(key);
        }
    }
    if let Some(table) = doc
        .as_table_mut()
        .get_mut("acl")
        .and_then(Item::as_table_mut)
    {
        table.remove("acl_v1");
    }
    for key in ["network_identity", "flags", "vpn_portal_config", "acl"] {
        if table_is_empty(doc.as_table().get(key)) {
            doc.remove(key);
        }
    }
    Ok(doc)
}

pub fn extras_empty(extras: &DocumentMut) -> bool {
    extras.as_table().iter().next().is_none()
}

fn merge_item(dst: &mut Item, src: &Item) {
    if let (Some(dst_table), Some(src_table)) = (dst.as_table_mut(), src.as_table()) {
        for (key, value) in src_table.iter() {
            if let Some(existing) = dst_table.get_mut(key) {
                merge_item(existing, value);
            } else {
                dst_table.insert(key, value.clone());
            }
        }
    }
}

pub fn encode_with_extras(
    cfg: &NetworkConfig,
    extras: &DocumentMut,
    include_instance_id: bool,
) -> String {
    let base = encode_toml(cfg, include_instance_id);
    if extras_empty(extras) {
        return base;
    }
    let Ok(mut doc) = base.parse::<DocumentMut>() else {
        return base;
    };
    for (key, item) in extras.as_table().iter() {
        if let Some(existing) = doc.as_table_mut().get_mut(key) {
            merge_item(existing, item);
        } else {
            doc.as_table_mut().insert(key, item.clone());
        }
    }
    doc.to_string()
}

pub fn validate_cidrs(list: &[String]) -> Result<(), String> {
    for cidr in list {
        let text = cidr.trim();
        let Some((addr, len)) = text.split_once('/') else {
            return Err(format!("CIDR 格式不正确：{text}"));
        };
        let len_ok = len
            .trim()
            .parse::<u8>()
            .map(|len| len <= if addr.contains(':') { 128 } else { 32 })
            .unwrap_or(false);
        if !len_ok {
            return Err(format!("CIDR 前缀长度不正确：{text}"));
        }
        if !addr.contains(':') {
            let octets: Vec<&str> = addr.split('.').collect();
            let valid = octets.len() == 4
                && octets.iter().all(|o| {
                    !o.is_empty()
                        && o.len() <= 3
                        && o.chars().all(|c| c.is_ascii_digit())
                        && o.parse::<u16>().map(|v| v <= 255).unwrap_or(false)
                });
            if !valid {
                return Err(format!("CIDR 地址格式不正确：{text}"));
            }
        }
    }
    Ok(())
}

pub fn validate(cfg: &NetworkConfig) -> Result<(), String> {
    if cfg.network_name.trim().is_empty() {
        return Err("网络名称不能为空".to_owned());
    }
    if !cfg.dhcp {
        if cfg.virtual_ipv4.trim().is_empty() {
            return Err("手动模式下必须填写虚拟 IPv4 地址".to_owned());
        }
        let octets: Vec<&str> = cfg.virtual_ipv4.trim().split('.').collect();
        let valid = octets.len() == 4
            && octets.iter().all(|o| {
                !o.is_empty()
                    && o.len() <= 3
                    && o.chars().all(|c| c.is_ascii_digit())
                    && o.parse::<u16>().map(|v| v <= 255).unwrap_or(false)
            });
        if !valid {
            return Err("虚拟 IPv4 地址格式不正确".to_owned());
        }
        if cfg.network_length == 0 || cfg.network_length > 32 {
            return Err("子网前缀长度必须在 1-32 之间".to_owned());
        }
    }
    if cfg.enable_vpn_portal && cfg.vpn_portal_client_network_addr.trim().is_empty() {
        return Err("VPN 门户客户端网段地址不能为空".to_owned());
    }
    if cfg.enable_socks5 == Some(true) && (cfg.socks5_port == 0) {
        return Err("SOCKS5 端口必须在 1-65535 之间".to_owned());
    }
    if let Some(mtu) = cfg.mtu {
        if !(576..=9000).contains(&mtu) {
            return Err("MTU 必须在 576-9000 之间".to_owned());
        }
    }
    for fwd in &cfg.port_forwards {
        if fwd.bind_ip.trim().is_empty() || fwd.dst_ip.trim().is_empty() {
            return Err("端口转发必须填写完整的绑定与目标地址".to_owned());
        }
    }
    Ok(())
}

#[allow(dead_code)]
pub fn parse_whitelist(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
