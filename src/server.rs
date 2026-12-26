//! Control WebSocket server: TLS, `/readyfor/` upgrade, MANAGER handshake, then a
//! logging loop for everything the phone sends.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tracing::{debug, error, info, warn};

use crate::capabilities::{Capabilities, LiveProber, evaluate_capabilities};
use crate::clipboard::{self, LocalClipboard};
use crate::discovery;
use crate::identity::{self, Identity};
use crate::invite::{self, Invite};
use crate::notifications::{self, Notifier, PhoneCommand};
use crate::pairing::PairingStore;
use crate::proto::{self, Hello, SERVICE_MANAGER, WsMsg};
use crate::status::StatusHub;

const CONTROL_PATH: &str = "/readyfor/";
/// Windows sets a 40 s read deadline for the first frame after the upgrade.
const FIRST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(40);
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const PING_INTERVAL: Duration = Duration::from_secs(20);
/// Don't let a peer that stopped reading hold the session pump forever on a write.
const SESSION_SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// A session that hasn't produced a single frame (the phone answers our pings) for this long is
/// dead — the phone left Wi-Fi, or this PC slept — and is dropped so the reconnect loop can run.
/// Without it a dead TCP link looks "connected" until the kernel gives up (~15 min).
const PEER_SILENCE_LIMIT: Duration = Duration::from_secs(70);

/// Tracks failed reconnect / authentication attempts per IP for exponential backoff rate limiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedAuth {
    pub count: u32,
    pub last_attempt: Instant,
}

impl FailedAuth {
    pub fn penalty(&self) -> Duration {
        if self.count < 3 {
            Duration::ZERO
        } else {
            // Exponential: 3 fails -> 500ms, 4 fails -> 1s, 5 fails -> 2s, 6 fails -> 4s, ... max 32s
            let exponent = (self.count - 3).min(6);
            Duration::from_millis(500 * (1 << exponent))
        }
    }

    pub fn is_blocked(&self, now: Instant) -> bool {
        if now.duration_since(self.last_attempt) > Duration::from_secs(300) {
            false
        } else {
            now.duration_since(self.last_attempt) < self.penalty()
        }
    }
}

/// Whether an IP is strictly local/private (IPv4 loopback 127.0.0.0/8, RFC1918 10.0.0.0/8,
/// 172.16.0.0/12, 192.168.0.0/16, link-local 169.254.0.0/16, IPv6 loopback ::1,
/// unique-local fc00::/7, or link-local fe80::/10).
pub fn is_private_or_local(ip: &IpAddr) -> bool {
    let canonical = ip.to_canonical();
    match canonical {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            // Loopback: 127.0.0.0/8
            o[0] == 127
                // RFC1918 10.0.0.0/8
                || o[0] == 10
                // RFC1918 172.16.0.0/12 (172.16.0.0 .. 172.31.255.255)
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                // RFC1918 192.168.0.0/16
                || (o[0] == 192 && o[1] == 168)
                // Link-local: 169.254.0.0/16
                || (o[0] == 169 && o[1] == 254)
        }
        IpAddr::V6(v6) => {
            let o = v6.octets();
            // Loopback ::1
            v6.is_loopback()
                // Unique-local: fc00::/7 (0xfc or 0xfd)
                || (o[0] & 0xfe) == 0xfc
                // Link-local: fe80::/10 (1111 1110 10xx xxxx)
                || (o[0] == 0xfe && (o[1] & 0xc0) == 0x80)
        }
    }
}

pub struct QrOutput {
    pub invert: bool,
    pub svg_path: PathBuf,
}

pub struct Daemon {
    pub identity: Identity,
    pub pairing: Mutex<PairingStore>,
    pub invite: Mutex<Option<Invite>>,
    pub ws_port: u16,
    /// LAN addresses put in invites; refreshed by `reconnect::watch_system` when not pinned by `--ip`.
    ips: Mutex<Vec<IpAddr>>,
    pub token_ttl: Duration,
    pub qr: QrOutput,
    pub session_dir: PathBuf,
    /// The PC's Bluetooth MAC to advertise in the QR's `bleAddress` (None if BLE is off).
    pub ble_address: Option<String>,
    pub clipboard: Arc<LocalClipboard>,
    active_sessions: AtomicUsize,
    /// Last seen `/readyfor/mdns` endpoint per paired phone (from its mDNS advert).
    phone_mdns: Mutex<HashMap<String, SocketAddr>>,
    /// Last seen certificate fingerprint per paired phone (from its mDNS TXT advert).
    phone_fps: Mutex<HashMap<String, String>>,
    endpoints_path: PathBuf,
    /// When the phone last closed a session itself (e.g. the user tapped Disconnect).
    /// Set by an explicit Disconnect (phone `cmd 6` or desktop); cleared by any Connect. While set,
    /// the daemon doesn't reconnect on its own.
    user_disconnected: std::sync::atomic::AtomicBool,
    /// The phone sent svc 0 `cmd 6` ("I'm disconnecting") on the current session.
    phone_said_bye: std::sync::atomic::AtomicBool,
    reconnecting: std::sync::atomic::AtomicBool,
    /// Wakes the reconnect loop early (network change, resume, Bluetooth on, phone back on Wi-Fi).
    reconnect_nudge: tokio::sync::Notify,
    /// One connect attempt at a time (desktop button, CLI and the loop share BlueZ).
    pub(crate) connect_lock: tokio::sync::Mutex<()>,
    /// Whether Connect may wake a backgrounded phone over Bluetooth LE (`--no-ble-wake` turns it off).
    ble_wake: std::sync::atomic::AtomicBool,
    /// The paired phone's last LAN address (from its session or mDNS advert), for presence probes.
    phone_ip: Mutex<Option<IpAddr>>,
    pub status: std::sync::Arc<StatusHub>,
    /// Desktop-side Disconnect: ends the active session.
    kick: tokio::sync::Notify,
    /// Messages for the phone from desktop-side features (notification clicks…).
    pub to_phone: broadcast::Sender<PhoneCommand>,
    /// Every frame from the phone as (serviceId, data), for desktop clients (`watch`), e.g. the
    /// mirror viewer relaying WebRTC signalling.
    pub from_phone: broadcast::Sender<PhoneCommand>,
    pub notifier: std::sync::OnceLock<Arc<Notifier>>,
    /// Phone → PC link/file sharing (notification + portal actions).
    pub share: std::sync::OnceLock<Arc<crate::share::ShareManager<crate::share::SystemDesktop>>>,
    /// Per-service svc 25 `cap` flags set by helpers (e.g. cross control's in-use bit), merged over
    /// `proto::device_status_caps()` so the phone always gets the full tile map.
    pub cap_overrides: Mutex<serde_json::Map<String, Value>>,
    /// Per-device feature switches.
    pub features: Mutex<crate::features::FeatureStore>,
    /// Serializes feature writes while allowing session readers to keep using the current snapshot.
    feature_write_lock: Mutex<()>,
    /// Searchable history of events, transfers, and sessions.
    pub timeline: Arc<crate::timeline::TimelineStore>,
    /// Allow connections from public/non-LAN IPs (by default, non-private IPs are dropped).
    pub allow_public: std::sync::atomic::AtomicBool,
    /// Rate-limiting state for failed authentication and reconnect attempts per IP.
    pub failed_auth: Mutex<HashMap<IpAddr, FailedAuth>>,
}

