//! Local control socket (`$XDG_RUNTIME_DIR/smartconnectd.sock`) for desktop UIs and the CLI.
//! One command per line; replies are JSON lines:
//! - `status`     → the current `PhoneStatus`
//! - `subscribe`  → the current status, then one line per change, until the client hangs up
//! - `connect`    → `{"ok":bool,"message":…}` (dial the phone's `/readyfor/mdns`)
//! - `disconnect` → `{"ok":bool,"message":…}`
//! - `pair`       → `{"ok":bool,"message":…,"qr":"<svg path>"}` (fresh invite for a new phone)
//! - `{"cmd":"call_ui","role":"extension"|"gtk"}` → `{"ok":true,"id":N,…}`; registers this
//!   connection as a call-UI presenter until it disconnects. `call_presenter` in the status stream
//!   names the winner; `call_presenter_id` pins it to one connection.
//! - `{"cmd":"call_ui_dismiss","key":K}` → GTK's X: hand call K to the notification presenter.
//! - `{"cmd":"watch","services":[…]}` → `{"service":N,"data":…}` per phone frame of those services;
//!   an empty list means every phone service. Daemon-local events use the reserved id
//!   [`crate::proto::SERVICE_LOCAL_EVENTS`] (-1) and are only sent when that id is listed, e.g.
//!   `{"service":-1,"data":{"event":"notification_action","kind":"action",…}}`
//!   (`notifications::click_event`).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

use crate::calls::CallCommand;
use crate::discovery;
use crate::server::Daemon;

/// The per-user runtime directory, or — when the session has none — a private folder under
/// `$XDG_STATE_HOME` (`~/.local/state`). Never `/tmp`: it is shared, so another user could
/// pre-create the socket there and receive the commands meant for the daemon.
fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_default()
        .join("smartconnect-linux/run")
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("smartconnectd.sock")
}

/// Creates the socket's directory owner-only (0700), binds, and makes the socket owner-only (0600).
fn bind_control(path: &Path) -> Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("securing {}", dir.display()))?;
    }
    let _ = std::fs::remove_file(path);
    let listener =
        UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("securing {}", path.display()))?;
    Ok(listener)
}

/// Whether a connected peer runs as this user (SO_PEERCRED).
fn same_user(peer_uid: u32) -> bool {
    // SAFETY: geteuid has no preconditions.
    peer_uid == unsafe { libc::geteuid() }
}

pub async fn serve(daemon: Arc<Daemon>) -> Result<()> {
    crate::sms::spawn_collector(daemon.clone());
    let path = socket_path();
    let listener = bind_control(&path)?;
    loop {
        let (stream, _) = listener.accept().await?;
        if !stream.peer_cred().is_ok_and(|cred| same_user(cred.uid())) {
            warn!("control: refusing a connection from another user");
            continue;
        }
        let daemon = daemon.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(daemon, stream).await {
                warn!("control: {e:#}");
            }
        });
    }
}

/// Unregisters every call-UI role this connection registered, even if the socket dies mid-command,
/// and reconciles the desktop banner with the newly re-picked presenter.
struct UiGuard {
    status: Arc<crate::status::StatusHub>,
    notifier: Option<Arc<crate::notifications::Notifier>>,
    ids: Vec<u64>,
}

impl Drop for UiGuard {
    fn drop(&mut self) {
        let had_ids = !self.ids.is_empty();
        for id in self.ids.drain(..) {
            self.status.unregister_ui(id);
        }
        if !had_ids {
            return;
        }
        if let (Some(notifier), Ok(handle)) =
            (self.notifier.clone(), tokio::runtime::Handle::try_current())
        {
            handle.spawn(async move { notifier.sync_call_presenter().await });
        }
    }
}

