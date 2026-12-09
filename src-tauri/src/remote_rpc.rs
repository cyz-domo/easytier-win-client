//! Remote EasyTier node configuration management.
//!
//! Talks to a remote `easytier-core` RPC portal over the EasyTier virtual
//! network using the same `easytier` crate version as the bundled core, so
//! wire formats and instance-identifier selectors match without runtime
//! compat shims.
//!
//! Security model (mirrors easytier-macos `EasyTierGuiFFI`):
//! - only `tcp://<ip>:<port>` literals inside private/virtual ranges;
//! - an explicit service+method whitelist;
//! - per-endpoint and global concurrency limits, connect/call timeouts, and
//!   a cooldown after failed connects.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use easytier::proto::rpc_types::controller::Controller;
use easytier::proto::{
    api::{
        config::{
            AclPatch, ConfigPatchAction, ConfigRpc, ConfigRpcClientFactory, ExitNodePatch,
            GetConfigRequest, InstanceConfigPatch, PatchConfigRequest, PortForwardPatch,
            ProxyNetworkPatch, RoutePatch, StringPatch, UrlPatch,
        },
        instance::{
            AclManageRpc, AclManageRpcClientFactory, GetWhitelistRequest, InstanceIdentifier,
            ListPeerRequest, ListRouteRequest, PeerManageRpc, PeerManageRpcClientFactory,
            ShowNodeInfoRequest,
        },
        manage::{
            ListNetworkInstanceMetaRequest, ListNetworkInstanceRequest, NetworkConfig,
            PortForwardConfig, RunNetworkInstanceRequest, ValidateConfigRequest,
            WebClientService, WebClientServiceClientFactory,
        },
    },
    common::{
        socket_addr, IpAddr as PbIpAddr, Ipv4Addr as PbIpv4Addr, Ipv4Inet as PbIpv4Inet,
        Ipv6Addr as PbIpv6Addr, Ipv6Inet as PbIpv6Inet, PortForwardConfigPb,
        SocketAddr as PbSocketAddr, SocketType, Url as PbUrl, Uuid as PbUuid,
    },
    rpc_impl::standalone::StandAloneClient,
    rpc_types::controller::BaseController,
};
use easytier::tunnel::tcp::TcpTunnelConnector;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const COOLDOWN: Duration = Duration::from_secs(30);
const RPC_MAX_CONCURRENT_PER_ENDPOINT: usize = 2;
const RPC_MAX_CONCURRENT_TOTAL: usize = 4;
/// Each cached endpoint holds a live TCP tunnel and buffers; bound the pool
/// and evict oldest-inserted entries so dead ports/hosts cannot accumulate.
const RPC_MAX_ENDPOINTS: usize = 32;

static RPC_RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("failed to build RPC runtime")
});

static RPC_TOTAL_LIMIT: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(RPC_MAX_CONCURRENT_TOTAL)));

struct RpcEndpoint {
    #[allow(dead_code)]
    url: String,
    limit: Arc<tokio::sync::Semaphore>,
    client: tokio::sync::Mutex<StandAloneClient<TcpTunnelConnector>>,
    state: Mutex<RpcEndpointState>,
}

#[derive(Default)]
struct RpcEndpointState {
    cooldown_until: Option<Instant>,
    last_error: Option<String>,
}

static RPC_CLIENTS: LazyLock<Mutex<HashMap<String, Arc<RpcEndpoint>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Insertion order of endpoint keys, used to evict the oldest entry when the
/// pool reaches RPC_MAX_ENDPOINTS. May contain keys already removed via the
/// failure paths; those are skipped during eviction.
static RPC_CLIENT_ORDER: LazyLock<Mutex<Vec<String>>> = LazyLock::new(|| Mutex::new(Vec::new()));

#[derive(Debug)]
enum RpcError {
    Validate(String),
    Unavailable(String),
    Busy(String),
    Timeout(String),
    Denied(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Validate(m) | RpcError::Unavailable(m) | RpcError::Busy(m)
            | RpcError::Timeout(m) | RpcError::Denied(m) => write!(f, "{m}"),
        }
    }
}

fn endpoint_for(host: &str, port: u16) -> Result<Arc<RpcEndpoint>, RpcError> {
    let url = validate_rpc_url(host, port)?;
    let client_id = format!("rpc-{host}-{port}");
    let mut clients = RPC_CLIENTS.lock().map_err(|_| RpcError::Busy("RPC endpoint table unavailable".into()))?;
    if let Some(ep) = clients.get(&client_id) {
        return Ok(Arc::clone(ep));
    }
    if clients.len() >= RPC_MAX_ENDPOINTS {
        let mut order = RPC_CLIENT_ORDER
            .lock()
            .map_err(|_| RpcError::Busy("RPC endpoint table unavailable".into()))?;
        while clients.len() >= RPC_MAX_ENDPOINTS {
            let Some(oldest) = order.first().cloned() else { break };
            order.remove(0);
            clients.remove(&oldest);
        }
    }
    let connector = TcpTunnelConnector::new(url.clone());
    let endpoint = Arc::new(RpcEndpoint {
        url: url.to_string(),
        limit: Arc::new(tokio::sync::Semaphore::new(RPC_MAX_CONCURRENT_PER_ENDPOINT)),
        client: tokio::sync::Mutex::new(StandAloneClient::new(connector)),
        state: Mutex::new(RpcEndpointState::default()),
    });
    clients.insert(client_id.clone(), Arc::clone(&endpoint));
    if let Ok(mut order) = RPC_CLIENT_ORDER.lock() {
        if !order.contains(&client_id) {
            order.push(client_id);
        }
    }
    Ok(endpoint)
}

/// Drop the cached endpoint for a local instance's RPC portal. Called when an
/// instance is stopped or removed so its TCP tunnel and buffers are released
/// instead of lingering until the next failed poll.
pub fn drop_local_endpoint(port: u16) {
    let key = format!("rpc-127.0.0.1-{port}");
    if let Ok(mut clients) = RPC_CLIENTS.lock() {
        clients.remove(&key);
    }
    if let Ok(mut order) = RPC_CLIENT_ORDER.lock() {
        order.retain(|k| k != &key);
    }
}

fn validate_rpc_url(host: &str, port: u16) -> Result<url::Url, RpcError> {
    if port == 0 {
        return Err(RpcError::Validate("RPC URL must include a port".into()));
    }
    let ip: IpAddr = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .map_err(|_| RpcError::Validate("RPC URL host must be an IP address, not a domain name".into()))?;
    if !is_allowed_rpc_ip(ip) {
        return Err(RpcError::Validate(
            "RPC URL host must be a private, loopback, link-local, or EasyTier virtual IP".into(),
        ));
    }
    let s = match ip {
        IpAddr::V4(v4) => format!("tcp://{v4}:{port}"),
        IpAddr::V6(v6) => format!("tcp://[{v6}]:{port}"),
    };
    url::Url::parse(&s).map_err(|e| RpcError::Validate(format!("invalid RPC URL: {e}")))
}

fn is_allowed_rpc_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(addr) => is_allowed_ipv4(addr),
        IpAddr::V6(addr) => is_allowed_ipv6(addr),
    }
}

fn is_allowed_ipv4(addr: Ipv4Addr) -> bool {
    let o = addr.octets();
    if matches!(o, [192, 168, ..] | [127, ..] | [169, 254, ..]) {
        return true;
    }
    match o {
        [10, ..] => true,
        [172, second, ..] => (16..=31).contains(&second),
        [100, second, ..] => (64..=127).contains(&second),
        _ => false,
    }
}

fn is_allowed_ipv6(addr: Ipv6Addr) -> bool {
    addr.is_loopback() || (addr.segments()[0] & 0xfe00) == 0xfc00 || (addr.segments()[0] & 0xffc0) == 0xfe80
}

/// Only these service methods may be invoked on a remote node.
fn is_allowed_service_method(service: &str, method: &str) -> bool {
    match service {
        "api.config.ConfigRpcService" => matches!(method, "get_config" | "patch_config"),
        "api.instance.PeerManageRpcService" => {
            matches!(method, "list_peer" | "list_route" | "show_node_info")
        }
        "api.instance.AclManageRpcService" => matches!(method, "get_whitelist"),
        "api.manage.WebClientService" => matches!(
            method,
            "list_network_instance" | "list_network_instance_meta" | "run_network_instance"
        ),
        _ => false,
    }
}