impl Daemon {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        identity: Identity,
        pairing: PairingStore,
        ws_port: u16,
        ips: Vec<IpAddr>,
        token_ttl: Duration,
        qr: QrOutput,
        session_dir: PathBuf,
        ble_address: Option<String>,
    ) -> Self {
        let state_dir = session_dir.parent().unwrap_or(&session_dir);
        let features = crate::features::FeatureStore::load(state_dir).unwrap_or_else(|e| {
            warn!(
                "features: failed to load from {}: {e:#}; falling back to current directory",
                state_dir.display()
            );
            crate::features::FeatureStore::load(std::path::Path::new(".")).unwrap_or_else(|e2| {
                warn!(
                    "features: failed to load from current directory: {e2:#}; using in-memory defaults"
                );
                crate::features::FeatureStore::in_memory()
            })
        });
        let timeline = Arc::new(
            crate::timeline::TimelineStore::open(state_dir).unwrap_or_else(|e| {
                warn!(
                    "timeline: failed to open database at {}: {e:#}; falling back to current directory",
                    state_dir.display()
                );
                crate::timeline::TimelineStore::open(std::path::Path::new(".")).unwrap_or_else(|e2| {
                    warn!(
                        "timeline: failed to open database in current directory: {e2:#}; using in-memory timeline"
                    );
                    crate::timeline::TimelineStore::open_in_memory().unwrap_or_else(|e3| {
                        error!("timeline: failed to initialize in-memory database: {e3:#}; exiting");
                        std::process::exit(1);
                    })
                })
            }),
        );
        let _ = timeline.prune(30);
        // Last known /readyfor/mdns endpoint per phone, kept across restarts.
        let endpoints_path = session_dir.with_file_name("phone-endpoints.json");
        let endpoints: HashMap<String, SocketAddr> = std::fs::read(&endpoints_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let status = std::sync::Arc::new(StatusHub::new(
            !pairing.is_empty(),
            Some(qr.svg_path.display().to_string()),
        ));
        let phone_ip = endpoints.values().next().map(SocketAddr::ip);
        Self {
            identity,
            pairing: Mutex::new(pairing),
            invite: Mutex::new(None),
            ws_port,
            ips: Mutex::new(ips),
            token_ttl,
            qr,
            session_dir,
            ble_address,
            clipboard: LocalClipboard::new(),
            active_sessions: AtomicUsize::new(0),
            phone_mdns: Mutex::new(endpoints),
            phone_fps: Mutex::new(HashMap::new()),
            endpoints_path,
            user_disconnected: std::sync::atomic::AtomicBool::new(false),
            phone_said_bye: std::sync::atomic::AtomicBool::new(false),
            reconnecting: std::sync::atomic::AtomicBool::new(false),
            reconnect_nudge: tokio::sync::Notify::new(),
            connect_lock: tokio::sync::Mutex::new(()),
            ble_wake: std::sync::atomic::AtomicBool::new(true),
            phone_ip: Mutex::new(phone_ip),
            status,
            kick: tokio::sync::Notify::new(),
            to_phone: broadcast::channel(32).0,
            from_phone: broadcast::channel(256).0,
            notifier: std::sync::OnceLock::new(),
            share: std::sync::OnceLock::new(),
            cap_overrides: Mutex::default(),
            features: Mutex::new(features),
            feature_write_lock: Mutex::default(),
            timeline,
            allow_public: std::sync::atomic::AtomicBool::new(false),
            failed_auth: Mutex::default(),
        }
    }

    pub fn is_feature_enabled(&self, phone_id: Option<&str>, feature: &str) -> bool {
        self.features.lock().unwrap().is_enabled(phone_id, feature)
    }

    /// Persist a private snapshot so session readers never wait on filesystem I/O.
    pub fn set_feature(&self, device: &str, feature: &str, enabled: bool) -> Result<()> {
        let _write = self.feature_write_lock.lock().unwrap();
        let mut updated = self.features.lock().unwrap().clone();
        updated.set(device, feature, enabled)?;
        *self.features.lock().unwrap() = updated;
        // Keep writers ordered so a slow probe cannot publish older settings last.
        self.refresh_capabilities();
        Ok(())
    }

    fn for_device(&self, caps: Capabilities, device: Option<&str>) -> Capabilities {
        let features = self
            .features
            .lock()
            .unwrap()
            .get_for_optional_device(device);
        caps.with_features(&features)
    }

    pub fn evaluate_current_capabilities(&self) -> Capabilities {
        let caps = evaluate_capabilities(&LiveProber::new(self.is_connected()));
        self.for_device(caps, self.status.device_id().as_deref())
    }

    fn refresh_capabilities(&self) {
        let connected = self.is_connected();
        let caps = evaluate_capabilities(&LiveProber::new(connected));
        self.status.update(|s| {
            // A connect/disconnect may have completed during the probe.
            if connected == s.connected {
                s.capabilities = Some(self.for_device(caps, s.device_id.as_deref()));
            }
        });
    }

    pub fn set_allow_public(&self, allow: bool) {
        self.allow_public.store(allow, Ordering::SeqCst);
    }

    pub fn allow_public(&self) -> bool {
        self.allow_public.load(Ordering::SeqCst)
    }

    pub fn is_auth_rate_limited(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut map = self.failed_auth.lock().unwrap();
        map.retain(|_, v| now.duration_since(v.last_attempt) <= Duration::from_secs(300));
        map.get(&ip).is_some_and(|fa| fa.is_blocked(now))
    }

    pub fn record_auth_failure(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut map = self.failed_auth.lock().unwrap();
        let entry = map.entry(ip).or_insert(FailedAuth {
            count: 0,
            last_attempt: now,
        });
        if now.duration_since(entry.last_attempt) > Duration::from_secs(300) {
            entry.count = 1;
        } else {
            entry.count = entry.count.saturating_add(1);
        }
        entry.last_attempt = now;
    }

    pub fn clear_auth_failure(&self, ip: IpAddr) {
        self.failed_auth.lock().unwrap().remove(&ip);
    }

    /// Svc 25 `cmd 1` carrying the full tile map (base caps + helper overrides).
    pub fn device_status(&self) -> Value {
        let overrides = self.cap_overrides.lock().unwrap().clone();
        proto::device_status_msg(&self.identity.device_name, pc_battery(), &overrides)
    }

    /// Keeps a valid invite on screen while no phone is connected. Windows uses a 60 s
    /// token; the TTL here is configurable because only the PC enforces it.
    pub async fn invite_loop(self: Arc<Self>) {
        loop {
            {
                let mut slot = self.invite.lock().unwrap();
                let idle = self.active_sessions.load(Ordering::SeqCst) == 0;
                let needs_new = match slot.as_ref() {
                    None => idle,
                    Some(inv) => Instant::now() >= inv.expires,
                };
                if needs_new {
                    let inv = Invite::new(self.ws_port, self.ips(), self.token_ttl);
                    if let Err(e) = self.show_qr(&inv) {
                        warn!("rendering QR failed: {e:#}");
                    }
                    *slot = Some(inv);
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    fn show_qr(&self, inv: &Invite) -> Result<()> {
        let payload = inv.qr_payload(&self.identity, self.ble_address.as_deref());
        invite::write_svg(&payload, &self.qr.svg_path)?;
        println!("{}", invite::render_terminal(&payload, self.qr.invert)?);
        info!(
            ttl_s = self.token_ttl.as_secs(),
            svg = %self.qr.svg_path.display(),
            bytes = payload.len(),
            "scan this QR in Smart Connect on the phone"
        );
        Ok(())
    }

    /// Whether any phone currently holds a control session.
    pub fn is_connected(&self) -> bool {
        self.active_sessions.load(Ordering::SeqCst) > 0
    }

    /// Whether the daemon may reconnect on its own: not connected, and the user didn't disconnect.
    pub fn should_dial_back(&self) -> bool {
        !self.is_connected() && !self.user_disconnected.load(Ordering::SeqCst)
    }

    /// Desktop-side Disconnect: close the session; stay disconnected until the user connects again.
    pub fn disconnect(&self) -> bool {
        if !self.is_connected() {
            return false;
        }
        self.user_disconnected.store(true, Ordering::SeqCst);
        self.kick.notify_waiters();
        true
    }

    /// Offers file(s) and folder(s) on the PC to the phone over fex and sends the service 2
    /// download request. A folder keeps its name on the phone (`smt/…` inside the zip).
    pub fn send_files(&self, paths: &[std::path::PathBuf]) -> anyhow::Result<(String, usize)> {
        if !self.is_connected() {
            anyhow::bail!("phone not connected");
        }
        let Some((port, fingerprint)) = self.clipboard.fex_endpoint() else {
            anyhow::bail!("fex transfer endpoint not available");
        };
        let mut out_files = Vec::new();
        let mut total_bytes = 0u64;
        for p in paths {
            if !p.exists() {
                anyhow::bail!("file not found: {}", p.display());
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.is_empty() {
                anyhow::bail!("cannot send {}: it has no name", p.display());
            }
            collect_send_entries(p, name, &mut out_files, &mut total_bytes)?;
        }
        if out_files.is_empty() {
            anyhow::bail!("no files to send");
        }
        let count = out_files.iter().filter(|f| !f.dir).count();
        let offer = self.clipboard.fex().offer(
            &out_files,
            &self.identity.device_id,
            &self.identity.device_name,
        );
        let phone_id = self
            .status
            .device_id()
            .unwrap_or_else(|| "phone".to_string());

        let files: Vec<_> = out_files
            .iter()
            .filter(|f| !f.dir)
            .map(|f| (f, format!("Sent file ({} bytes)", f.data.len())))
            .collect();
        let rows: Vec<crate::timeline::TimelineAppend<'_>> = files
            .iter()
            .map(|(f, detail)| crate::timeline::TimelineAppend {
                device: &phone_id,
                kind: "file",
                title: &f.name,
                detail,
                path: None,
                direction: "outgoing",
            })
            .collect();
        let _ = self.timeline.append_many(&rows);

        let mut frame = json!({
            "ver": "1.0",
            "cmd": 1,
            "serviceId": 2,
            "requestId": offer.task_id,
            "port": port,
            "fingerprint": fingerprint,
            "token": offer.token,
            "fexId": 0,
            "autoDownload": true,
            "fileName": offer.request.file_name,
            "filePath": offer.request.file_name,
            "name": offer.request.file_name,
            "text": offer.request.file_name,
            "fileCount": count,
            "totalSize": offer.request.total_size,
            "mimeType": offer.request.mime_type,
        });
        if let Some(ip) = self.status.pc_address()
            && let Some(obj) = frame.as_object_mut()
        {
            obj.insert("ip".to_string(), json!(ip));
        }

        let _ = self.to_phone.send((2, frame));
        Ok((offer.task_id.clone(), count))
    }

    /// Keeps the link up: after an unexpected drop (or at startup) retry Connect — Wi-Fi, then
    /// Bluetooth so it works with the phone app in the background — with backoff, until connected
    /// or the user disconnects. Only one loop runs at a time; see `reconnect::run`.
    pub fn spawn_auto_reconnect(self: &Arc<Self>, reason: &'static str) {
        if self.reconnecting.swap(true, Ordering::SeqCst) {
            return;
        }
        let daemon = self.clone();
        tokio::spawn(async move {
            crate::reconnect::run(daemon.clone(), reason).await;
            daemon.reconnecting.store(false, Ordering::SeqCst);
        });
    }

    /// Something changed that makes a reconnect worth trying now (network up, resume, Bluetooth on):
    /// cut the running loop's backoff short, or start the loop.
    pub fn nudge_reconnect(self: &Arc<Self>, why: &'static str) {
        if !self.should_dial_back() || self.pairing.lock().unwrap().is_empty() {
            return;
        }
        info!("reconnect: {why}; trying now");
        if self.reconnecting.load(Ordering::SeqCst) {
            self.reconnect_nudge.notify_one();
        } else {
            self.spawn_auto_reconnect(why);
        }
    }

    /// Resolves when `nudge_reconnect` asks the running loop to try now.
    pub(crate) async fn reconnect_nudged(&self) {
        self.reconnect_nudge.notified().await
    }

    /// LAN addresses for invites.
    pub fn ips(&self) -> Vec<IpAddr> {
        self.ips.lock().unwrap().clone()
    }

    /// Replaces the invite addresses (the PC moved networks); returns whether they changed. A
    /// pending QR invite with the old addresses is dropped so the next one carries the new ones.
    pub fn set_ips(&self, ips: Vec<IpAddr>) -> bool {
        let mut cur = self.ips.lock().unwrap();
        if *cur == ips {
            return false;
        }
        info!(old = ?*cur, new = ?ips, "LAN addresses changed");
        *cur = ips;
        drop(cur);
        if !self.is_connected() {
            *self.invite.lock().unwrap() = None;
        }
        true
    }

    pub fn set_ble_wake(&self, on: bool) {
        self.ble_wake.store(on, Ordering::SeqCst);
    }

    pub fn ble_wake(&self) -> bool {
        self.ble_wake.load(Ordering::SeqCst)
    }

    /// The paired phone's last known LAN address.
    pub fn phone_ip(&self) -> Option<IpAddr> {
        *self.phone_ip.lock().unwrap()
    }

    /// Records where the phone was last seen. A remembered `/readyfor/mdns` endpoint on another
    /// address (DHCP gave the phone a new lease) moves with it, keeping its port.
    pub fn remember_phone_ip(&self, phone: &str, ip: IpAddr) {
        *self.phone_ip.lock().unwrap() = Some(ip);
        let moved = self
            .phone_mdns
            .lock()
            .unwrap()
            .get(phone)
            .filter(|a| a.ip() != ip)
            .map(|a| SocketAddr::new(ip, a.port()));
        if let Some(addr) = moved {
            self.remember_phone_mdns(phone, addr, None);
        }
    }

    /// Fresh invite + QR for pairing (another) phone; returns the SVG path.
    pub fn new_pairing_qr(&self) -> Result<String> {
        let inv = Invite::new(self.ws_port, self.ips(), self.token_ttl);
        self.show_qr(&inv)?;
        *self.invite.lock().unwrap() = Some(inv);
        let path = self.qr.svg_path.display().to_string();
        self.status.update(|s| s.pairing_qr = Some(path.clone()));
        Ok(path)
    }

    /// An explicit Connect (desktop button or the phone dialing in) ends a user Disconnect.
    pub fn clear_phone_close(&self) {
        self.user_disconnected.store(false, Ordering::SeqCst);
    }

    pub fn known_phone_endpoints(&self) -> Vec<(String, SocketAddr, Option<String>)> {
        let fps = self.phone_fps.lock().unwrap();
        self.phone_mdns
            .lock()
            .unwrap()
            .iter()
            .map(|(p, a)| (p.clone(), *a, fps.get(p).cloned()))
            .collect()
    }

    pub fn phone_fingerprint(&self, phone: &str) -> Option<String> {
        self.phone_fps.lock().unwrap().get(phone).cloned()
    }

    pub fn remember_phone_mdns(&self, phone: &str, addr: SocketAddr, fp: Option<&str>) {
        *self.phone_ip.lock().unwrap() = Some(addr.ip());
        if let Some(fp) = fp {
            self.phone_fps
                .lock()
                .unwrap()
                .insert(phone.to_owned(), fp.to_owned());
        }
        let mut map = self.phone_mdns.lock().unwrap();
        if map.insert(phone.to_owned(), addr) != Some(addr)
            && let Ok(json) = serde_json::to_vec_pretty(&*map)
        {
            let _ = crate::identity::write_private(&self.endpoints_path, &json);
        }
    }

    /// A token valid for at least a minute, for discovery invites (the phone sends it back in its hello).
    pub fn current_token(&self) -> String {
        let mut slot = self.invite.lock().unwrap();
        let fresh = matches!(slot.as_ref(), Some(inv) if inv.expires > Instant::now() + Duration::from_secs(60));
        if !fresh {
            *slot = Some(Invite::new(
                self.ws_port,
                self.ips(),
                self.token_ttl.max(Duration::from_secs(120)),
            ));
        }
        slot.as_ref().unwrap().token.clone()
    }

    /// Validates the invite token without consuming it — the token stays usable for its whole TTL,
    /// so the phone's pairing-then-session reconnects within the window all pass.
    fn token_valid(&self, token: &str) -> bool {
        matches!(self.invite.lock().unwrap().as_ref(), Some(inv) if inv.is_valid(token))
    }
}

#[allow(deprecated)] // ring provider: no PQ kx, but the phone's control peer is legacy-only
pub fn tls_acceptor(id: &Identity) -> Result<TlsAcceptor> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
        .with_no_client_auth()
        .with_single_cert(vec![id.cert_der.clone()], id.key_der.clone_key())?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

pub async fn serve(
    daemon: Arc<Daemon>,
    listener: TcpListener,
    acceptor: TlsAcceptor,
) -> Result<()> {
    loop {
        let (tcp, peer) = listener.accept().await?;
        if !daemon.allow_public() && !is_private_or_local(&peer.ip()) {
            warn!(%peer, "rejecting control connection from non-LAN address (use --allow-public or SMARTCONNECT_ALLOW_PUBLIC=1 to override)");
            continue;
        }
        let daemon = daemon.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(daemon, acceptor, tcp, peer).await {
                warn!(%peer, "connection closed: {e:#}");
            }
        });
    }
}

#[allow(clippy::result_large_err)]
async fn handle(
    daemon: Arc<Daemon>,
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    peer: SocketAddr,
) -> Result<()> {
    if daemon.is_auth_rate_limited(peer.ip()) {
        warn!(%peer, "reconnect rate-limited due to prior failed auth attempts; dropping connection");
        return Ok(());
    }
    info!(%peer, "TCP connection");
    // The PC address the phone reached us on: helpers offer WebRTC candidates on it only.
    let local_ip = tcp.local_addr().ok().map(|a| a.ip().to_string());
    // Peek the first bytes (non-destructive, MSG_PEEK) so we can see what protocol the
    // client actually speaks: a TLS record starts 0x16 0x03; "GET " (0x47) is a plaintext
    // WebSocket/HTTP handshake. The phone is sending us non-TLS first bytes.
    {
        let mut buf = [0u8; 32];
        match timeout(Duration::from_secs(3), tcp.peek(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => info!(
                %peer, n,
                hex = %hex::encode(&buf[..n]),
                ascii = %String::from_utf8_lossy(&buf[..n]).escape_default().to_string(),
                "first bytes from client"
            ),
            Ok(Ok(_)) => info!(%peer, "client sent EOF before any data"),
            Ok(Err(e)) => warn!(%peer, "peek error: {e}"),
            Err(_) => info!(%peer, "client sent no data within 3s"),
        }
    }
    let tls = timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
        .await
        .context("TLS handshake timed out")??;
    {
        let (_, conn) = tls.get_ref();
        info!(
            %peer,
            version = ?conn.protocol_version(),
            suite = ?conn.negotiated_cipher_suite().map(|s| s.suite()),
            sni = ?conn.server_name(),
            "TLS established"
        );
    }

    // Our fex offers (clipboard images to the phone) share this port: route their two paths there,
    // and replay the request head into the control WebSocket for everything else.
    let mut tls = tls;
    let head = timeout(FIRST_MESSAGE_TIMEOUT, crate::fex_host::read_head(&mut tls))
        .await
        .context("no HTTP request")??;
    if let Some(target) = crate::fex_host::target(&head)
        .filter(|t| crate::fex_host::is_fex(t))
        .map(str::to_owned)
    {
        info!(%peer, "fex request");
        return crate::fex_host::serve(
            daemon.clipboard.fex(),
            crate::fex_host::Prefixed::new(head, tls),
            &target,
            peer,
            daemon.phone_ip(),
        )
        .await;
    }
    let tls = crate::fex_host::Prefixed::new(head, tls);

    let mut uri = String::new();
    let ws = tokio_tungstenite::accept_hdr_async(tls, |req: &Request, resp: Response| {
        uri = req.uri().to_string();
        // Go's ServeMux pattern "/readyfor/" matches the whole subtree.
        if req.uri().path().starts_with(CONTROL_PATH) {
            Ok(resp)
        } else {
            let mut err = ErrorResponse::new(Some("not found".into()));
            *err.status_mut() = StatusCode::NOT_FOUND;
            Err(err)
        }
    })
    .await
    .context("WebSocket upgrade")?;
    info!(%peer, %uri, "WebSocket upgraded");
    if uri.split('?').next() == Some(discovery::MDNS_PATH) {
        return discovery::serve(daemon, ws, peer).await;
    }

    let mut log = SessionLog::create(&daemon.session_dir, peer)?;
    let (mut tx, mut rx) = ws.split();

    let first = timeout(FIRST_MESSAGE_TIMEOUT, rx.next())
        .await
        .context("no first message within 40 s")?;
    let text = match first {
        Some(Ok(Message::Text(t))) => t.to_string(),
        other => bail!("expected a text frame first, got {other:?}"),
    };
    log.record("in", &text);
    let hello_msg: WsMsg = serde_json::from_str(&text).context("first frame is not a WsMsg")?;
    if hello_msg.service_id != SERVICE_MANAGER {
        bail!(
            "first frame is for serviceId {}, expected 0",
            hello_msg.service_id
        );
    }
    let data = hello_msg.data.unwrap_or(Value::Null);
    let hello = Hello::parse(&data);
    info!(
        %peer,
        phone = %hello_msg.device_id,
        name = ?hello.device_name,
        cmd = ?hello.cmd,
        paired = ?hello.paired,
        "handshake received"
    );

    // Stable identity: the phone's realDeviceId (the envelope deviceId is a per-connection nonce).
    let stable_id = hello
        .real_device_id
        .unwrap_or(hello_msg.device_id.as_str())
        .to_owned();
    let already_paired = daemon.pairing.lock().unwrap().get(&stable_id).is_some();
    let token_ok = daemon.token_valid(hello.token.unwrap_or_default());
    // Accept a fresh pair (valid invite token) OR a reconnect from a device we've already paired.
    if !token_ok && !already_paired {
        daemon.record_auth_failure(peer.ip());
        warn!(%peer, phone = %stable_id, "no valid invite token and not a known device; dropping");
        return Ok(());
    }

    daemon.clear_auth_failure(peer.ip());

    let record =
        daemon
            .pairing
            .lock()
            .unwrap()
            .pair(&stable_id, hello.device_name, hello.real_device_id)?;
    info!(%peer, phone = %stable_id, reconnect = already_paired, token_ok, "accepted");
    let id = &daemon.identity;
    let sku = identity::product_name();
    // Shaped like the genuine Windows reply (logged by the phone in a real pair). The `device` must
    // carry the full version info: on connect the phone re-runs getVersionMatchType against it, and
    // a missing (null) verName makes it crash with an NPE. `serviceVersions`/`caps` decide which
    // services the phone brings up for this PC.
    let reply = json!({
        "ver": 3,
        "cmd": 0,
        "token": "OK",
        "paired": 1,
        "connType": 1,
        "device": {
            "deviceId": id.device_id,
            "realDeviceId": id.real_device_id,
            "deviceName": id.device_name,
            "os": 6,
            "type": 4,
            "scType": 2,
            "verCode": invite::VER_CODE,
            "verName": invite::VER_NAME,
            "appVer": invite::VER_NAME,
            "minVerCode": { "1": 7000000, "2": 700000000, "3": 7000000, "4": 7000000 },
            "sn": id.serial_number(),
            "Sku": sku,
            "sku": sku,
            "cap": 0,
            "caps": proto::service_caps(),
            "serviceVersions": proto::service_versions(),
            "key": record.key,
            "isPaired": true,
        },
        "serviceVersions": proto::service_versions(),
    });
    let out = serde_json::to_string(&WsMsg::outgoing(&id.device_id, SERVICE_MANAGER, reply))?;
    tx.send(Message::text(out.clone())).await?;
    log.record("out", &out);
    info!(%peer, phone = %hello_msg.device_id, "phone verified; session log: {}", log.describe());
    // The phone only draws a feature tile when the service is also in this svc 25 `cap` map.
    let status = daemon.device_status();
    let out = serde_json::to_string(&WsMsg::outgoing(
        &id.device_id,
        proto::SERVICE_DEVICE_STATUS,
        status,
    ))?;
    tx.send(Message::text(out.clone())).await?;
    log.record("out", &out);

    let caps = Capabilities::probe(true).await?;
    daemon.active_sessions.fetch_add(1, Ordering::SeqCst);
    let name = hello.device_name.map(str::to_owned);
    daemon.status.update(|s| {
        s.connected = true;
        s.paired = true;
        s.device_id = Some(stable_id.clone());
        s.name = name.clone().or(s.name.take());
        s.pc_address = local_ip.or(s.pc_address.take());
        s.phone_address = Some(peer.ip().to_canonical().to_string());
        s.capabilities = Some(daemon.for_device(caps, Some(&stable_id)));
    });
    let phone_label = name.as_deref().unwrap_or("Phone");
    let _ = daemon.timeline.append(
        &stable_id,
        "session",
        "Phone Connected",
        &format!("{phone_label} connected ({peer})"),
        None,
        "incoming",
    );
    daemon.remember_phone_ip(&stable_id, peer.ip().to_canonical());
    // A verified session (phone- or desktop-initiated) means the user wants to be connected.
    daemon.clear_phone_close();
    daemon.phone_said_bye.store(false, Ordering::SeqCst);
    let result = session_loop(&mut tx, &mut rx, &mut log, peer, &daemon, &stable_id).await;
    if daemon.active_sessions.fetch_sub(1, Ordering::SeqCst) == 1 {
        // Always clear the disconnected session even if a system probe failed.
        let caps = Capabilities::probe(false).await.ok();
        if daemon.is_connected() {
            return result;
        }
        daemon.status.update(|s| {
            s.connected = false;
            s.device_id = None;
            s.capabilities = caps.map(|caps| daemon.for_device(caps, Some(&stable_id)));
        });
        daemon.status.clear_calls();
        if let Some(notifier) = daemon.notifier.get() {
            let notifier = notifier.clone();
            notifier.clear_call_ui().await;
        }
        let _ = daemon.timeline.append(
            &stable_id,
            "session",
            "Phone Disconnected",
            "Session closed",
            None,
            "incoming",
        );
        if daemon.phone_said_bye.load(Ordering::SeqCst) {
            // svc 0 cmd 6: the user tapped Disconnect on the phone.
            daemon.user_disconnected.store(true, Ordering::SeqCst);
            info!(%peer, "phone disconnected on the user's request; not reconnecting");
        } else if daemon.should_dial_back() {
            daemon.spawn_auto_reconnect("session dropped");
        }
    }
    result
}

fn clipboard_preview(text: &str) -> &str {
    &text[..text.floor_char_boundary(80.min(text.len()))]
}

async fn session_loop<S, R>(
    tx: &mut S,
    rx: &mut R,
    log: &mut SessionLog,
    peer: SocketAddr,
    daemon: &Daemon,
    phone_id: &str,
) -> Result<()>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    R: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let device_id = daemon.identity.device_id.as_str();
    let clipboard = &*daemon.clipboard;
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.tick().await;
    let mut clip = clipboard::Session::default();
    let mut local_clips = clipboard.subscribe();
    let mut to_phone = daemon.to_phone.subscribe();
    // If the phone doesn't start the key exchange itself (it still believes it's paired, e.g. after
    // the user removed our tile), send EXCHANGE_KEY unprompted: the phone's handler is
    // insert-or-update, so this re-creates the tile and is harmless when it already exists.
    let key_exchange_deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(key_exchange_deadline);
    let mut key_exchanged = false;
    let mut last_heard = Instant::now();
    let mut pong_seen = false;
    loop {
        tokio::select! {
            msg = rx.next() => match heard(&mut last_heard, msg) {
                Some(Ok(Message::Text(t))) => {
                    let parsed = serde_json::from_str::<WsMsg>(&t);
                    log.record("in", &t);
                    if let Ok(msg) = parsed {
                        info!(%peer, "{}", summarize(&msg, t.len()));
                        if msg.service_id == SERVICE_MANAGER && msg.data.as_ref().and_then(|d| d.get("cmd")).and_then(Value::as_i64) == Some(6) {
                            daemon.phone_said_bye.store(true, Ordering::SeqCst);
                        }
                        if let Some(d) = msg.data.as_ref() {
                            if daemon.from_phone.receiver_count() > 0 {
                                let _ = daemon.from_phone.send((msg.service_id, d.clone()));
                            }
                            daemon.status.apply(msg.service_id, d);
                            if msg.service_id == crate::app_icons::SERVICE_APP_LIST {
                                crate::app_icons::on_app_list(peer.ip().to_canonical(), d);
                            }
                            if msg.service_id == clipboard::SERVICE_FILE_EX
                                && daemon.is_feature_enabled(Some(phone_id), "clipboard")
                            {
                                clipboard::on_file_ex(peer.ip().to_canonical(), d, daemon.clipboard.clone());
                            }
                            if let Some(share) = daemon.share.get() {
                                share.on_frame(msg.service_id, d, peer.ip().to_canonical()).await;
                            }
                            if matches!(msg.service_id, notifications::SERVICE_NOTIFY | notifications::SERVICE_NOTIFY_WIDGET) {
                                if daemon.is_feature_enabled(Some(phone_id), "notifications")
                                    && let Some(n) = daemon.notifier.get()
                                {
                                    n.handle(msg.service_id, d).await;
                                    let title = d.get("title").and_then(Value::as_str).unwrap_or("Notification");
                                    let body = d.get("text").or_else(|| d.get("body")).and_then(Value::as_str).unwrap_or_default();
                                    // CallStyle titles are caller names: keep them in memory only,
                                    // never write them to the on-disk timeline.
                                    let is_call = d.get("type").and_then(Value::as_i64)
                                        == Some(crate::calls::TYPE_CALL);
                                    if !is_call && (!body.is_empty() || title != "Notification") {
                                        let _ = daemon.timeline.append(phone_id, "notification", title, body, None, "incoming");
                                    }
                                }
                                continue;
                            }
                        }
                        let resp = match (msg.service_id, msg.data.as_ref()) {
                            (SERVICE_MANAGER, Some(d)) if d.get("cmd").and_then(Value::as_i64) == Some(1) => {
                                key_exchanged = true;
                                exchange_key(daemon, phone_id, d, true).map(|d| WsMsg::outgoing(device_id, SERVICE_MANAGER, d))
                            }
                            (clipboard::SERVICE_CLIPBOARD, Some(d)) => {
                                if daemon.is_feature_enabled(Some(phone_id), "clipboard") {
                                    if let Some(text) = d.get("text").and_then(Value::as_str) {
                                        let preview = clipboard_preview(text);
                                        let _ = daemon.timeline.append(phone_id, "clipboard", "Clipboard Received", preview, None, "incoming");
                                    }
                                    clip.handle(d, clipboard)
                                        .map(|(svc, d)| WsMsg::outgoing(device_id, svc, d))
                                } else {
                                    None
                                }
                            }
                            _ => respond(&msg, device_id),
                        };
                        if let Some(resp) = resp {
                            send(tx, log, peer, &resp).await?;
                        }
                    } else {
                        info!(%peer, "unparsed frame ({} bytes)", t.len());
                    }
                }
                Some(Ok(Message::Binary(b))) => {
                    log.record("in-binary-len", &b.len().to_string());
                    info!(%peer, len = b.len(), "binary frame");
                }
                Some(Ok(Message::Close(frame))) => {
                    info!(%peer, ?frame, "phone closed the WebSocket");
                    return Ok(());
                }
                Some(Ok(Message::Pong(_))) if !pong_seen => {
                    pong_seen = true;
                    info!(%peer, "phone answers WebSocket pings; dead-link detection active");
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
                None => return Ok(()),
            },
            local = local_clips.recv() => match local {
                Ok(c) => {
                    if daemon.is_feature_enabled(Some(phone_id), "clipboard")
                        && let Some(d) = clip.outgoing(&c)
                    {
                        if let Some(text) = d.get("text").and_then(Value::as_str) {
                            let preview = clipboard_preview(text);
                            let _ = daemon.timeline.append(phone_id, "clipboard", "Clipboard Sent", preview, None, "outgoing");
                        }
                        send(tx, log, peer, &WsMsg::outgoing(device_id, clipboard::SERVICE_CLIPBOARD, d)).await?;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => warn!(%peer, n, "clipboard: skipped local copies"),
                Err(broadcast::error::RecvError::Closed) => unreachable!("the daemon's LocalClipboard outlives sessions"),
            },
            _ = &mut key_exchange_deadline, if !key_exchanged => {
                key_exchanged = true;
                info!(%peer, "phone didn't start the key exchange; sending ours unprompted");
                if let Some(d) = exchange_key(daemon, phone_id, &Value::Null, false) {
                    send(tx, log, peer, &WsMsg::outgoing(device_id, SERVICE_MANAGER, d)).await?;
                }
            }
            cmd = to_phone.recv() => {
                if let Ok((service_id, data)) = cmd {
                    send(tx, log, peer, &WsMsg::outgoing(device_id, service_id, data)).await?;
                }
            }
            _ = daemon.kick.notified() => {
                info!(%peer, "desktop asked to disconnect");
                let _ = send_frame(tx, Message::Close(None)).await;
                return Ok(());
            }
            _ = ping.tick() => {
                let silent = last_heard.elapsed();
                if silent > PEER_SILENCE_LIMIT {
                    bail!("nothing from the phone for {} s (left Wi-Fi, or this PC slept); dropping the dead link", silent.as_secs());
                }
                send_frame(tx, Message::Ping(Vec::new().into())).await?
            }
        }
    }
}

/// Notes when the phone last sent anything (pongs included), for dead-link detection.
fn heard<T>(at: &mut Instant, msg: T) -> T {
    *at = Instant::now();
    msg
}

async fn send<S>(tx: &mut S, log: &mut SessionLog, peer: SocketAddr, msg: &WsMsg) -> Result<()>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let out = serde_json::to_string(msg)?;
    send_frame(tx, Message::text(out.clone())).await?;
    log.record("out", &out);
    let data = msg.data.as_ref();
    let cmd = data
        .and_then(|d| d.get("cmd").or_else(|| d.get("msgId")))
        .map(ToString::to_string)
        .unwrap_or_default();
    info!(%peer, "-> svc {} cmd {}", msg.service_id, cmd);
    Ok(())
}

async fn send_frame<S>(tx: &mut S, frame: Message) -> Result<()>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    timeout(SESSION_SEND_TIMEOUT, tx.send(frame))
        .await
        .context("sending a WebSocket frame timed out")??;
    Ok(())
}

/// The PC's half of the key exchange. Right after the verify reply the phone sends svc 0
/// `cmd:1` with its own key; it commits the pair — `paired_device` row, PC shown in its device
/// list, EXCHANGE_KEY → handleDevicePaired in logcat — only when it receives the PC's `cmd:1`
/// with a key. Without it PairServiceHelper gives up ~7 s later (`handleFailure code:1`).
/// Spec: `evidence-2026-10-20/pairing-commit-spec.md`.
fn exchange_key(daemon: &Daemon, phone_id: &str, data: &Value, first_pair: bool) -> Option<Value> {
    let mut pairing = daemon.pairing.lock().unwrap();
    let key = pairing.get(phone_id)?.key.clone();
    if let Some(phone_key) = data.pointer("/device/key").and_then(Value::as_str)
        && let Err(e) = pairing.save_phone_key(phone_id, phone_key)
    {
        warn!("saving the phone's key: {e:#}");
    }
    drop(pairing);
    info!(phone = %phone_id, "key exchange: sending our key");
    if first_pair {
        schedule_post_pair_dial(daemon, phone_id);
    }
    let id = &daemon.identity;
    // `device.deviceId` is the id the phone files the pair under (`paired_device.deviceId`); the
    // genuine PC sends its realDeviceId here (handleDevicePaired logs it), unlike the verify reply.
    Some(json!({
        "ver": 3,
        "cmd": 1,
        "paired": 1,
        "device": {
            "deviceId": id.real_device_id,
            "realDeviceId": id.real_device_id,
            "deviceName": id.device_name,
            "key": key,
            "sn": id.serial_number(),
            "cap": 0,
            "os": 6,
            "type": 4,
            "i3": 1,
            "verCode": invite::VER_CODE,
            "verName": invite::VER_NAME,
        },
    }))
}

/// The genuine PC makes the phone reconnect ~5 s after a first pair: the phone shows a brand-new
/// tile offline until its next connection. Dial the phone's `/readyfor/mdns` if we know it.
fn schedule_post_pair_dial(daemon: &Daemon, phone_id: &str) {
    let Some(addr) = daemon.phone_mdns.lock().unwrap().get(phone_id).copied() else {
        info!(phone = %phone_id, "no /readyfor/mdns endpoint known for the phone; tile refresh waits for the next connection");
        return;
    };
    let (id, key, token) = {
        let key = daemon
            .pairing
            .lock()
            .unwrap()
            .get(phone_id)
            .map(|p| p.key.clone());
        (
            daemon.identity.device_id.clone(),
            key,
            daemon.current_token(),
        )
    };
    let Some(key) = key else { return };
    let invite =
        discovery::invite_json(&daemon.identity, &token, &daemon.ips(), daemon.ws_port).to_string();
    let phone = phone_id.to_owned();
    let fp = daemon.phone_fingerprint(phone_id);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if let Err(e) = discovery::push_invite(addr, &id, &key, &invite, fp.as_deref()).await {
            warn!(%addr, %phone, "post-pair dial-back failed: {e:#}");
        }
    });
}

/// Minimal service responses to keep the session alive after the handshake. The phone sends a few
/// request-type messages right after pairing and closes if the PC stays silent. We don't run the
/// services yet, so we just acknowledge: reply on the same service id, echoing the request's msgId
/// and marking `reply:1`. This is empirical — enough to hold the connection, not a real service.
fn respond(msg: &WsMsg, device_id: &str) -> Option<WsMsg> {
    let data = msg.data.as_ref()?;
    let cmd = data.get("cmd").and_then(Value::as_i64);
    let reply = |mut d: Value| -> Option<WsMsg> {
        if let Value::Object(ref mut m) = d {
            m.insert("reply".into(), json!(1));
        }
        Some(WsMsg {
            device_id: device_id.to_owned(),
            src_service_id: msg.service_id,
            service_id: msg.service_id,
            msg_id: msg.msg_id, // echo for request/response correlation
            data: Some(d),
            ver: None,
            sender_id: None,
        })
    };
    match (msg.service_id, cmd) {
        (1, Some(31)) => reply(data.clone()),  // RDP/mirror state query
        (16, Some(14)) => reply(data.clone()), // input-mode query
        _ => None,
    }
}

/// One console line per inbound frame: service id plus whichever command field the
/// payload uses (`cmd` for most services, `msgId` inside clipboard data).
fn summarize(msg: &WsMsg, size: usize) -> String {
    let data = msg.data.as_ref();
    let field = |k: &str| {
        data.and_then(|d| d.get(k))
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".into())
    };
    format!(
        "<- svc {} (src {}) cmd {} data.msgId {} ({} bytes)",
        msg.service_id,
        msg.src_service_id,
        field("cmd"),
        field("msgId"),
        size
    )
}

static SESSION_LOGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turns on per-session frame logs (`--session-log`). Off by default: they are a protocol
/// debugging aid, not something every user should accumulate.
pub fn enable_session_logs() {
    SESSION_LOGS.store(true, Ordering::Relaxed);
}

/// JSONL record of every frame in one session (redacted, see `redact`), for working out command
/// numbers. Only written with `--session-log`; lives in the private (0700) state dir.
struct SessionLog {
    path: Option<PathBuf>,
    file: Option<File>,
}

impl SessionLog {
    fn create(dir: &Path, peer: SocketAddr) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        if !SESSION_LOGS.load(Ordering::Relaxed) {
            return Ok(Self {
                path: None,
                file: None,
            });
        }
        crate::identity::create_private_dir(dir)?;
        let path = dir.join(format!("{}-{}.jsonl", unix_ms(), peer.ip()));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self {
            path: Some(path),
            file: Some(file),
        })
    }

    fn describe(&self) -> String {
        self.path.as_ref().map_or_else(
            || "off (enable with --session-log)".to_owned(),
            |p| p.display().to_string(),
        )
    }

    fn record(&mut self, dir: &str, text: &str) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut body =
            serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.to_owned()));
        redact(&mut body);
        let line = json!({ "ts_ms": unix_ms(), "dir": dir, "frame": body });
        if let Err(e) = writeln!(file, "{line}") {
            warn!("writing session log: {e}");
        }
    }
}