async fn handle(daemon: Arc<Daemon>, stream: UnixStream) -> Result<()> {
    let (rd, mut wr) = stream.into_split();
    let mut ui_guard = UiGuard {
        status: daemon.status.clone(),
        notifier: daemon.notifier.get().cloned(),
        ids: Vec::new(),
    };
    let mut lines = BufReader::new(rd).lines();
    while let Some(line) = lines.next_line().await? {
        // JSON commands carry arguments: {"cmd":"reply","key":…,"text":…}
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
            if v.get("cmd").and_then(serde_json::Value::as_str) == Some("call_ui") {
                let role = v
                    .get("role")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let Some((id, presenter)) = daemon.status.register_ui(role) else {
                    wr.write_all(b"{\"ok\":false,\"message\":\"role must be extension or gtk\"}\n")
                        .await?;
                    continue;
                };
                ui_guard.ids.push(id);
                if ui_guard.notifier.is_none() {
                    ui_guard.notifier = daemon.notifier.get().cloned();
                }
                let reply = json!({
                    "ok": true, "message": "registered", "role": role,
                    "id": id, "presenter": presenter.as_str(),
                });
                wr.write_all(format!("{reply}\n").as_bytes()).await?;
                if let Some(notifier) = daemon.notifier.get() {
                    let notifier = notifier.clone();
                    tokio::spawn(async move { notifier.sync_call_presenter().await });
                }
                continue;
            }
            // {"cmd":"watch","services":[1,15]}: stream {"service":N,"data":…} for those phone services.
            if v.get("cmd").and_then(serde_json::Value::as_str) == Some("watch") {
                let services: Vec<i64> = v
                    .get("services")
                    .and_then(serde_json::Value::as_array)
                    .map(|a| a.iter().filter_map(serde_json::Value::as_i64).collect())
                    .unwrap_or_default();
                let mut frames = daemon.from_phone.subscribe();
                wr.write_all(b"{\"ok\":true,\"message\":\"watching\"}\n")
                    .await?;
                loop {
                    match frames.recv().await {
                        Ok((svc, data)) if watched(&services, svc) => {
                            let line = json!({ "service": svc, "data": data });
                            wr.write_all(format!("{line}\n").as_bytes()).await?;
                        }
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => return Ok(()),
                    }
                }
            }
            let reply = json_command(daemon.clone(), &v).await;
            wr.write_all(format!("{reply}\n").as_bytes()).await?;
            continue;
        }
        let reply = match line.trim() {
            "" => continue,
            "status" => daemon.status.snapshot(),
            "capabilities" => SystemQuery::Capabilities.reply(daemon.clone()).await,
            "doctor" => SystemQuery::Doctor.reply(daemon.clone()).await,
            "subscribe" => {
                let mut changes = daemon.status.subscribe();
                wr.write_all(format!("{}\n", daemon.status.snapshot()).as_bytes())
                    .await?;
                loop {
                    match changes.recv().await {
                        Ok(json) => wr.write_all(format!("{json}\n").as_bytes()).await?,
                        Err(RecvError::Lagged(_)) => {
                            wr.write_all(format!("{}\n", daemon.status.snapshot()).as_bytes())
                                .await?
                        }
                        Err(RecvError::Closed) => return Ok(()),
                    }
                }
            }
            "connect" => {
                let (ok, message) = discovery::connect_now(&daemon).await;
                if !ok {
                    // The user wants to be connected: keep trying in the background (backoff,
                    // presence probes, Bluetooth-on / network-up nudges).
                    daemon.spawn_auto_reconnect("Connect didn't get through yet");
                }
                json!({ "ok": ok, "message": message }).to_string()
            }
            "disconnect" => {
                let ok = daemon.disconnect();
                let message = if ok { "disconnected" } else { "not connected" };
                json!({ "ok": ok, "message": message }).to_string()
            }
            "pair" => match daemon.new_pairing_qr() {
                Ok(qr) => {
                    json!({ "ok": true, "message": "scan this QR in Smart Connect", "qr": qr })
                        .to_string()
                }
                Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
            },
            l if l.starts_with("feature") => {
                let parts: Vec<&str> = l.split_whitespace().collect();
                match parts.as_slice() {
                    ["feature"] => {
                        let all = daemon.features.lock().unwrap().all().clone();
                        json!({ "ok": true, "devices": all }).to_string()
                    }
                    ["feature", device] => {
                        let dev_id = resolve_device_id(&daemon, device);
                        let feats = daemon.features.lock().unwrap().get_or_default(&dev_id);
                        json!({ "ok": true, "device": dev_id, "features": feats }).to_string()
                    }
                    ["feature", device, feat, state] => {
                        let dev_id = resolve_device_id(&daemon, device);
                        let enabled = match *state {
                            "on" | "true" | "1" | "enable" => true,
                            "off" | "false" | "0" | "disable" => false,
                            other => {
                                let err_resp = json!({ "ok": false, "message": format!("invalid state '{other}', expected on|off") });
                                wr.write_all(format!("{err_resp}\n").as_bytes()).await?;
                                continue;
                            }
                        };
                        match persist_feature(
                            daemon.clone(),
                            dev_id.clone(),
                            (*feat).to_owned(),
                            enabled,
                        )
                        .await
                        {
                            Ok(()) => {
                                json!({ "ok": true, "message": format!("feature {feat} set to {enabled} for {dev_id}") }).to_string()
                            }
                            Err(e) => {
                                json!({ "ok": false, "message": format!("{e:#}") }).to_string()
                            }
                        }
                    }
                    _ => {
                        json!({ "ok": false, "message": "usage: feature <device> [<name> on|off]" })
                            .to_string()
                    }
                }
            }
            l if l.starts_with("timeline") => {
                let parts: Vec<&str> = l.split_whitespace().collect();
                match parts.as_slice() {
                    ["timeline"] => {
                        match daemon.timeline.list(50, 0, None) {
                            Ok(items) => json!({ "ok": true, "items": items }).to_string(),
                            Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
                        }
                    }
                    ["timeline", "clear"] => {
                        match daemon.timeline.clear() {
                            Ok(()) => json!({ "ok": true, "message": "timeline cleared" }).to_string(),
                            Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
                        }
                    }
                    ["timeline", "search", query @ ..] => {
                        let q = query.join(" ");
                        match daemon.timeline.search(&q, 50) {
                            Ok(items) => json!({ "ok": true, "items": items }).to_string(),
                            Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
                        }
                    }
                    ["timeline", kind] => {
                        match daemon.timeline.list(50, 0, Some(kind)) {
                            Ok(items) => json!({ "ok": true, "items": items }).to_string(),
                            Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
                        }
                    }
                    _ => json!({ "ok": false, "message": "usage: timeline [clear | search <query> | <kind>]" }).to_string(),
                }
            }
            l if l.starts_with("send_file") => {
                let rest = l.strip_prefix("send_file").unwrap_or("").trim();
                let paths: Vec<std::path::PathBuf> = if rest.is_empty() {
                    Vec::new()
                } else if std::path::Path::new(rest).exists() {
                    vec![std::path::PathBuf::from(rest)]
                } else {
                    rest.split_whitespace()
                        .map(std::path::PathBuf::from)
                        .collect()
                };
                if paths.is_empty() {
                    json!({ "ok": false, "message": "usage: send_file <path>..." }).to_string()
                } else {
                    match offer_files(daemon.clone(), paths).await {
                        Ok((task_id, count)) => json!({ "ok": true, "message": format!("offered {count} file(s) to phone"), "taskId": task_id }).to_string(),
                        Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
                    }
                }
            }
            other => {
                json!({ "ok": false, "message": format!("unknown command {other:?}") }).to_string()
            }
        };
        wr.write_all(format!("{reply}\n").as_bytes()).await?;
    }
    Ok(())
}