async fn acquire_rpc_permit(semaphore: Arc<tokio::sync::Semaphore>, label: &str) -> Result<tokio::sync::OwnedSemaphorePermit, RpcError> {
    tokio::time::timeout(CALL_TIMEOUT, semaphore.acquire_owned())
        .await
        .map_err(|_| RpcError::Busy(format!("EasyTier RPC is busy waiting for {label} capacity. Try again shortly.")))?
        .map_err(|_| RpcError::Busy(format!("EasyTier RPC {label} limiter is closed.")))
}

async fn call_with_endpoint<T>(
    endpoint: &RpcEndpoint,
    endpoint_key: &str,
    label: &str,
    f: impl FnOnce(&mut StandAloneClient<TcpTunnelConnector>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + '_>>,
) -> Result<T, RpcError> {
    {
        let state = endpoint.state.lock().map_err(|_| RpcError::Busy("endpoint state unavailable".into()))?;
        if let Some(until) = state.cooldown_until {
            if Instant::now() < until {
                return Err(RpcError::Unavailable(
                    state.last_error.clone().unwrap_or_else(|| "remote endpoint in cooldown".into()),
                ));
            }
        }
    }
    let _global = acquire_rpc_permit(Arc::clone(&RPC_TOTAL_LIMIT), "global RPC").await?;
    let _per_ep = acquire_rpc_permit(Arc::clone(&endpoint.limit), "endpoint RPC").await?;
    let mut guard = endpoint.client.lock().await;
    match tokio::time::timeout(CALL_TIMEOUT, f(&mut guard)).await {
        Ok(Ok(v)) => Ok(v),
        // A dead tunnel is not always reported by take_error(); drop the whole
        // cached endpoint so the next call rebuilds a fresh TCP + RPC session
        // instead of retrying on a stale connection forever.
        Ok(Err(e)) => {
            if let Ok(mut clients) = RPC_CLIENTS.lock() {
                clients.remove(endpoint_key);
            }
            Err(RpcError::Unavailable(format!("Remote EasyTier RPC failed: {e}")))
        }
        Err(_) => {
            if let Ok(mut clients) = RPC_CLIENTS.lock() {
                clients.remove(endpoint_key);
            }
            let message = format!("EasyTier RPC {label} timed out after {} seconds.", CALL_TIMEOUT.as_secs());
            Err(RpcError::Timeout(message))
        }
    }
}

/// RPC calls use the controller default of 5s; slow links over the VPN need
/// more headroom, so build a controller with a longer deadline.
fn rpc_controller() -> BaseController {
    let mut ctrl = BaseController::default();
    ctrl.set_timeout_ms(CALL_TIMEOUT.as_millis() as i32);
    ctrl
}

/// A portal that accepts TCP but never answers is almost always the remote
/// whitelist rejecting a non-loopback source (default allowlist is loopback
/// only). Translate the raw timeout into an actionable hint.
pub use crate::portal_args::build_rpc_portal_args;

// ---------------------------------------------------------------------------
// Local status queries (peer/route/node) over a persistent RPC connection.
// Replaces spawning three easytier-cli processes per status refresh: the
// endpoint pool keeps one TCP connection per instance and answers in
// milliseconds instead of ~100ms+ of process-creation overhead per call.
// Output JSON mirrors easytier-cli's `peer`/`route`/`node` shapes so the
// frontend parsing stays unchanged.
// ---------------------------------------------------------------------------

fn cost_to_str(cost: i32) -> String {
    if cost == 1 {
        "p2p".to_string()
    } else {
        format!("relay({cost})")
    }
}

/// Mirror humansize::DECIMAL ("1.83 kB") used by easytier-cli.
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "kB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.2} {}", UNITS[unit])
}

fn pair_latency(p: &easytier::proto::api::instance::PeerRoutePair) -> Option<f64> {
    p.get_latency_ms()
}

fn peer_item(
    p: &easytier::proto::api::instance::PeerRoutePair,
) -> serde_json::Value {
    let route = p.route.clone().unwrap_or_default();
    let lat_ms = if route.cost == 1 {
        p.get_latency_ms().unwrap_or(0.0)
    } else {
        route.path_latency_latency_first() as f64
    };
    serde_json::json!({
        "cidr": route.ipv4_addr.as_ref().map(|ip| ip.to_string()).unwrap_or_default(),
        "ipv4": route.ipv4_addr.as_ref().and_then(|ip| ip.address.as_ref()).map(|a| std::net::Ipv4Addr::from(a.addr).to_string()).unwrap_or_default(),
        "hostname": route.hostname,
        "cost": cost_to_str(route.cost),
        "lat_ms": format!("{lat_ms:.2}"),
        "loss_rate": format!("{:.1}%", p.get_loss_rate().unwrap_or(0.0) * 100.0),
        "rx_bytes": human_size(p.get_rx_bytes().unwrap_or(0)),
        "tx_bytes": human_size(p.get_tx_bytes().unwrap_or(0)),
        "tunnel_proto": p.get_conn_protos().unwrap_or_default().join(","),
        "nat_type": p.get_udp_nat_type(),
        "id": route.peer_id.to_string(),
        "version": if route.version.is_empty() { "unknown".to_string() } else { route.version },
    })
}

fn route_item(
    p: &easytier::proto::api::instance::PeerRoutePair,
    peer_routes: &[easytier::proto::api::instance::PeerRoutePair],
    local: &easytier::proto::api::instance::NodeInfo,
) -> serde_json::Value {
    let route = p.route.clone().unwrap_or_default();
    let find_pair = |peer_id: u32| {
        peer_routes
            .iter()
            .find(|pair| pair.route.clone().unwrap_or_default().peer_id == peer_id)
    };
    let next_hop_pair = find_pair(route.next_hop_peer_id);
    let next_hop_lat_first = find_pair(route.next_hop_peer_id_latency_first.unwrap_or_default());

    let nh_ipv4 = |pair: Option<&easytier::proto::api::instance::PeerRoutePair>, direct: bool| -> String {
        if direct {
            "DIRECT".to_string()
        } else {
            pair.and_then(|x| x.route.as_ref())
                .and_then(|r| r.ipv4_addr.as_ref())
                .map(|ip| ip.to_string())
                .unwrap_or_default()
        }
    };
    let nh_host = |pair: Option<&easytier::proto::api::instance::PeerRoutePair>, direct: bool| -> String {
        if direct {
            "DIRECT".to_string()
        } else {
            pair.and_then(|x| x.route.as_ref()).map(|r| r.hostname.clone()).unwrap_or_default()
        }
    };

    serde_json::json!({
        "ipv4": route.ipv4_addr.as_ref().map(|ip| ip.to_string()).unwrap_or_default(),
        "hostname": route.hostname,
        "proxy_cidrs": route.proxy_cidrs.join(","),
        "next_hop_ipv4": nh_ipv4(next_hop_pair, route.cost == 1),
        "next_hop_hostname": nh_host(next_hop_pair, route.cost == 1),
        "next_hop_lat": next_hop_pair.map(|x| x.get_latency_ms().unwrap_or(0.0)).unwrap_or(0.0),
        "path_len": route.cost,
        "path_latency": route.path_latency,
        "next_hop_ipv4_lat_first": nh_ipv4(next_hop_lat_first, route.cost_latency_first.unwrap_or_default() == 1),
        "next_hop_hostname_lat_first": nh_host(next_hop_lat_first, route.cost_latency_first.unwrap_or_default() == 1),
        "path_len_lat_first": route.cost_latency_first.unwrap_or_default(),
        "path_latency_lat_first": route.path_latency_latency_first,
        "version": route.version,
        "_local": false,
        // local-node row (mirrors CLI's first RouteTableItem)
        "local_ipv4": local.ipv4_addr,
        "local_hostname": local.hostname,
        "local_proxy_cidrs": local.proxy_cidrs.join(", "),
        "local_version": local.version,
    })
}