/// Field names whose string values never reach the session log (pairing keys in the verify
/// reply and EXCHANGE_KEY, QR tokens, the hotspot passphrase, …).
const SECRET_FIELDS: [&str; 7] = ["key", "token", "pwd", "password", "passwd", "secret", "psk"];

/// Keeps secrets and personal content out of the on-disk session log: secret fields anywhere,
/// notification and SMS contents, clipboard text, and the wallpaper.
fn redact(frame: &mut Value) {
    let svc = frame.get("serviceId").and_then(Value::as_i64);
    let src = frame.get("srcServiceId").and_then(Value::as_i64);
    let Some(data) = frame.get_mut("data").and_then(Value::as_object_mut) else {
        return;
    };
    let sms = |s: Option<i64>| matches!(s, Some(100 | 204 | 205 | 206));
    match svc {
        Some(notifications::SERVICE_NOTIFY | notifications::SERVICE_NOTIFY_WIDGET) => {
            data.remove("data");
            data.remove("actions");
            data.insert("redacted".into(), json!(true));
        }
        _ if sms(svc) || sms(src) => {
            data.retain(|k, _| k == "cmd" || k == "ver" || k == "pId");
            data.insert("redacted".into(), json!(true));
        }
        Some(crate::clipboard::SERVICE_CLIPBOARD) => {
            redact_where(data, &|k| k == "text" || k == "name" || k == "path");
        }
        Some(25) => {
            if let Some(w) = data.get_mut("wallpaper") {
                *w = json!(format!("<{} bytes>", w.as_str().map_or(0, str::len)));
            }
        }
        _ => {}
    }
    redact_where(data, &|k| {
        SECRET_FIELDS.contains(&k.to_ascii_lowercase().as_str())
    });
}