/// `watch` filter: the listed services, or every phone service for an empty list. Daemon-local
/// event ids (negative) are only delivered when listed explicitly.
fn watched(services: &[i64], svc: i64) -> bool {
    services.contains(&svc) || (services.is_empty() && svc >= 0)
}

fn resolve_device_id(daemon: &Daemon, device_input: &str) -> String {
    let input = device_input.trim();
    if input.is_empty() || input == "default" || input == "current" {
        if let Some(dev_id) = daemon.status.device_id() {
            return dev_id;
        }
        let pairing = daemon.pairing.lock().unwrap();
        if let Some((k, _)) = pairing.iter().next() {
            return k.clone();
        }
        return "default".to_string();
    }
    let pairing = daemon.pairing.lock().unwrap();
    for (k, phone) in pairing.iter() {
        if k == input {
            return k.clone();
        }
        if phone
            .device_name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(input))
        {
            return k.clone();
        }
        if phone
            .real_device_id
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case(input))
        {
            return k.clone();
        }
    }
    input.to_string()
}

async fn json_command(daemon: Arc<Daemon>, v: &serde_json::Value) -> String {
    let s = |k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    };
    match s("cmd") {
        // {"cmd":"call_answer"|"call_end","key":"<notification key, optional>"}: the pending phase
        // is published at once; the action goes to the phone on the notification's service.
        "call_answer" | "call_end" => {
            let command = if s("cmd") == "call_answer" {
                CallCommand::Answer
            } else {
                CallCommand::End
            };
            let key = v
                .get("key")
                .and_then(serde_json::Value::as_str)
                .filter(|k| !k.is_empty());
            if !daemon.is_connected() {
                return json!({ "ok": false, "message": "phone not connected" }).to_string();
            }
            match daemon.status.call_command(command, key) {
                Ok(action) => {
                    let cmd = json!({
                        "cmd": 0,
                        "event": 1,
                        "key": action.key,
                        "version": "1.0",
                        "data": { "action_id": action.action_id },
                    });
                    if let Some(ev) = crate::notifications::click_event(action.service, &cmd) {
                        let _ = daemon
                            .from_phone
                            .send((crate::proto::SERVICE_LOCAL_EVENTS, ev));
                    }
                    let _ = daemon.to_phone.send((action.service, cmd));
                    json!({ "ok": true, "message": "sent" }).to_string()
                }
                Err(e) => json!({ "ok": false, "message": e }).to_string(),
            }
        }
        // {"cmd":"call_ui_dismiss","key":K}: the GTK window's X. The notification takes this call.
        "call_ui_dismiss" => {
            let key = s("key");
            if key.is_empty() {
                return json!({ "ok": false, "message": "call_ui_dismiss needs key" }).to_string();
            }
            daemon.status.dismiss_call(key);
            let presenter = daemon.status.presenter();
            if let Some(notifier) = daemon.notifier.get() {
                let notifier = notifier.clone();
                tokio::spawn(async move { notifier.sync_call_presenter().await });
            }
            json!({ "ok": true, "message": "dismissed", "presenter": presenter.as_str() })
                .to_string()
        }
        "reply" => {
            let (key, text) = (s("key"), s("text"));
            if !daemon.is_connected() {
                return json!({ "ok": false, "message": "phone not connected" }).to_string();
            }
            if key.is_empty() || text.trim().is_empty() {
                return json!({ "ok": false, "message": "empty reply" }).to_string();
            }
            let svc = daemon
                .status
                .notification_service(key)
                .unwrap_or(crate::notifications::SERVICE_NOTIFY);
            let _ = daemon
                .to_phone
                .send((svc, crate::notifications::reply_command(key, text)));
            json!({ "ok": true, "message": "reply sent" }).to_string()
        }
        // {"cmd":"notif_mute","pkg":"com.example","mute":true|false}: per-app mute list (no pkg: list it).
        "notif_mute" => crate::notifications::mute_command(v).to_string(),
        "capabilities" => SystemQuery::Capabilities.reply(daemon).await,
        "doctor" => SystemQuery::Doctor.reply(daemon).await,
        "feature.get" => {
            let dev = s("device");
            let dev_id = resolve_device_id(&daemon, dev);
            let feats = daemon.features.lock().unwrap().get_or_default(&dev_id);
            json!({ "ok": true, "device": dev_id, "features": feats }).to_string()
        }
        "feature.set" => {
            let dev = s("device");
            let dev_id = resolve_device_id(&daemon, dev);
            let feat = s("feature").to_owned();
            let enabled = v
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            match persist_feature(daemon.clone(), dev_id.clone(), feat.clone(), enabled).await {
                Ok(()) => {
                    json!({ "ok": true, "message": format!("feature {feat} set to {enabled} for {dev_id}") }).to_string()
                }
                Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
            }
        }
        "feature.list" => {
            let all = daemon.features.lock().unwrap().all().clone();
            json!({ "ok": true, "devices": all }).to_string()
        }
        "timeline.list" => {
            let limit = v
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(50) as usize;
            let offset = v
                .get("offset")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
            let kind = v.get("kind").and_then(serde_json::Value::as_str);
            match daemon.timeline.list(limit, offset, kind) {
                Ok(items) => json!({ "ok": true, "items": items }).to_string(),
                Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
            }
        }
        "timeline.search" => {
            let limit = v
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(50) as usize;
            let query = s("query");
            let kind = v
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .filter(|k| !k.is_empty() && *k != "all");
            match daemon.timeline.search_kind(query, limit, kind) {
                Ok(items) => json!({ "ok": true, "items": items }).to_string(),
                Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
            }
        }
        "timeline.clear" => match daemon.timeline.clear() {
            Ok(()) => json!({ "ok": true, "message": "timeline cleared" }).to_string(),
            Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
        },
        "timeline.prune" => {
            let days = v
                .get("days")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(30) as u32;
            match daemon.timeline.prune(days) {
                Ok(count) => json!({ "ok": true, "pruned": count }).to_string(),
                Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
            }
        }
        "send_file" => {
            let paths: Vec<std::path::PathBuf> = v
                .get("paths")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(std::path::PathBuf::from)
                        .collect()
                })
                .unwrap_or_default();
            if paths.is_empty() {
                return json!({ "ok": false, "message": "send_file needs a non-empty 'paths' array" }).to_string();
            }
            match offer_files(daemon.clone(), paths).await {
                Ok((task_id, count)) => json!({ "ok": true, "message": format!("offered {count} file(s) to phone"), "taskId": task_id }).to_string(),
                Err(e) => json!({ "ok": false, "message": format!("{e:#}") }).to_string(),
            }
        }
        // {"cmd":"send","service":N,"data":{…}}: forward a service message to the phone.
        "send" => {
            let (Some(svc), Some(data)) = (
                v.get("service").and_then(serde_json::Value::as_i64),
                v.get("data"),
            ) else {
                return json!({ "ok": false, "message": "send needs service and data" })
                    .to_string();
            };
            // A helper's svc 25 `cap` (e.g. cross control's in-use bit for "26") would replace the
            // phone's whole tile map: merge it into the daemon's map and send the full map instead.
            if svc == crate::proto::SERVICE_DEVICE_STATUS
                && let Some(cap) = data.get("cap").and_then(serde_json::Value::as_object)
            {
                daemon
                    .cap_overrides
                    .lock()
                    .unwrap()
                    .extend(cap.iter().map(|(k, v)| (k.clone(), v.clone())));
                if daemon.is_connected() {
                    let _ = daemon.to_phone.send((svc, daemon.device_status()));
                }
                return json!({ "ok": true, "message": "merged into the device status map" })
                    .to_string();
            }
            if !daemon.is_connected() {
                return json!({ "ok": false, "message": "phone not connected" }).to_string();
            }
            // A notification click sent by a desktop client: announce it like the daemon's own clicks.
            if let Some(ev) = crate::notifications::click_event(svc, data) {
                let _ = daemon
                    .from_phone
                    .send((crate::proto::SERVICE_LOCAL_EVENTS, ev));
            }
            let _ = daemon.to_phone.send((svc, data.clone()));
            json!({ "ok": true, "message": "sent" }).to_string()
        }
        // SMS (svc 204, see sms.rs). Requests are fire-and-forget; data lands in `sms_state`.
        "sms_state" => crate::sms::store().lock().unwrap().snapshot().to_string(),
        "sms_threads" | "sms_thread" | "sms_send" | "sms_mark_read" if !daemon.is_connected() => {
            json!({ "ok": false, "message": "phone not connected" }).to_string()
        }
        // {"cmd":"sms_threads"}: (re)sync SMS from the phone; returns the cached conversation list.
        "sms_threads" => {
            crate::sms::request_sync(&daemon);
            let st = crate::sms::store().lock().unwrap();
            json!({ "ok": true, "enabled": st.enabled(), "threads": st.threads() }).to_string()
        }
        // {"cmd":"sms_thread","thread":"<address or thread key>"}: cached messages, oldest first.
        "sms_thread" => {
            let key = [s("thread"), s("number")]
                .into_iter()
                .find(|k| !k.is_empty())
                .unwrap_or_default();
            if key.is_empty() {
                return json!({ "ok": false, "message": "sms_thread needs thread" }).to_string();
            }
            let _ = daemon.to_phone.send((
                crate::sms::SERVICE_MESSAGE,
                crate::sms::request_messages(crate::sms::KIND_SMS),
            ));
            let st = crate::sms::store().lock().unwrap();
            json!({ "ok": true, "thread": crate::sms::thread_key(key), "messages": st.thread(key) })
                .to_string()
        }
        // {"cmd":"sms_send","number":"+91…"|"thread":"<key>","text":"…"}
        "sms_send" => {
            let text = s("text");
            let to = if !s("number").is_empty() {
                s("number").to_owned()
            } else {
                let st = crate::sms::store().lock().unwrap();
                st.thread(s("thread"))
                    .last()
                    .map(|m| m.counterpart().to_owned())
                    .unwrap_or_default()
            };
            if to.is_empty() || text.trim().is_empty() {
                return json!({ "ok": false, "message": "sms_send needs number (or known thread) and text" }).to_string();
            }
            static NEXT_REQ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
            let req = (std::process::id() as i64 % 1000) * 100_000
                + NEXT_REQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = daemon.to_phone.send((
                crate::sms::SERVICE_MESSAGE,
                crate::sms::send_sms(req, std::slice::from_ref(&to), text, -1),
            ));
            json!({ "ok": true, "message": "sms handed to phone", "requestId": req, "to": to })
                .to_string()
        }
        // {"cmd":"sms_mark_read","id":N} (SMS id from sms_thread)
        "sms_mark_read" => {
            let Some(id) = v.get("id").and_then(serde_json::Value::as_i64) else {
                return json!({ "ok": false, "message": "sms_mark_read needs id" }).to_string();
            };
            let _ = daemon.to_phone.send((
                crate::sms::SERVICE_MESSAGE,
                crate::sms::mark_read(id, crate::sms::KIND_SMS, true),
            ));
            json!({ "ok": true, "message": "sent" }).to_string()
        }
        other => {
            json!({ "ok": false, "message": format!("unknown command {other:?}") }).to_string()
        }
    }
}