/// Query one local instance's peer/route/node state over the persistent
/// connection and return CLI-compatible JSON.
pub async fn local_status_query(port: u16) -> Result<Value, String> {
    let endpoint = endpoint_for("127.0.0.1", port).map_err(|e| e.to_string())?;
    let result = call_with_endpoint(&endpoint, &format!("rpc-127.0.0.1-{port}"), "status", |client| {
        Box::pin(async move {
            let ctrl = rpc_controller();
            let node_stub = client
                .scoped_client::<PeerManageRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            // While the core is starting (or has no instance registered yet)
            // the portal answers but rejects instance-scoped calls. Treat that
            // window as "pending" instead of an error so the UI keeps polling.
            let node_info = match node_stub
                .show_node_info(ctrl.clone(), ShowNodeInfoRequest { instance: None })
                .await
            {
                Ok(resp) => resp.node_info,
                Err(e) => {
                    let raw = format!("{e:#}");
                    if raw.contains("Instance not found")
                        || raw.contains("API service not available")
                        || raw.contains("No instance matches")
                    {
                        return Ok((None, Vec::new(), Vec::new())); // instance pending
                    }
                    return Err(format!("show_node_info failed: {raw}"));
                }
            };

            let peer_stub = client
                .scoped_client::<PeerManageRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let peers = peer_stub
                .list_peer(ctrl.clone(), ListPeerRequest { instance: None })
                .await
                .map_err(|e| format!("list_peer failed: {e:#}"))?
                .peer_infos;

            let route_stub = client
                .scoped_client::<PeerManageRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let routes = route_stub
                .list_route(ctrl, ListRouteRequest { instance: None })
                .await
                .map_err(|e| format!("list_route failed: {e:#}"))?
                .routes;

            Ok((node_info, peers, routes))
        })
    })
    .await;

    let (node_info, peers, routes) = match result {
        Ok((None, _, _)) => {
            // Core is up but the instance is not registered yet.
            return Ok(serde_json::json!({
                "peers": [], "routes": [], "node": null, "pending": true,
            }));
        }
        Ok((Some(node_info), peers, routes)) => (node_info, peers, routes),
        Err(e) => {
            if matches!(e, RpcError::Unavailable(_) | RpcError::Timeout(_)) {
                if let Ok(mut clients) = RPC_CLIENTS.lock() {
                    clients.remove(&format!("rpc-127.0.0.1-{port}"));
                }
            }
            return Err(e.to_string());
        }
    };

    let pairs = easytier::proto::api::instance::list_peer_route_pair(peers, routes.clone());

    let mut peer_items: Vec<Value> = pairs.iter().map(peer_item).collect();
    // Local-node row, mirroring easytier-cli's PeerTableItem::from(NodeInfo).
    peer_items.insert(
        0,
        serde_json::json!({
            "cidr": node_info.ipv4_addr,
            "ipv4": node_info.ipv4_addr.split('/').next().unwrap_or_default(),
            "hostname": node_info.hostname,
            "cost": "Local",
            "lat_ms": "-",
            "loss_rate": "-",
            "rx_bytes": "-",
            "tx_bytes": "-",
            "tunnel_proto": "-",
            "nat_type": node_info.stun_info.as_ref().map(|s| {
                easytier::proto::common::NatType::try_from(s.udp_nat_type).map(|n| format!("{n:?}")).unwrap_or_else(|_| "Unknown".into())
            }).unwrap_or_else(|| "Unknown".into()),
            "id": node_info.peer_id.to_string(),
            "version": node_info.version,
        }),
    );

    let mut route_items: Vec<Value> = Vec::new();
    route_items.push(serde_json::json!({
        "ipv4": node_info.ipv4_addr,
        "hostname": node_info.hostname,
        "proxy_cidrs": node_info.proxy_cidrs.join(", "),
        "next_hop_ipv4": "-",
        "next_hop_hostname": "Local",
        "next_hop_lat": 0.0,
        "path_len": 0,
        "path_latency": 0,
        "next_hop_ipv4_lat_first": "-",
        "next_hop_hostname_lat_first": "Local",
        "path_len_lat_first": 0,
        "path_latency_lat_first": 0,
        "version": node_info.version,
    }));
    for p in &pairs {
        if p.route.as_ref().map(|r| r.cost).unwrap_or_default() == 0 && p.route.as_ref().map(|r| r.peer_id).unwrap_or_default() == node_info.peer_id {
            continue; // local route row already inserted
        }
        route_items.push(route_item(p, &pairs, &node_info));
    }

    let stun = node_info.stun_info.as_ref();
    Ok(serde_json::json!({
        "peers": peer_items,
        "routes": route_items,
        "node": {
            "peer_id": node_info.peer_id,
            "ipv4_addr": node_info.ipv4_addr,
            "hostname": node_info.hostname,
            "version": node_info.version,
            "stun_info": stun.map(|s| serde_json::json!({
                "udp_nat_type": s.udp_nat_type,
                "public_ip": s.public_ip,
            })),
            "listeners": node_info.listeners,
            "proxy_cidrs": node_info.proxy_cidrs,
        },
    }))
}

/// Fetch the running local instance's authoritative configuration rendered as
/// canonical TOML (`ConfigRpc::get_config` -> `WebClientService::validate_config`).
/// Used by `easytier-service` to persist remote RPC edits back into `instances.json`.
pub async fn fetch_local_running_toml(port: u16) -> Result<String, String> {
    let endpoint = endpoint_for("127.0.0.1", port).map_err(|e| e.to_string())?;
    let result = call_with_endpoint(&endpoint, &format!("rpc-127.0.0.1-{port}"), "fetch_local_toml", |client| {
        Box::pin(async move {
            let cfg_stub = client
                .scoped_client::<ConfigRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let resp = cfg_stub
                .get_config(rpc_controller(), GetConfigRequest { instance: None })
                .await
                .map_err(|e| format!("get_config failed: {e:#}"))?;
            let Some(cfg) = resp.config else {
                return Err("empty config".to_string());
            };
            let web_stub = client
                .scoped_client::<WebClientServiceClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let validated = web_stub
                .validate_config(rpc_controller(), ValidateConfigRequest { config: Some(cfg) })
                .await
                .map_err(|e| format!("validate_config failed: {e:#}"))?;
            if validated.toml_config.trim().is_empty() {
                return Err("empty toml output".to_string());
            }
            Ok(validated.toml_config)
        })
    })
    .await;
    result.map_err(|e| e.to_string())
}

fn explain_timeout(method: &str, e: &easytier::proto::rpc_types::error::Error) -> String {
    let raw = format!("{e:#}");
    if raw.contains("Timeout") || raw.contains("deadline") {
        format!(
            "{method} failed: {raw}。已连上对端但对端未应答：请在对端设备的设置里开启「允许远程管理」并确认其白名单包含本机的虚拟 IP，然后在对端重启网络。若对端已配置过白名单，通常说明对端核心进程尚未以新参数重启（此时对端仅接受环回连接）"
        )
    } else {
        format!("{method} failed: {raw}")
    }
}

fn set_connect_cooldown(endpoint: &RpcEndpoint, message: String) {
    if let Ok(mut state) = endpoint.state.lock() {
        state.cooldown_until = Some(Instant::now() + COOLDOWN);
        state.last_error = Some(message);
    }
}