/// Replaces every string value (at any depth) whose field name matches with a length marker.
fn redact_where(map: &mut serde_json::Map<String, Value>, matches: &dyn Fn(&str) -> bool) {
    for (k, v) in map.iter_mut() {
        match v {
            Value::String(s) if matches(k) => {
                *v = json!(format!("<redacted {} chars>", s.chars().count()))
            }
            Value::Object(inner) => redact_where(inner, matches),
            Value::Array(items) => {
                for item in items.iter_mut() {
                    if let Value::Object(inner) = item {
                        redact_where(inner, matches);
                    }
                }
            }
            _ => {}
        }
    }
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// This PC's battery percentage for the phone's device page (100 on machines without a battery).
fn pc_battery() -> i64 {
    std::fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("BAT"))
        .find_map(|e| {
            std::fs::read_to_string(e.path().join("capacity"))
                .ok()?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(100)
}

/// A PC → phone send holds the whole zip in memory, so cap what one selection may carry.
const SEND_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// The zip format counts entries in 16 bits; stay well below it (and below a phone's patience).
const SEND_MAX_ENTRIES: usize = 10_000;

/// Adds `path` (and, for a folder, everything below it) to `out`, naming entries under `name`.
/// Symlinks inside a folder are skipped so a cycle cannot fill memory; the top path is followed.
fn collect_send_entries(
    path: &Path,
    name: String,
    out: &mut Vec<smartconnect_fex::server::OutFile>,
    bytes: &mut u64,
) -> Result<()> {
    if out.len() >= SEND_MAX_ENTRIES {
        bail!("more than {SEND_MAX_ENTRIES} entries to send; pick a smaller selection");
    }
    let meta = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    if meta.is_dir() {
        out.push(smartconnect_fex::server::OutFile {
            name: format!("{}/", name.trim_end_matches('/')),
            mime_type: String::new(),
            data: Vec::new(),
            dir: true,
        });
        let mut children: Vec<_> = std::fs::read_dir(path)
            .with_context(|| format!("listing {}", path.display()))?
            .collect::<std::io::Result<Vec<_>>>()
            .with_context(|| format!("listing {}", path.display()))?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            if child
                .file_type()
                .with_context(|| format!("reading {}", child.path().display()))?
                .is_symlink()
            {
                debug!(path = %child.path().display(), "send: skipping a symlink inside a folder");
                continue;
            }
            let child_name = format!(
                "{}/{}",
                name.trim_end_matches('/'),
                child.file_name().to_string_lossy()
            );
            collect_send_entries(&child.path(), child_name, out, bytes)?;
        }
    } else if meta.is_file() {
        *bytes = (*bytes).saturating_add(meta.len());
        if *bytes > SEND_MAX_BYTES {
            bail!(
                "the selection is larger than {} MiB",
                SEND_MAX_BYTES / (1024 * 1024)
            );
        }
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        out.push(smartconnect_fex::server::OutFile {
            name,
            mime_type: guess_mime(path).to_string(),
            data,
            dir: false,
        });
    } else {
        bail!("not a regular file: {}", path.display());
    }
    Ok(())
}

fn guess_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        "mp4" => "video/mp4",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod send_tests {
    use super::*;

    #[test]
    fn a_folder_keeps_its_name_and_layout() {
        let dir = std::env::temp_dir().join(format!("sc-send-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("smt/sub")).unwrap();
        std::fs::write(dir.join("smt/a.txt"), b"hello").unwrap();
        std::fs::write(dir.join("smt/sub/b.png"), b"\x89PNG").unwrap();

        let mut out = Vec::new();
        let mut bytes = 0;
        collect_send_entries(&dir.join("smt"), "smt".into(), &mut out, &mut bytes).unwrap();
        let names: Vec<_> = out.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["smt/", "smt/a.txt", "smt/sub/", "smt/sub/b.png"]);
        assert_eq!(bytes, 9);
        assert_eq!(out[1].mime_type, "text/plain");
        assert_eq!(out[3].mime_type, "image/png");
        assert!(out[0].dir && out[2].dir);
        assert!(!out[1].dir && !out[3].dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_entry_cap_applies_to_files_too() {
        let dir = std::env::temp_dir().join(format!("sc-send-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();

        let mut out: Vec<_> = (0..SEND_MAX_ENTRIES)
            .map(|_| smartconnect_fex::server::OutFile {
                name: "x".into(),
                mime_type: String::new(),
                data: Vec::new(),
                dir: false,
            })
            .collect();
        let mut bytes = 0;
        let err = collect_send_entries(&dir.join("a.txt"), "a.txt".into(), &mut out, &mut bytes)
            .unwrap_err();
        assert!(err.to_string().contains("entries"), "{err:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod redact_tests {
    use super::*;

    #[test]
    fn previews_never_split_a_multibyte_character() {
        let text = format!("{}🎉", "a".repeat(79));
        assert_eq!(clipboard_preview(&text), "a".repeat(79));
        assert_eq!(clipboard_preview("हैलो"), "हैलो");
    }

    #[test]
    fn session_log_drops_keys_tokens_passwords_and_personal_text() {
        let mut verify = json!({ "serviceId": 0, "data": { "token": "OK", "device": { "key": "AAAA", "deviceName": "PC" } } });
        redact(&mut verify);
        assert_eq!(verify["data"]["device"]["key"], "<redacted 4 chars>");
        assert_eq!(verify["data"]["token"], "<redacted 2 chars>");
        assert_eq!(verify["data"]["device"]["deviceName"], "PC");

        let mut hotspot =
            json!({ "serviceId": 13, "data": { "cmd": 1, "ssid": "x", "pwd": "secret123" } });
        redact(&mut hotspot);
        assert_eq!(hotspot["data"]["pwd"], "<redacted 9 chars>");

        let mut clip = json!({ "serviceId": 9, "data": { "cmd": 3, "data": { "clipId": 1, "text": "hello" } } });
        redact(&mut clip);
        assert_eq!(clip["data"]["data"]["text"], "<redacted 5 chars>");

        let mut sms = json!({ "serviceId": 100, "srcServiceId": 204, "data": { "cmd": 29, "data": [{ "body": "otp" }] } });
        redact(&mut sms);
        assert_eq!(sms["data"], json!({ "cmd": 29, "redacted": true }));
    }

    #[test]
    fn test_is_private_or_local_ipv4() {
        use std::str::FromStr;

        // Loopback 127.0.0.0/8
        assert!(is_private_or_local(&IpAddr::from_str("127.0.0.1").unwrap()));
        assert!(is_private_or_local(
            &IpAddr::from_str("127.255.255.254").unwrap()
        ));

        // RFC1918 10.0.0.0/8
        assert!(is_private_or_local(&IpAddr::from_str("10.0.0.1").unwrap()));
        assert!(is_private_or_local(
            &IpAddr::from_str("10.254.1.2").unwrap()
        ));

        // RFC1918 172.16.0.0/12 (172.16 - 172.31)
        assert!(is_private_or_local(
            &IpAddr::from_str("172.16.0.1").unwrap()
        ));
        assert!(is_private_or_local(
            &IpAddr::from_str("172.31.255.254").unwrap()
        ));
        assert!(!is_private_or_local(
            &IpAddr::from_str("172.15.255.255").unwrap()
        ));
        assert!(!is_private_or_local(
            &IpAddr::from_str("172.32.0.1").unwrap()
        ));

        // RFC1918 192.168.0.0/16
        assert!(is_private_or_local(
            &IpAddr::from_str("192.168.1.1").unwrap()
        ));
        assert!(is_private_or_local(
            &IpAddr::from_str("192.168.254.254").unwrap()
        ));
        assert!(!is_private_or_local(
            &IpAddr::from_str("192.167.1.1").unwrap()
        ));
        assert!(!is_private_or_local(
            &IpAddr::from_str("192.169.1.1").unwrap()
        ));

        // Link-local 169.254.0.0/16
        assert!(is_private_or_local(
            &IpAddr::from_str("169.254.1.1").unwrap()
        ));

        // Public IPs
        assert!(!is_private_or_local(&IpAddr::from_str("8.8.8.8").unwrap()));
        assert!(!is_private_or_local(&IpAddr::from_str("1.1.1.1").unwrap()));
        assert!(!is_private_or_local(
            &IpAddr::from_str("142.250.190.46").unwrap()
        ));
    }

    #[test]
    fn test_is_private_or_local_ipv6() {
        use std::str::FromStr;

        // Loopback
        assert!(is_private_or_local(&IpAddr::from_str("::1").unwrap()));

        // Unique-local fc00::/7 (fc00... to fdff...)
        assert!(is_private_or_local(&IpAddr::from_str("fc00::1").unwrap()));
        assert!(is_private_or_local(
            &IpAddr::from_str("fd12:3456:789a::1").unwrap()
        ));

        // Link-local fe80::/10
        assert!(is_private_or_local(&IpAddr::from_str("fe80::1").unwrap()));

        // Public IPv6
        assert!(!is_private_or_local(
            &IpAddr::from_str("2001:db8::1").unwrap()
        ));
        assert!(!is_private_or_local(
            &IpAddr::from_str("2606:4700::1").unwrap()
        ));

        // IPv4-mapped IPv6
        assert!(is_private_or_local(
            &IpAddr::from_str("::ffff:192.168.1.1").unwrap()
        ));
        assert!(!is_private_or_local(
            &IpAddr::from_str("::ffff:8.8.8.8").unwrap()
        ));
    }

    #[test]
    fn test_failed_auth_rate_limiting() {
        let now = Instant::now();
        let mut fa = FailedAuth {
            count: 0,
            last_attempt: now,
        };

        // Fewer than 3 failures has no penalty
        assert_eq!(fa.penalty(), Duration::ZERO);
        assert!(!fa.is_blocked(now));

        fa.count = 2;
        assert_eq!(fa.penalty(), Duration::ZERO);
        assert!(!fa.is_blocked(now));

        // 3 failures -> 500ms
        fa.count = 3;
        assert_eq!(fa.penalty(), Duration::from_millis(500));
        assert!(fa.is_blocked(now + Duration::from_millis(200)));
        assert!(!fa.is_blocked(now + Duration::from_millis(600)));

        // 4 failures -> 1000ms
        fa.count = 4;
        assert_eq!(fa.penalty(), Duration::from_millis(1000));

        // Exponential ceiling
        fa.count = 100;
        assert_eq!(fa.penalty(), Duration::from_millis(32000));
    }
}