/// Both control protocols use the same replies and keep subprocesses off Tokio workers.
enum SystemQuery {
    Capabilities,
    Doctor,
}

impl SystemQuery {
    async fn reply(self, daemon: Arc<Daemon>) -> String {
        tokio::task::spawn_blocking(move || match self {
            Self::Capabilities => {
                let caps = daemon.evaluate_current_capabilities();
                json!({ "ok": true, "capabilities": caps })
            }
            Self::Doctor => {
                let prober = crate::doctor::LiveDoctorProber::new(daemon.is_connected());
                let report = crate::doctor::run_diagnostics(&prober);
                json!({ "ok": true, "report": report })
            }
        })
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("system probe failed: {e}") }))
        .to_string()
    }
}

/// Directory enumeration, file reads and ZIP creation can take seconds.
async fn offer_files(
    daemon: Arc<Daemon>,
    paths: Vec<std::path::PathBuf>,
) -> Result<(String, usize)> {
    tokio::task::spawn_blocking(move || daemon.send_files(&paths))
        .await
        .context("file preparation worker failed")?
}

/// Feature persistence and capability probing use synchronous file and process APIs. Keep that
/// work off the Tokio control-socket workers, and release the feature mutex before refresh.
async fn persist_feature(
    daemon: Arc<Daemon>,
    device: String,
    feature: String,
    enabled: bool,
) -> Result<()> {
    tokio::task::spawn_blocking(move || daemon.set_feature(&device, &feature, enabled))
        .await
        .context("feature update worker failed")?
}