fn instance_identifier(instance_id: &str) -> Result<InstanceIdentifier, RpcError> {
    let uuid = uuid::Uuid::parse_str(instance_id)
        .map_err(|_| RpcError::Validate(format!("invalid remote instance id: {instance_id}")))?;
    Ok(InstanceIdentifier {
        selector: Some(easytier::proto::api::instance::instance_identifier::Selector::Id(
            easytier::proto::common::Uuid::from(uuid),
        )),
    })
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RemoteInstanceInfo {
    pub instance_id: String,
    pub hostname: String,
    pub virtual_ip: String,
    #[serde(default)]
    pub port: u16,
}

#[derive(Debug)]
enum PortProbeOutcome {
    Exact(RemoteInstanceInfo),
    SingleFallback(RemoteInstanceInfo),
    Mismatch(String),
}

/// Inspect ONLY the instances actually hosted inside the `easytier-core`
/// process listening on `host:port`. Never pulls remote peers' `inst_id` from
/// `list_route` (which belong to other nodes and cause `Instance not found` on
/// `get_config`).
async fn probe_local_instances_on_port(
    host: &str,
    port: u16,
    target_ip: &str,
) -> Result<PortProbeOutcome, String> {
    let endpoint = endpoint_for(host, port).map_err(|e| e.to_string())?;
    let ip = target_ip
        .split('/')
        .next()
        .unwrap_or(target_ip)
        .trim()
        .to_string();

    let result = call_with_endpoint(&endpoint, &format!("rpc-{host}-{port}"), "discover", |client| {
        let ip = ip.clone();
        Box::pin(async move {
            let node_stub = client
                .scoped_client::<PeerManageRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;

            // First try listing all instances hosted in this core process (handles
            // single-process multi-instance setups cleanly).
            let mut hosted_ids: Vec<uuid::Uuid> = Vec::new();
            if let Ok(web_stub) = client
                .scoped_client::<WebClientServiceClientFactory<BaseController>>("".to_string())
                .await
            {
                if let Ok(resp) = web_stub
                    .list_network_instance(rpc_controller(), ListNetworkInstanceRequest {})
                    .await
                {
                    hosted_ids = resp.inst_ids.into_iter().map(Into::into).collect();
                }
            }

            let mut found_nodes: Vec<(String, String, String)> = Vec::new();
            if !hosted_ids.is_empty() {
                for id in hosted_ids {
                    let ident = InstanceIdentifier {
                        selector: Some(
                            easytier::proto::api::instance::instance_identifier::Selector::Id(
                                PbUuid::from(id),
                            ),
                        ),
                    };
                    if let Ok(resp) = node_stub
                        .show_node_info(rpc_controller(), ShowNodeInfoRequest { instance: Some(ident) })
                        .await
                    {
                        if let Some(info) = resp.node_info {
                            let node_ip = info
                                .ipv4_addr
                                .split('/')
                                .next()
                                .unwrap_or_default()
                                .trim()
                                .to_string();
                            let inst_id = if info.inst_id.is_empty() {
                                id.to_string()
                            } else {
                                info.inst_id.clone()
                            };
                            found_nodes.push((inst_id, info.hostname.clone(), node_ip));
                        }
                    }
                }
            } else {
                // Fallback for older cores where WebClientService::list_network_instance
                // is unavailable: query the default single instance directly.
                let node_info = node_stub
                    .show_node_info(rpc_controller(), ShowNodeInfoRequest { instance: None })
                    .await
                    .map_err(|e| explain_timeout("show_node_info", &e))?
                    .node_info
                    .ok_or_else(|| "node info unavailable".to_string())?;
                let node_ip = node_info
                    .ipv4_addr
                    .split('/')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if node_info.inst_id.is_empty() {
                    return Err("该节点未上报实例 ID（可能版本过旧或未开启配置管理）".to_string());
                }
                found_nodes.push((node_info.inst_id.clone(), node_info.hostname.clone(), node_ip));
            }

            // 1. Exact virtual IP match among instances hosted on this port.
            if let Some((inst_id, hostname, node_ip)) =
                found_nodes.iter().find(|(_, _, nip)| nip == &ip)
            {
                return Ok(PortProbeOutcome::Exact(RemoteInstanceInfo {
                    instance_id: inst_id.clone(),
                    hostname: hostname.clone(),
                    virtual_ip: node_ip.clone(),
                    port,
                }));
            }

            // 2. If only one instance is hosted on this port, keep it as a fallback
            //    (useful when connecting via a physical LAN IP like 192.168.x.x).
            if found_nodes.len() == 1 {
                let (inst_id, hostname, node_ip) = &found_nodes[0];
                return Ok(PortProbeOutcome::SingleFallback(RemoteInstanceInfo {
                    instance_id: inst_id.clone(),
                    hostname: hostname.clone(),
                    virtual_ip: node_ip.clone(),
                    port,
                }));
            }

            let ips: Vec<&str> = found_nodes.iter().map(|(_, _, nip)| nip.as_str()).collect();
            Ok(PortProbeOutcome::Mismatch(format!(
                "该端口托管的实例 IP 为 [{}]，与目标 {ip} 不匹配",
                ips.join(", ")
            )))
        })
    })
    .await;

    match result {
        Ok(outcome) => Ok(outcome),
        Err(RpcError::Unavailable(m))
        | Err(RpcError::Validate(m))
        | Err(RpcError::Busy(m))
        | Err(RpcError::Timeout(m))
        | Err(RpcError::Denied(m)) => {
            set_connect_cooldown(&endpoint, m.clone());
            Err(m)
        }
    }
}

/// Discover the remote instance UUID hosted on `host:port` matching `virtual_ip`.
pub async fn discover_remote_instance(host: &str, port: u16, virtual_ip: &str) -> Result<RemoteInstanceInfo, String> {
    match probe_local_instances_on_port(host, port, virtual_ip).await? {
        PortProbeOutcome::Exact(info) | PortProbeOutcome::SingleFallback(info) => Ok(info),
        PortProbeOutcome::Mismatch(reason) => Err(reason),
    }
}

/// Standard EasyTier RPC port auto-allocation range (`15888..=15919`), covering
/// both upstream `easytier-core` (`15888..15900`) and multi-instance clients.
const AUTO_DISCOVER_PORT_START: u16 = 15888;
const AUTO_DISCOVER_PORT_END: u16 = 15919;
const TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(1200);

/// Build the deduplicated candidate port list: caller's preferred ports first,
/// followed by the standard EasyTier range `15888..=15919`.
fn build_candidate_ports(preferred: &[u16], include_default_range: bool) -> Vec<u16> {
    let mut ports = Vec::new();
    for &p in preferred {
        if p > 0 && !ports.contains(&p) {
            ports.push(p);
        }
    }
    if include_default_range {
        for p in AUTO_DISCOVER_PORT_START..=AUTO_DISCOVER_PORT_END {
            if !ports.contains(&p) {
                ports.push(p);
            }
        }
    }
    ports
}

/// Fast two-phase remote RPC port auto-discovery:
/// 1. Concurrently TCP-probe all candidate ports with a short timeout (does not
///    consume RPC semaphore permits; refused ports fail in milliseconds).
/// 2. Run `discover_remote_instance` only on ports that accepted TCP, matching
///    `virtual_ip` so multi-instance hosts resolve to the exact instance port.
pub async fn auto_discover_remote_instance(
    host: &str,
    preferred_ports: &[u16],
    virtual_ip: &str,
    scan_default_range: bool,
) -> Result<RemoteInstanceInfo, String> {
    let ip: IpAddr = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .map_err(|_| "RPC URL host must be an IP address, not a domain name".to_string())?;
    if !is_allowed_rpc_ip(ip) {
        return Err(
            "RPC URL host must be a private, loopback, link-local, or EasyTier virtual IP"
                .to_string(),
        );
    }

    let candidates = build_candidate_ports(preferred_ports, scan_default_range);
    if candidates.is_empty() {
        return Err("未提供可探测的 RPC 端口".to_string());
    }

    // Phase 1: concurrent lightweight TCP pre-scan (up to 16 in flight).
    let limiter = Arc::new(tokio::sync::Semaphore::new(16));
    let mut handles = Vec::with_capacity(candidates.len());
    for (idx, port) in candidates.iter().copied().enumerate() {
        let permit_sem = Arc::clone(&limiter);
        handles.push(tokio::spawn(async move {
            let _permit = permit_sem.acquire_owned().await.ok()?;
            let addr = std::net::SocketAddr::new(ip, port);
            match tokio::time::timeout(TCP_PROBE_TIMEOUT, tokio::net::TcpStream::connect(addr))
                .await
            {
                Ok(Ok(_stream)) => Some((idx, port)),
                _ => None,
            }
        }));
    }

    let mut open_ports: Vec<(usize, u16)> = Vec::new();
    for h in handles {
        if let Ok(Some(hit)) = h.await {
            open_ports.push(hit);
        }
    }
    open_ports.sort_by_key(|(idx, _)| *idx);

    if open_ports.is_empty() {
        let range_hint = if scan_default_range {
            format!("（已扫描 {AUTO_DISCOVER_PORT_START}-{AUTO_DISCOVER_PORT_END} 及指定端口）")
        } else {
            format!(
                "（已探测端口 {}）",
                candidates
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        return Err(format!(
            "未在目标设备 {host} 发现开放的 RPC 端口{range_hint}：请确认对端已开启「允许远程管理」且防火墙放行对应端口，或手动填写对端 RPC 端口"
        ));
    }

    // Phase 2: validate each open port via EasyTier RPC.
    // Prefer an exact `virtual_ip` match across all open ports; only fall back
    // to a single-instance port (e.g. when connecting via physical LAN IP) if
    // no port had an exact virtual IP match.
    let mut fallback: Option<RemoteInstanceInfo> = None;
    let mut last_err = String::new();
    for (_, port) in &open_ports {
        match probe_local_instances_on_port(host, *port, virtual_ip).await {
            Ok(PortProbeOutcome::Exact(info)) => return Ok(info),
            Ok(PortProbeOutcome::SingleFallback(info)) => {
                if fallback.is_none() {
                    fallback = Some(info);
                }
            }
            Ok(PortProbeOutcome::Mismatch(reason)) => {
                last_err = format!("端口 {port}: {reason}");
            }
            Err(e) => {
                last_err = format!("端口 {port}: {e}");
            }
        }
    }
    if let Some(info) = fallback {
        return Ok(info);
    }

    let ports_str = open_ports
        .iter()
        .map(|(_, p)| p.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if last_err.is_empty() {
        Err(format!("已探测到开放端口 [{ports_str}]，但未匹配到目标实例"))
    } else {
        Err(format!("已探测开放端口 [{ports_str}]，但均未成功读取：{last_err}"))
    }
}

/// Fetch the remote instance's full config (`get_config`), plus best-effort
/// TCP/UDP whitelist (`get_whitelist`) and writability (`list_network_instance_meta`).
pub async fn load_remote_config(host: &str, port: u16, instance_id: &str) -> Result<Value, String> {
    let endpoint = endpoint_for(host, port).map_err(|e| e.to_string())?;
    let ident = instance_identifier(instance_id).map_err(|e| e.to_string())?;
    let inst_uuid = uuid::Uuid::parse_str(instance_id)
        .map_err(|_| format!("invalid remote instance id: {instance_id}"))?;
    let result = call_with_endpoint(&endpoint, &format!("rpc-{host}-{port}"), "get_config", |client| {
        let ident = ident.clone();
        Box::pin(async move {
            let stub = client
                .scoped_client::<ConfigRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let response = stub
                .get_config(rpc_controller(), GetConfigRequest { instance: Some(ident.clone()) })
                .await
                .map_err(|e| format!("get_config failed: {e:#}"))?;
            let mut val =
                serde_json::to_value(response).map_err(|e| format!("failed to encode config: {e}"))?;

            // Best-effort: fetch TCP/UDP port whitelists (not included in NetworkConfig).
            let (tcp_wl, udp_wl) = match client
                .scoped_client::<AclManageRpcClientFactory<BaseController>>("".to_string())
                .await
            {
                Ok(acl_stub) => match acl_stub
                    .get_whitelist(rpc_controller(), GetWhitelistRequest { instance: Some(ident) })
                    .await
                {
                    Ok(wl) => (wl.tcp_ports, wl.udp_ports),
                    Err(_) => (Vec::new(), Vec::new()),
                },
                Err(_) => (Vec::new(), Vec::new()),
            };

            // Best-effort: check ConfigFilePermission::READ_ONLY (bit 0) via WebClientService.
            let can_overwrite = match client
                .scoped_client::<WebClientServiceClientFactory<BaseController>>("".to_string())
                .await
            {
                Ok(web_stub) => match web_stub
                    .list_network_instance_meta(
                        rpc_controller(),
                        ListNetworkInstanceMetaRequest { inst_ids: vec![PbUuid::from(inst_uuid)] },
                    )
                    .await
                {
                    Ok(resp) => resp
                        .metas
                        .first()
                        .map(|m| (m.config_permission & 1) == 0)
                        .unwrap_or(false),
                    Err(_) => false,
                },
                Err(_) => false,
            };

            if let Some(obj) = val.as_object_mut() {
                obj.insert("tcp_whitelist".to_string(), serde_json::json!(tcp_wl));
                obj.insert("udp_whitelist".to_string(), serde_json::json!(udp_wl));
                obj.insert("can_overwrite".to_string(), serde_json::json!(can_overwrite));
            }
            Ok(val)
        })
    })
    .await;
    match result {
        Ok(v) => Ok(v),
        Err(e) => {
            if matches!(e, RpcError::Unavailable(_)) {
                set_connect_cooldown(&endpoint, e.to_string());
            }
            Err(e.to_string())
        }
    }
}

/// Allowed top-level keys inside a semantic remote patch request.
const ALLOWED_PATCH_KEYS: &[&str] = &[
    "hostname",
    "ipv4",
    "ipv6",
    "port_forwards",
    "proxy_networks_add",
    "proxy_networks_remove",
    "routes",
    "exit_nodes",
    "mapped_listeners",
    "connectors_add",
    "connectors_remove",
    "tcp_whitelist",
    "udp_whitelist",
    "disable_relay_data",
    "ipv6_public_addr_provider",
    "ipv6_public_addr_auto",
    "ipv6_public_addr_prefix",
];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticPortForward {
    proto: String,
    bind_ip: String,
    bind_port: u16,
    dst_ip: String,
    dst_port: u16,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticConfigPatch {
    hostname: Option<String>,
    ipv4: Option<String>,
    ipv6: Option<String>,
    port_forwards: Option<Vec<SemanticPortForward>>,
    #[serde(default)]
    proxy_networks_add: Vec<String>,
    #[serde(default)]
    proxy_networks_remove: Vec<String>,
    routes: Option<Vec<String>>,
    exit_nodes: Option<Vec<String>>,
    mapped_listeners: Option<Vec<String>>,
    #[serde(default)]
    connectors_add: Vec<String>,
    #[serde(default)]
    connectors_remove: Vec<String>,
    tcp_whitelist: Option<Vec<String>>,
    udp_whitelist: Option<Vec<String>>,
    disable_relay_data: Option<bool>,
    ipv6_public_addr_provider: Option<bool>,
    ipv6_public_addr_auto: Option<bool>,
    ipv6_public_addr_prefix: Option<String>,
}

/// Validate the patch object from the frontend against the allowed key set.
fn validate_patch(patch: &Value) -> Result<(), RpcError> {
    let Some(obj) = patch.as_object() else {
        return Err(RpcError::Denied("patch must be a JSON object".into()));
    };
    for key in obj.keys() {
        if !ALLOWED_PATCH_KEYS.contains(&key.as_str()) {
            return Err(RpcError::Denied(format!("patch field is not remotely editable: {key}")));
        }
    }
    Ok(())
}

fn parse_ipv4_inet(raw: &str) -> Result<PbIpv4Inet, RpcError> {
    let s = raw.trim();
    let (ip_str, len) = match s.split_once('/') {
        Some((a, l)) => {
            let len = l
                .trim()
                .parse::<u32>()
                .map_err(|_| RpcError::Validate(format!("无效的 IPv4 前缀长度：{s}")))?;
            if len > 32 {
                return Err(RpcError::Validate(format!("无效的 IPv4 前缀长度：{s}")));
            }
            (a.trim(), len)
        }
        None => (s, 24),
    };
    let addr: Ipv4Addr = ip_str
        .parse()
        .map_err(|_| RpcError::Validate(format!("无效的 IPv4 地址：{s}")))?;
    Ok(PbIpv4Inet {
        address: Some(PbIpv4Addr::from(addr)),
        network_length: len,
    })
}

fn parse_ipv6_inet(raw: &str) -> Result<PbIpv6Inet, RpcError> {
    let s = raw.trim();
    let (ip_str, len) = match s.split_once('/') {
        Some((a, l)) => {
            let len = l
                .trim()
                .parse::<u32>()
                .map_err(|_| RpcError::Validate(format!("无效的 IPv6 前缀长度：{s}")))?;
            if len > 128 {
                return Err(RpcError::Validate(format!("无效的 IPv6 前缀长度：{s}")));
            }
            (a.trim(), len)
        }
        None => (s, 64),
    };
    let addr: Ipv6Addr = ip_str
        .parse()
        .map_err(|_| RpcError::Validate(format!("无效的 IPv6 地址：{s}")))?;
    Ok(PbIpv6Inet {
        address: Some(PbIpv6Addr::from(addr)),
        network_length: len,
    })
}

fn parse_pb_socket_addr(ip_str: &str, port: u16) -> Result<PbSocketAddr, RpcError> {
    let clean = ip_str.trim().trim_start_matches('[').trim_end_matches(']');
    let ip: IpAddr = clean
        .parse()
        .map_err(|_| RpcError::Validate(format!("无效的端口转发 IP 地址：{ip_str}")))?;
    let pb_ip = match ip {
        IpAddr::V4(v4) => socket_addr::Ip::Ipv4(PbIpv4Addr::from(v4)),
        IpAddr::V6(v6) => socket_addr::Ip::Ipv6(PbIpv6Addr::from(v6)),
    };
    Ok(PbSocketAddr {
        ip: Some(pb_ip),
        port: u32::from(port),
    })
}

fn parse_proxy_entry(raw: &str) -> Result<(PbIpv4Inet, Option<PbIpv4Inet>), RpcError> {
    let s = raw.trim();
    if let Some((src, mapped)) = s.split_once("->") {
        Ok((parse_ipv4_inet(src)?, Some(parse_ipv4_inet(mapped)?)))
    } else {
        Ok((parse_ipv4_inet(s)?, None))
    }
}

fn parse_pb_url(raw: &str) -> Result<PbUrl, RpcError> {
    let parsed = url::Url::parse(raw.trim())
        .map_err(|e| RpcError::Validate(format!("无效的 URL `{raw}`：{e}")))?;
    Ok(PbUrl::from(parsed))
}

fn build_instance_config_patch(patch_value: Value) -> Result<InstanceConfigPatch, RpcError> {
    validate_patch(&patch_value)?;
    let sem: SemanticConfigPatch = serde_json::from_value(patch_value)
        .map_err(|e| RpcError::Validate(format!("invalid patch payload: {e}")))?;

    let mut out = InstanceConfigPatch::default();
    out.hostname = sem.hostname;
    if let Some(v4) = sem.ipv4 {
        if !v4.trim().is_empty() {
            out.ipv4 = Some(parse_ipv4_inet(&v4)?);
        }
    }
    if let Some(v6) = sem.ipv6 {
        if !v6.trim().is_empty() {
            out.ipv6 = Some(parse_ipv6_inet(&v6)?);
        }
    }

    // Proxy networks: diff-based REMOVE + ADD (avoids EasyTier v2.6.4 CLEAR-without-cidr skip bug).
    for raw in &sem.proxy_networks_remove {
        if raw.trim().is_empty() {
            continue;
        }
        let (cidr, mapped_cidr) = parse_proxy_entry(raw)?;
        out.proxy_networks.push(ProxyNetworkPatch {
            action: ConfigPatchAction::Remove as i32,
            cidr: Some(cidr),
            mapped_cidr,
        });
    }
    for raw in &sem.proxy_networks_add {
        if raw.trim().is_empty() {
            continue;
        }
        let (cidr, mapped_cidr) = parse_proxy_entry(raw)?;
        out.proxy_networks.push(ProxyNetworkPatch {
            action: ConfigPatchAction::Add as i32,
            cidr: Some(cidr),
            mapped_cidr,
        });
    }

    // Connectors: diff-based REMOVE + ADD (avoids EasyTier v2.6.4 CLEAR-without-url early-return bug).
    for raw in &sem.connectors_remove {
        if raw.trim().is_empty() {
            continue;
        }
        out.connectors.push(UrlPatch {
            action: ConfigPatchAction::Remove as i32,
            url: Some(parse_pb_url(raw)?),
        });
    }
    for raw in &sem.connectors_add {
        if raw.trim().is_empty() {
            continue;
        }
        out.connectors.push(UrlPatch {
            action: ConfigPatchAction::Add as i32,
            url: Some(parse_pb_url(raw)?),
        });
    }

    // Routes: CLEAR + ADD
    if let Some(routes) = sem.routes {
        out.routes.push(RoutePatch {
            action: ConfigPatchAction::Clear as i32,
            cidr: None,
        });
        for raw in routes {
            if raw.trim().is_empty() {
                continue;
            }
            out.routes.push(RoutePatch {
                action: ConfigPatchAction::Add as i32,
                cidr: Some(parse_ipv4_inet(&raw)?),
            });
        }
    }

    // Exit nodes: CLEAR + ADD (supports IPv4 and IPv6)
    if let Some(exit_nodes) = sem.exit_nodes {
        out.exit_nodes.push(ExitNodePatch {
            action: ConfigPatchAction::Clear as i32,
            node: None,
        });
        for raw in exit_nodes {
            let s = raw.trim();
            if s.is_empty() {
                continue;
            }
            let ip_str = s.split('/').next().unwrap_or(s).trim();
            let ip: IpAddr = ip_str
                .parse()
                .map_err(|_| RpcError::Validate(format!("无效的出口节点 IP：{s}")))?;
            out.exit_nodes.push(ExitNodePatch {
                action: ConfigPatchAction::Add as i32,
                node: Some(PbIpAddr::from(ip)),
            });
        }
    }

    // Mapped listeners: CLEAR + ADD
    if let Some(listeners) = sem.mapped_listeners {
        out.mapped_listeners.push(UrlPatch {
            action: ConfigPatchAction::Clear as i32,
            url: None,
        });
        for raw in listeners {
            if raw.trim().is_empty() {
                continue;
            }
            out.mapped_listeners.push(UrlPatch {
                action: ConfigPatchAction::Add as i32,
                url: Some(parse_pb_url(&raw)?),
            });
        }
    }

    // Port forwards: CLEAR + ADD
    if let Some(forwards) = sem.port_forwards {
        out.port_forwards.push(PortForwardPatch {
            action: ConfigPatchAction::Clear as i32,
            cfg: None,
        });
        for pf in forwards {
            let socket_type = match pf.proto.trim().to_ascii_lowercase().as_str() {
                "udp" => SocketType::Udp as i32,
                "tcp" | "" => SocketType::Tcp as i32,
                other => {
                    return Err(RpcError::Validate(format!(
                        "端口转发协议仅支持 tcp 或 udp：{other}"
                    )))
                }
            };
            let bind_addr = parse_pb_socket_addr(&pf.bind_ip, pf.bind_port)?;
            let dst_addr = parse_pb_socket_addr(&pf.dst_ip, pf.dst_port)?;
            out.port_forwards.push(PortForwardPatch {
                action: ConfigPatchAction::Add as i32,
                cfg: Some(PortForwardConfigPb {
                    bind_addr: Some(bind_addr),
                    dst_addr: Some(dst_addr),
                    socket_type,
                }),
            });
        }
    }

    // TCP/UDP port whitelists via AclPatch
    if sem.tcp_whitelist.is_some() || sem.udp_whitelist.is_some() {
        let mut acl_patch = AclPatch::default();
        if let Some(tcp) = sem.tcp_whitelist {
            acl_patch.tcp_whitelist.push(StringPatch {
                action: ConfigPatchAction::Clear as i32,
                value: String::new(),
            });
            for entry in tcp {
                let s = entry.trim();
                if !s.is_empty() {
                    acl_patch.tcp_whitelist.push(StringPatch {
                        action: ConfigPatchAction::Add as i32,
                        value: s.to_owned(),
                    });
                }
            }
        }
        if let Some(udp) = sem.udp_whitelist {
            acl_patch.udp_whitelist.push(StringPatch {
                action: ConfigPatchAction::Clear as i32,
                value: String::new(),
            });
            for entry in udp {
                let s = entry.trim();
                if !s.is_empty() {
                    acl_patch.udp_whitelist.push(StringPatch {
                        action: ConfigPatchAction::Add as i32,
                        value: s.to_owned(),
                    });
                }
            }
        }
        out.acl = Some(acl_patch);
    }

    out.disable_relay_data = sem.disable_relay_data;
    out.ipv6_public_addr_provider = sem.ipv6_public_addr_provider;
    out.ipv6_public_addr_auto = sem.ipv6_public_addr_auto;
    out.ipv6_public_addr_prefix = sem.ipv6_public_addr_prefix;

    Ok(out)
}

/// Apply a hot config patch to the remote instance (`ConfigRpc::patch_config`).
pub async fn patch_remote_config(host: &str, port: u16, instance_id: &str, patch: Value) -> Result<Value, String> {
    let endpoint = endpoint_for(host, port).map_err(|e| e.to_string())?;
    let patch_typed = build_instance_config_patch(patch).map_err(|e| e.to_string())?;
    let ident = instance_identifier(instance_id).map_err(|e| e.to_string())?;
    let result = call_with_endpoint(&endpoint, &format!("rpc-{host}-{port}"), "patch_config", |client| {
        let ident = ident.clone();
        let patch_typed = patch_typed.clone();
        Box::pin(async move {
            let stub = client
                .scoped_client::<ConfigRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let response = stub
                .patch_config(
                    rpc_controller(),
                    PatchConfigRequest { patch: Some(patch_typed), instance: Some(ident) },
                )
                .await
                .map_err(|e| format!("patch_config failed: {e:#}"))?;
            serde_json::to_value(response).map_err(|e| format!("failed to encode response: {e}"))
        })
    })
    .await;
    match result {
        Ok(v) => Ok(v),
        Err(e) => {
            if matches!(e, RpcError::Unavailable(_)) {
                set_connect_cooldown(&endpoint, e.to_string());
            }
            Err(e.to_string())
        }
    }
}

/// Forbidden keys that must never be modified over remote RPC (to prevent
/// disconnecting the remote peer from the virtual network).
const FORBIDDEN_UPDATE_KEYS: &[&str] = &[
    "network_name",
    "network_secret",
    "instance_id",
    "secure_mode",
    "credential_file",
];

fn apply_network_config_updates(base: &mut NetworkConfig, updates: &Value) -> Result<(), RpcError> {
    let Some(obj) = updates.as_object() else {
        return Err(RpcError::Denied("updates must be a JSON object".into()));
    };
    for &forbidden in FORBIDDEN_UPDATE_KEYS {
        if obj.contains_key(forbidden) {
            return Err(RpcError::Denied(format!(
                "field `{forbidden}` cannot be modified remotely"
            )));
        }
    }

    let orig_name = base.network_name.clone();
    let orig_secret = base.network_secret.clone();
    let orig_id = base.instance_id.clone();

    let get_bool = |k: &str| obj.get(k).and_then(Value::as_bool);
    let get_str = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_owned);
    let get_i32 = |k: &str| obj.get(k).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok());
    let get_u64 = |k: &str| obj.get(k).and_then(Value::as_u64);
    let get_str_vec = |k: &str| -> Option<Vec<String>> {
        obj.get(k).and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
    };

    if let Some(v) = get_str("hostname") { base.hostname = Some(v); }
    if let Some(v) = get_bool("dhcp") { base.dhcp = Some(v); }
    if let Some(v) = get_str("virtual_ipv4") {
        base.virtual_ipv4 = if v.trim().is_empty() { None } else { Some(v.trim().to_owned()) };
    }
    if let Some(v) = get_i32("network_length") { base.network_length = Some(v); }
    if let Some(v) = get_str_vec("peer_urls") {
        // NetworkingMethod::Manual (1) uses peer_urls directly.
        base.networking_method = Some(1);
        base.peer_urls = v;
    }
    if let Some(v) = get_str_vec("listener_urls") { base.listener_urls = v; }
    if let Some(v) = get_str_vec("proxy_cidrs") { base.proxy_cidrs = v; }
    if let Some(v) = get_str_vec("routes") {
        base.enable_manual_routes = Some(!v.is_empty());
        base.routes = v;
    }
    if let Some(v) = get_bool("enable_manual_routes") { base.enable_manual_routes = Some(v); }
    if let Some(v) = get_str_vec("exit_nodes") { base.exit_nodes = v; }
    if let Some(v) = get_str_vec("mapped_listeners") { base.mapped_listeners = v; }
    if let Some(arr) = obj.get("port_forwards").and_then(Value::as_array) {
        let mut pfs = Vec::with_capacity(arr.len());
        for item in arr {
            let pf: SemanticPortForward = serde_json::from_value(item.clone())
                .map_err(|e| RpcError::Validate(format!("invalid port_forward: {e}")))?;
            pfs.push(PortForwardConfig {
                bind_ip: pf.bind_ip,
                bind_port: u32::from(pf.bind_port),
                dst_ip: pf.dst_ip,
                dst_port: u32::from(pf.dst_port),
                proto: if pf.proto.trim().is_empty() { "tcp".to_owned() } else { pf.proto.trim().to_ascii_lowercase() },
            });
        }
        base.port_forwards = pfs;
    }

    if let Some(v) = get_bool("enable_vpn_portal") { base.enable_vpn_portal = Some(v); }
    if let Some(v) = get_i32("vpn_portal_listen_port") { base.vpn_portal_listen_port = Some(v); }
    if let Some(v) = get_str("vpn_portal_client_network_addr") {
        base.vpn_portal_client_network_addr = Some(v);
    }
    if let Some(v) = get_i32("vpn_portal_client_network_len") {
        base.vpn_portal_client_network_len = Some(v);
    }

    if let Some(v) = get_bool("enable_socks5") { base.enable_socks5 = Some(v); }
    if let Some(v) = get_i32("socks5_port") { base.socks5_port = Some(v); }
    if let Some(v) = get_i32("mtu") {
        base.mtu = if v > 0 { Some(v) } else { None };
    }
    if let Some(v) = get_str("dev_name") {
        base.dev_name = if v.trim().is_empty() { None } else { Some(v.trim().to_owned()) };
    }

    if let Some(v) = get_bool("latency_first") { base.latency_first = Some(v); }
    if let Some(v) = get_bool("use_smoltcp") { base.use_smoltcp = Some(v); }
    if let Some(v) = get_bool("disable_ipv6") { base.disable_ipv6 = Some(v); }
    if let Some(v) = get_bool("enable_kcp_proxy") { base.enable_kcp_proxy = Some(v); }
    if let Some(v) = get_bool("disable_kcp_input") { base.disable_kcp_input = Some(v); }
    if let Some(v) = get_bool("enable_quic_proxy") { base.enable_quic_proxy = Some(v); }
    if let Some(v) = get_bool("disable_quic_input") { base.disable_quic_input = Some(v); }
    if let Some(v) = get_bool("disable_p2p") { base.disable_p2p = Some(v); }
    if let Some(v) = get_bool("p2p_only") { base.p2p_only = Some(v); }
    if let Some(v) = get_bool("lazy_p2p") { base.lazy_p2p = Some(v); }
    if let Some(v) = get_bool("need_p2p") { base.need_p2p = Some(v); }
    if let Some(v) = get_bool("bind_device") { base.bind_device = Some(v); }
    if let Some(v) = get_bool("no_tun") { base.no_tun = Some(v); }
    if let Some(v) = get_bool("enable_exit_node") { base.enable_exit_node = Some(v); }
    if let Some(v) = get_bool("relay_all_peer_rpc") { base.relay_all_peer_rpc = Some(v); }
    if let Some(v) = get_bool("multi_thread") { base.multi_thread = Some(v); }
    if let Some(v) = get_bool("enable_relay_network_whitelist") {
        base.enable_relay_network_whitelist = Some(v);
    }
    if let Some(v) = get_str_vec("relay_network_whitelist") {
        base.relay_network_whitelist = v;
    }
    if let Some(v) = get_bool("proxy_forward_by_system") { base.proxy_forward_by_system = Some(v); }
    if let Some(v) = get_bool("disable_encryption") { base.disable_encryption = Some(v); }
    if let Some(v) = get_str("encryption_algorithm") {
        base.encryption_algorithm = if v.trim().is_empty() { None } else { Some(v.trim().to_owned()) };
    }
    if let Some(v) = get_i32("data_compress_algo") { base.data_compress_algo = Some(v); }
    if let Some(v) = get_bool("disable_udp_hole_punching") {
        base.disable_udp_hole_punching = Some(v);
    }
    if let Some(v) = get_bool("disable_tcp_hole_punching") {
        base.disable_tcp_hole_punching = Some(v);
    }
    if let Some(v) = get_bool("disable_sym_hole_punching") {
        base.disable_sym_hole_punching = Some(v);
    }
    if let Some(v) = get_bool("disable_upnp") { base.disable_upnp = Some(v); }
    if let Some(v) = get_bool("enable_magic_dns") { base.enable_magic_dns = Some(v); }
    if let Some(v) = get_bool("enable_private_mode") { base.enable_private_mode = Some(v); }
    if let Some(v) = get_bool("enable_udp_broadcast_relay") {
        base.enable_udp_broadcast_relay = Some(v);
    }
    if let Some(v) = get_bool("disable_relay_data") { base.disable_relay_data = Some(v); }
    if let Some(v) = get_u64("instance_recv_bps_limit") {
        base.instance_recv_bps_limit = if v > 0 { Some(v) } else { None };
    }
    if let Some(v) = get_bool("ipv6_public_addr_provider") {
        base.ipv6_public_addr_provider = Some(v);
    }
    if let Some(v) = get_bool("ipv6_public_addr_auto") { base.ipv6_public_addr_auto = Some(v); }
    if let Some(v) = get_str("ipv6_public_addr_prefix") {
        base.ipv6_public_addr_prefix = if v.trim().is_empty() { None } else { Some(v.trim().to_owned()) };
    }

    // Hard guarantee: never alter network identity over remote RPC.
    base.network_name = orig_name;
    base.network_secret = orig_secret;
    base.instance_id = orig_id;

    Ok(())
}

/// Overwrite the remote instance's `NetworkConfig` via `WebClientService::run_network_instance`.
/// Always fetches the authoritative remote config first and preserves `network_name` / `network_secret`.
/// Only succeeds on writable remote instances (`can_overwrite == true`).
pub async fn update_remote_config(
    host: &str,
    port: u16,
    instance_id: &str,
    updates: Value,
) -> Result<Value, String> {
    let endpoint = endpoint_for(host, port).map_err(|e| e.to_string())?;
    let ident = instance_identifier(instance_id).map_err(|e| e.to_string())?;
    let inst_uuid = uuid::Uuid::parse_str(instance_id)
        .map_err(|_| format!("invalid remote instance id: {instance_id}"))?;
    // Pre-validate forbidden keys before hitting the network.
    if let Some(obj) = updates.as_object() {
        for &forbidden in FORBIDDEN_UPDATE_KEYS {
            if obj.contains_key(forbidden) {
                return Err(format!("field `{forbidden}` cannot be modified remotely"));
            }
        }
    } else {
        return Err("updates must be a JSON object".into());
    }

    let result = call_with_endpoint(&endpoint, &format!("rpc-{host}-{port}"), "run_network_instance", |client| {
        let ident = ident.clone();
        let updates = updates.clone();
        Box::pin(async move {
            let cfg_stub = client
                .scoped_client::<ConfigRpcClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            let current = cfg_stub
                .get_config(rpc_controller(), GetConfigRequest { instance: Some(ident) })
                .await
                .map_err(|e| format!("get_config failed: {e:#}"))?;
            let mut merged = current
                .config
                .ok_or_else(|| "remote instance returned empty config".to_string())?;
            apply_network_config_updates(&mut merged, &updates).map_err(|e| e.to_string())?;

            let web_stub = client
                .scoped_client::<WebClientServiceClientFactory<BaseController>>("".to_string())
                .await
                .map_err(|e| format!("connect failed: {e:#}"))?;
            web_stub
                .run_network_instance(
                    rpc_controller(),
                    RunNetworkInstanceRequest {
                        inst_id: Some(PbUuid::from(inst_uuid)),
                        config: Some(merged),
                        overwrite: true,
                        source: 0,
                    },
                )
                .await
                .map_err(|e| format!("run_network_instance failed: {e:#}"))?;
            Ok(serde_json::json!({ "ok": true }))
        })
    })
    .await;

    match result {
        Ok(v) => Ok(v),
        Err(e) => {
            if matches!(e, RpcError::Unavailable(_)) {
                set_connect_cooldown(&endpoint, e.to_string());
            }
            Err(e.to_string())
        }
    }
}

pub fn is_allowed_service_method_test_hook(service: &str, method: &str) -> bool {
    is_allowed_service_method(service, method)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_private_and_virtual_ips() {
        for ip in ["10.0.0.1", "172.16.0.1", "172.31.255.255", "192.168.1.1", "127.0.0.1", "169.254.1.1", "100.64.0.1", "100.127.255.255"] {
            assert!(is_allowed_rpc_ip(ip.parse().unwrap()), "{ip} should be allowed");
        }
        assert!(is_allowed_rpc_ip("fc00::1".parse().unwrap()));
        assert!(is_allowed_rpc_ip("fe80::1".parse().unwrap()));
    }

    #[test]
    fn rejects_public_ips_and_looking_ones() {
        for ip in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "1.1.1.1"] {
            assert!(!is_allowed_rpc_ip(ip.parse().unwrap()), "{ip} should be rejected");
        }
        assert!(!is_allowed_rpc_ip("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn validate_rpc_url_accepts_ip_literal() {
        assert!(validate_rpc_url("10.144.144.10", 15888).is_ok());
        assert!(validate_rpc_url("127.0.0.1", 15888).is_ok());
    }

    #[test]
    fn validate_rpc_url_rejects_domain_and_bad_port() {
        let e = validate_rpc_url("example.com", 15888);
        assert!(matches!(e, Err(RpcError::Validate(_))));
        let e = validate_rpc_url("10.0.0.1", 0);
        assert!(matches!(e, Err(RpcError::Validate(_))));
    }

    #[test]
    fn service_whitelist_is_explicit() {
        assert!(is_allowed_service_method("api.config.ConfigRpcService", "get_config"));
        assert!(is_allowed_service_method("api.config.ConfigRpcService", "patch_config"));
        assert!(is_allowed_service_method("api.instance.PeerManageRpcService", "list_peer"));
        assert!(is_allowed_service_method("api.instance.PeerManageRpcService", "list_route"));
        assert!(!is_allowed_service_method("api.instance.PeerManageRpcService", "list_peer_route_pair"));
        assert!(!is_allowed_service_method("api.config.ConfigRpcService", "GetConfig"));
        assert!(!is_allowed_service_method("api.config.ConfigRpcService", "delete_everything"));
    }

    #[test]
    fn patch_key_whitelist_rejects_unknown_fields() {
        assert!(validate_patch(&serde_json::json!({"hostname": "a"})).is_ok());
        assert!(validate_patch(&serde_json::json!({})).is_ok());
        assert!(validate_patch(&serde_json::json!({"listeners": ["tcp://1.2.3.4:1"]})).is_err());
        assert!(validate_patch(&serde_json::json!("not-an-object")).is_err());
    }

    #[test]
    fn instance_identifier_requires_uuid() {
        assert!(instance_identifier("300497152").is_err());
        assert!(instance_identifier("").is_err());
        assert!(instance_identifier("f7c2f0e4-9c1d-4a8b-b3f0-6f5d9a1b2c3d").is_ok());
    }

    #[test]
    fn test_patch_payload_deserialization() {
        let patch_value = serde_json::json!({
            "hostname": "test2",
            "ipv4": "10.126.126.2/24",
            "ipv6": "fd00::2/64",
            "connectors_add": ["tcp://1.2.3.4:11010"],
            "connectors_remove": ["udp://5.6.7.8:11010"],
            "proxy_networks_add": ["192.168.1.0/24->10.1.1.0/24"],
            "routes": ["172.16.0.0/16"],
            "exit_nodes": ["10.126.126.1", "fd00::1"],
            "mapped_listeners": ["tcp://1.2.3.4:11010"],
            "port_forwards": [{
                "proto": "tcp",
                "bind_ip": "0.0.0.0",
                "bind_port": 8080,
                "dst_ip": "10.126.126.2",
                "dst_port": 80
            }],
            "tcp_whitelist": ["80", "443"],
            "udp_whitelist": ["53"],
            "disable_relay_data": true,
            "ipv6_public_addr_auto": true
        });
        let patch = build_instance_config_patch(patch_value).expect("should build patch");
        assert_eq!(patch.hostname, Some("test2".to_string()));
        assert_eq!(patch.connectors.len(), 2);
        assert_eq!(patch.proxy_networks.len(), 1);
        assert!(patch.proxy_networks[0].mapped_cidr.is_some());
        assert_eq!(patch.exit_nodes.len(), 3); // CLEAR + 2 ADDs
        assert_eq!(patch.port_forwards.len(), 2); // CLEAR + 1 ADD
        assert!(patch.acl.is_some());
        assert_eq!(patch.disable_relay_data, Some(true));
    }

    #[test]
    fn update_network_config_locks_identity() {
        let mut base = NetworkConfig {
            network_name: Some("my-net".to_string()),
            network_secret: Some("top-secret".to_string()),
            instance_id: Some("id-1".to_string()),
            ..Default::default()
        };
        assert!(apply_network_config_updates(&mut base, &serde_json::json!({"network_name": "evil"})).is_err());
        assert!(apply_network_config_updates(&mut base, &serde_json::json!({"network_secret": "evil"})).is_err());
        apply_network_config_updates(
            &mut base,
            &serde_json::json!({"hostname": "new-host", "latency_first": true, "mtu": 1380}),
        )
        .expect("allowed updates should succeed");
        assert_eq!(base.hostname.as_deref(), Some("new-host"));
        assert_eq!(base.latency_first, Some(true));
        assert_eq!(base.mtu, Some(1380));
        assert_eq!(base.network_name.as_deref(), Some("my-net"));
        assert_eq!(base.network_secret.as_deref(), Some("top-secret"));
    }
}