/// Client side: send one command to the running daemon and print its JSON answer
/// (`subscribe` keeps printing until interrupted).
pub async fn request(cmd: &str) -> Result<()> {
    let path = socket_path();
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("is smartconnectd running? ({})", path.display()))?;
    let (rd, mut wr) = stream.into_split();
    wr.write_all(format!("{cmd}\n").as_bytes()).await?;
    let mut lines = BufReader::new(rd).lines();
    while let Some(line) = lines.next_line().await? {
        println!("{line}");
        if cmd != "subscribe" {
            break;
        }
    }
    Ok(())
}

/// Client side: send one command to the running daemon and parse its JSON answer.
pub async fn query(cmd: &str) -> Result<serde_json::Value> {
    let path = socket_path();
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("is smartconnectd running? ({})", path.display()))?;
    let (rd, mut wr) = stream.into_split();
    wr.write_all(format!("{cmd}\n").as_bytes()).await?;
    let mut lines = BufReader::new(rd).lines();
    if let Some(line) = lines.next_line().await? {
        let v: serde_json::Value = serde_json::from_str(&line)?;
        return Ok(v);
    }
    anyhow::bail!("no response from smartconnectd");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::SERVICE_LOCAL_EVENTS;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "sc-control-test-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_daemon(dir: &Path) -> Arc<Daemon> {
        use std::sync::OnceLock;
        static CERT_AND_KEY: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
        let (cert, key) = CERT_AND_KEY.get_or_init(|| {
            let seed = TestDir::new();
            let _ =
                crate::identity::Identity::load_or_create(&seed.0, Some("test-pc".into())).unwrap();
            let cert = std::fs::read(seed.0.join("cert.pem")).unwrap();
            let key = std::fs::read(seed.0.join("key.pem")).unwrap();
            (cert, key)
        });
        std::fs::write(dir.join("cert.pem"), cert).unwrap();
        std::fs::write(dir.join("key.pem"), key).unwrap();
        let identity =
            crate::identity::Identity::load_or_create(dir, Some("test-pc".into())).unwrap();
        Arc::new(Daemon::new(
            identity,
            crate::pairing::PairingStore::load(dir).unwrap(),
            0,
            vec!["127.0.0.1".parse().unwrap()],
            Duration::from_secs(60),
            crate::server::QrOutput {
                invert: true,
                svg_path: dir.join("qr.svg"),
            },
            dir.join("sessions"),
            None,
        ))
    }

    async fn command_with_deadline(daemon: Arc<Daemon>, command: &str) -> serde_json::Value {
        let (server, client) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(handle(daemon, server));
        let (read, mut write) = client.into_split();
        write
            .write_all(format!("{command}\n").as_bytes())
            .await
            .unwrap();
        let mut lines = BufReader::new(read).lines();
        let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
            .await
            .expect("control command exceeded its deadline")
            .unwrap()
            .expect("control command closed without a reply");
        drop(lines);
        drop(write);
        tokio::time::timeout(Duration::from_secs(1), server_task)
            .await
            .expect("control handler did not stop after the client disconnected")
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn mode(p: &std::path::Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn the_control_socket_is_private() {
        let dir = std::env::temp_dir().join(format!("sc-ctrl-{}", std::process::id()));
        let path = dir.join("run/smartconnectd.sock");
        let _listener = bind_control(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn only_our_own_uid_may_connect() {
        let me = unsafe { libc::geteuid() };
        assert!(same_user(me));
        assert!(!same_user(me.wrapping_add(1)));
        // SO_PEERCRED on a real socket pair reports this process's uid.
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(same_user(a.peer_cred().unwrap().uid()));
    }

    #[tokio::test]
    async fn text_feature_set_command_replies_without_deadlocking() {
        let dir = TestDir::new();
        let daemon = test_daemon(&dir.0);
        let reply = command_with_deadline(daemon.clone(), "feature phone-1 clipboard off").await;
        assert_eq!(reply["ok"], true);
        assert!(!daemon.is_feature_enabled(Some("phone-1"), "clipboard"));
    }

    #[tokio::test]
    async fn json_feature_set_command_replies_without_deadlocking() {
        let dir = TestDir::new();
        let daemon = test_daemon(&dir.0);
        let reply = command_with_deadline(
            daemon.clone(),
            r#"{"cmd":"feature.set","device":"phone-1","feature":"clipboard","enabled":false}"#,
        )
        .await;
        assert_eq!(reply["ok"], true);
        assert!(!daemon.is_feature_enabled(Some("phone-1"), "clipboard"));
    }

    #[test]
    fn local_events_only_when_listed() {
        assert!(watched(&[], 15), "empty list = every phone service");
        assert!(
            !watched(&[], SERVICE_LOCAL_EVENTS),
            "local events are opt-in"
        );
        assert!(watched(&[15, SERVICE_LOCAL_EVENTS], SERVICE_LOCAL_EVENTS));
        assert!(watched(&[1, 15], 15));
        assert!(!watched(&[1, 15], 5));
    }
}
