//! The **sending** side of fex: offers files to the phone, as the phone's own Go library does when
//! it sends (see [`crate::client`] for the receiving side and `docs/protocol/file-exchange.md` §3).
//!
//! The sender is the server. It zips the files, then the phone (the receiver) connects:
//!
//! ```text
//! phone                                   PC (this module, on a TLS listener it is handed)
//!   GET /websocket (upgrade)         ->
//!                                    <-   action:Server1001:versionNegotiation?{"version":1}
//!   ack:Server1001:versionNegotiation ->
//!                                    <-   action:Server1002:sendRequest?{id, file[], totalSize…}
//!   ack:Server1002:sendRequest        ->
//!   GET /download?taskId=<id>&token=… (second connection)  -> 200 application/zip
//!   action:<id>:status?{"taskId":<id>,"type":1,"reason":""} ->
//!                                    <-   ack:<id>:status
//! ```
//!
//! This module only knows the protocol: the caller owns the listener and TLS (the daemon serves these
//! routes on its existing port) and routes `/websocket` to [`serve_websocket`] and `/download` to
//! [`write_download`]. A [`Registry`] holds the offered transfers until they finish or expire.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use rand::TryRng;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tracing::debug;

use crate::frame::{self, FileEntry, Frame, Kind, Name, SendRequest, Status, VersionNegotiation};
use crate::zip;

/// A transfer nobody picked up within this long is dropped.
const OFFER_TTL: Duration = Duration::from_secs(120);
/// How long each step of the WebSocket exchange may take.
const STEP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the receiver may take between accepting and reporting the outcome.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);

/// One entry to send: a file, or a directory (empty `data`, `dir` set, `name` ending in `/`).
#[derive(Debug, Clone)]
pub struct OutFile {
    /// The entry name inside the zip; nested files carry their folder as `folder/file` and
    /// directories end in `/`.
    pub name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub dir: bool,
}

/// An offered transfer: its id, the zip it serves and the `sendRequest` that describes it.
#[derive(Debug)]
pub struct Transfer {
    pub task_id: String,
    pub token: String,
    pub zip: Vec<u8>,
    pub request: SendRequest,
    created: Instant,
    /// Set once a WebSocket has taken this transfer (one receiver per offer).
    claimed: Mutex<bool>,
}

impl Transfer {
    /// Unclaimed offers expire, but a receiver that has claimed an offer gets the full transfer
    /// timeout to fetch the ZIP and report its result.
    fn is_live(&self) -> bool {
        self.created.elapsed() < OFFER_TTL || *self.claimed.lock().unwrap()
    }
}

/// The transfers on offer.
#[derive(Debug, Default)]
pub struct Registry {
    offers: Mutex<Vec<Arc<Transfer>>>,
}

/// Remove the offer when the exchange finishes or the WebSocket task is cancelled.
struct Claim<'a> {
    registry: &'a Registry,
    transfer: Arc<Transfer>,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.registry.remove(&self.transfer.task_id);
    }
}

/// A fresh hex id from the OS CSPRNG (task ids and tokens). The phone sees the id, and the token
/// is a bearer secret for the download, so neither may be predictable.
fn fresh_id(len: usize) -> String {
    let mut bytes = vec![0u8; len.div_ceil(2)];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .expect("OS RNG failed");
    hex::encode(bytes)[..len].to_owned()
}

impl Registry {
    /// Zips `files` and offers them. The phone learns about it from the caller (for the clipboard,
    /// a service 2 message carrying our port and certificate fingerprint).
    pub fn offer(&self, files: &[OutFile], sender_id: &str, sender_name: &str) -> Arc<Transfer> {
        // Zip names for directories must end in `/`; the phone reads that as a directory entry.
        let entries_owned: Vec<(String, &[u8])> = files
            .iter()
            .map(|f| {
                let name = if f.dir {
                    format!("{}/", f.name.trim_end_matches('/'))
                } else {
                    f.name.clone()
                };
                let data = if f.dir { &[][..] } else { f.data.as_slice() };
                (name, data)
            })
            .collect();
        let entries: Vec<(&str, &[u8])> = entries_owned
            .iter()
            .map(|(name, data)| (name.as_str(), *data))
            .collect();
        let zip = zip::write_stored(&entries);
        let task_id = fresh_id(32);
        let plain_files = files.iter().filter(|f| !f.dir).count() as u64;
        let has_dirs = files.iter().any(|f| f.dir);
        let request = SendRequest {
            id: task_id.clone(),
            sender_id: sender_id.to_owned(),
            sender_name: sender_name.to_owned(),
            // A folder send is named after the folder, not after the first file inside it.
            file_name: files
                .first()
                .map(|f| f.name.trim_end_matches('/').to_owned())
                .unwrap_or_default(),
            file_count: plain_files,
            mime_type: if plain_files == 1 && !has_dirs {
                files
                    .iter()
                    .find(|f| !f.dir)
                    .map(|f| f.mime_type.clone())
                    .unwrap_or_default()
            } else {
                "*/*".to_owned()
            },
            // As on the phone: the size of the zip, not the sum of the files.
            total_size: zip.len() as u64,
            files: files
                .iter()
                .enumerate()
                .map(|(i, f)| FileEntry {
                    name: f.name.trim_end_matches('/').to_owned(),
                    mime_type: f.mime_type.clone(),
                    size: f.data.len() as u64,
                    dir: f.dir,
                    index: i as i64,
                })
                .collect(),
        };
        let t = Arc::new(Transfer {
            task_id,
            token: fresh_id(16),
            zip,
            request,
            created: Instant::now(),
            claimed: Mutex::new(false),
        });
        let mut offers = self.offers.lock().unwrap();
        offers.retain(|o| o.is_live());
        offers.push(t.clone());
        t
    }

    /// The newest unclaimed offer, claimed for a new `/websocket` (which carries no task id).
    fn claim_newest(&self) -> Option<Claim<'_>> {
        let mut offers = self.offers.lock().unwrap();
        offers.retain(|o| o.is_live());
        offers
            .iter()
            .rev()
            .find(|o| {
                let mut claimed = o.claimed.lock().unwrap();
                !std::mem::replace(&mut *claimed, true)
            })
            .cloned()
            .map(|transfer| Claim {
                registry: self,
                transfer,
            })
    }

    fn find(&self, task_id: &str) -> Option<Arc<Transfer>> {
        let mut offers = self.offers.lock().unwrap();
        offers.retain(|o| o.is_live());
        offers.iter().find(|o| o.task_id == task_id).cloned()
    }

    fn remove(&self, task_id: &str) {
        self.offers
            .lock()
            .unwrap()
            .retain(|o| o.task_id != task_id && o.is_live());
    }

    /// Whether any offer is waiting (callers only route fex paths while one is).
    pub fn has_offers(&self) -> bool {
        let mut offers = self.offers.lock().unwrap();
        offers.retain(|o| o.is_live());
        !offers.is_empty()
    }
}

/// Runs the control WebSocket for the newest offer: version negotiation, the `sendRequest`, then
/// the receiver's `status`. Returns whether the receiver reported success.
pub async fn serve_websocket<S>(mut ws: WebSocketStream<S>, registry: &Registry) -> Result<bool>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(claim) = registry.claim_newest() else {
        let _ = tokio::time::timeout(STEP_TIMEOUT, ws.close(None)).await;
        bail!("a fex WebSocket arrived with nothing on offer");
    };
    let result = run_exchange(&mut ws, &claim.transfer).await;
    drop(claim);
    let _ = tokio::time::timeout(STEP_TIMEOUT, ws.close(None)).await;
    result
}

async fn run_exchange<S>(ws: &mut WebSocketStream<S>, t: &Transfer) -> Result<bool>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let version = serde_json::to_string(&VersionNegotiation {
        version: frame::VERSION,
        token: None,
    })?;
    send(
        ws,
        &Frame::action(
            "Server1001",
            Name::VersionNegotiation,
            Some(version.clone()),
        ),
    )
    .await?;
    tokio::time::timeout(STEP_TIMEOUT, wait_ack(ws, "Server1001", &version))
        .await
        .context("no versionNegotiation ack")??;
    let request = serde_json::to_string(&t.request)?;
    send(
        ws,
        &Frame::action("Server1002", Name::SendRequest, Some(request)),
    )
    .await?;
    tokio::time::timeout(STEP_TIMEOUT, wait_ack(ws, "Server1002", &version))
        .await
        .context("no sendRequest ack")??;
    debug!(bytes = t.zip.len(), "fex: the phone accepted our offer");
    // The receiver downloads on its own connection, then reports the outcome here.
    tokio::time::timeout(TRANSFER_TIMEOUT, async {
        loop {
            let f = next_frame(ws).await?;
            match (f.kind, f.name) {
                (Kind::Action, Name::Status) => {
                    send(ws, &Frame::ack(&f.id, Name::Status, None)).await?;
                    let status: Status = f.json()?;
                    if status.kind == frame::STATUS_STARTED {
                        continue; // progress, not the outcome
                    }
                    return Ok(status.kind == frame::STATUS_COMPLETE);
                }
                (Kind::Action, Name::VersionNegotiation) => {
                    send(
                        ws,
                        &Frame::ack(&f.id, Name::VersionNegotiation, Some(version.clone())),
                    )
                    .await?;
                }
                _ => {}
            }
        }
    })
    .await
    .context("the phone never reported the transfer's outcome")?
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    f: &Frame,
) -> Result<()> {
    debug!(kind = ?f.kind, name = ?f.name, id = %f.id, "fex: ->");
    tokio::time::timeout(STEP_TIMEOUT, ws.send(Message::text(f.to_string())))
        .await
        .context("fex WebSocket write timed out")?
        .context("writing the fex WebSocket")
}

async fn next_frame<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
) -> Result<Frame> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => match Frame::parse(&t) {
                Ok(f) => {
                    debug!(kind = ?f.kind, name = ?f.name, id = %f.id, "fex: <-");
                    return Ok(f);
                }
                Err(e) => debug!("fex: ignoring frame: {e:#}"),
            },
            Some(Ok(Message::Close(_))) | None => bail!("the phone closed the fex WebSocket"),
            Some(Ok(_)) => {}
            Some(Err(e)) => return Err(e).context("reading the fex WebSocket"),
        }
    }
}

/// Waits for the ack of our action `id`, answering a receiver's own version negotiation meanwhile.
async fn wait_ack<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    id: &str,
    version: &str,
) -> Result<()> {
    loop {
        let f = next_frame(ws).await?;
        match f.kind {
            Kind::Ack if f.id == id => return Ok(()),
            Kind::Action if f.name == Name::VersionNegotiation => {
                send(
                    ws,
                    &Frame::ack(&f.id, Name::VersionNegotiation, Some(version.to_owned())),
                )
                .await?;
            }
            _ => {}
        }
    }
}

/// The HTTP/1.1 response for a `GET /download?taskId=…&token=…` request `target`: the transfer's
/// zip, or (like the phone's server) `200 text/plain` naming an unknown task. A token that is
/// present must match; the phone may omit it (it builds the URL itself), and the caller has
/// already checked that the peer is the connected phone.
pub fn download_response(registry: &Registry, target: &str) -> Vec<u8> {
    let (mut response, transfer) = prepare_download(registry, target);
    if let Some(transfer) = transfer {
        response.extend_from_slice(&transfer.zip);
    }
    response
}

/// Write the same response as [`download_response`] without a second copy of the ZIP.
pub async fn write_download<W: AsyncWrite + Unpin>(
    registry: &Registry,
    target: &str,
    writer: &mut W,
) -> std::io::Result<()> {
    let (response, transfer) = prepare_download(registry, target);
    tokio::time::timeout(TRANSFER_TIMEOUT, async {
        writer.write_all(&response).await?;
        if let Some(transfer) = transfer {
            writer.write_all(&transfer.zip).await?;
        }
        Ok(())
    })
    .await?
}

/// Return either a complete error response or a header and a reference to the ZIP.
fn prepare_download(registry: &Registry, target: &str) -> (Vec<u8>, Option<Arc<Transfer>>) {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or_default();
    let task = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("taskId="))
        .unwrap_or_default();
    let token = query.split('&').find_map(|kv| kv.strip_prefix("token="));
    match registry.find(task) {
        Some(t) => {
            // A token that is present in the query must match; the phone may omit it (or send it empty)
            // when building the download URL, and the peer address is already gated on the connected phone.
            let valid = token.is_none_or(|tok| tok.is_empty() || tok == t.token);
            if valid {
                debug!(
                    bytes = t.zip.len(),
                    "fex: the phone is downloading our offer"
                );
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    t.zip.len()
                )
                .into_bytes();
                (header, Some(t))
            } else {
                debug!("fex: rejecting a download with a wrong token");
                (forbidden(), None)
            }
        }
        None => {
            let body = format!("download -> taskId {task} does not exist!");
            (
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    .into_bytes(),
                None,
            )
        }
    }
}

fn forbidden() -> Vec<u8> {
    let body = "forbidden";
    format!("HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::ClientIds;

    fn png() -> OutFile {
        OutFile {
            name: "clipboard.png".into(),
            mime_type: "image/png".into(),
            data: b"\x89PNG\r\n\x1a\nfake".to_vec(),
            dir: false,
        }
    }

    fn old_offer(registry: &Registry, claimed: bool) -> Arc<Transfer> {
        let current = registry.offer(&[png()], "", "");
        let old = Arc::new(Transfer {
            task_id: current.task_id.clone(),
            token: current.token.clone(),
            zip: current.zip.clone(),
            request: current.request.clone(),
            created: Instant::now() - OFFER_TTL - Duration::from_secs(1),
            claimed: Mutex::new(claimed),
        });
        let mut offers = registry.offers.lock().unwrap();
        offers.clear();
        offers.push(old.clone());
        old
    }

    #[test]
    fn an_offer_can_carry_a_folder() {
        let r = Registry::default();
        let t = r.offer(
            &[
                OutFile {
                    name: "smt/".into(),
                    mime_type: String::new(),
                    data: Vec::new(),
                    dir: true,
                },
                OutFile {
                    name: "smt/a.txt".into(),
                    mime_type: "text/plain".into(),
                    data: b"hi".to_vec(),
                    dir: false,
                },
            ],
            "pc-id",
            "Linux PC",
        );
        assert_eq!(t.request.file_name, "smt");
        assert_eq!(t.request.file_count, 1);
        assert_eq!(t.request.mime_type, "*/*");
        assert!(t.request.files[0].dir);
        assert!(!t.request.files[1].dir);
        assert_eq!(t.request.files[1].name, "smt/a.txt");
        let back = zip::read_all(&t.zip).unwrap();
        assert_eq!(back.len(), 1, "directory entries are skipped on read");
        assert_eq!(back[0].name, "smt/a.txt");
        assert_eq!(back[0].data, b"hi");
    }

    #[test]
    fn an_offer_describes_its_zip() {
        let r = Registry::default();
        let t = r.offer(&[png()], "pc-id", "Linux PC");
        assert_eq!(t.request.file_count, 1);
        assert_eq!(
            t.request.total_size,
            t.zip.len() as u64,
            "totalSize is the zip's size"
        );
        assert_eq!(t.request.files[0].size, 12);
        assert_eq!(t.request.mime_type, "image/png");
        let back = zip::read_all(&t.zip).unwrap();
        assert_eq!(back[0].name, "clipboard.png");
        assert!(r.has_offers());
    }

    #[test]
    fn download_serves_the_zip_by_task_id() {
        let r = Registry::default();
        let t = r.offer(&[png()], "", "");
        let resp = download_response(
            &r,
            &format!("/download?taskId={}&token={}", t.task_id, t.token),
        );
        let text = String::from_utf8_lossy(&resp);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\n"));
        assert!(resp.ends_with(&t.zip));
        let missing = download_response(&r, "/download?taskId=nope");
        assert!(String::from_utf8_lossy(&missing).ends_with("taskId nope does not exist!"));
    }

    #[test]
    fn download_rejects_a_wrong_token() {
        let r = Registry::default();
        let t = r.offer(&[png()], "", "");
        let resp = download_response(
            &r,
            &format!("/download?taskId={}&token=deadbeef", t.task_id),
        );
        let text = String::from_utf8_lossy(&resp);
        assert!(text.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{text}");
        assert!(
            !resp.ends_with(&t.zip),
            "the zip must not be served on a token mismatch"
        );
    }

    #[test]
    fn download_without_a_token_still_works() {
        let r = Registry::default();
        let t = r.offer(&[png()], "", "");
        let resp = download_response(&r, &format!("/download?taskId={}", t.task_id));
        let text = String::from_utf8_lossy(&resp);
        assert!(
            text.starts_with("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\n"),
            "{text}"
        );
        assert!(
            resp.ends_with(&t.zip),
            "the zip must be served when token is omitted by the phone"
        );
    }

    #[test]
    fn an_unclaimed_offer_expires_and_is_removed() {
        let registry = Registry::default();
        let t = old_offer(&registry, false);
        assert!(registry.claim_newest().is_none());
        let response = download_response(&registry, &format!("/download?taskId={}", t.task_id));
        assert!(String::from_utf8_lossy(&response).ends_with("does not exist!"));
        assert!(!registry.has_offers());
    }

    #[test]
    fn a_claimed_offer_remains_downloadable_past_the_offer_ttl() {
        let registry = Registry::default();
        let t = old_offer(&registry, true);
        let response = download_response(
            &registry,
            &format!("/download?taskId={}&token={}", t.task_id, t.token),
        );
        assert!(response.ends_with(&t.zip));
    }

    #[tokio::test]
    async fn a_large_download_matches_the_buffered_response() {
        let registry = Registry::default();
        let mut file = png();
        file.data.resize(512 * 1024, 123);
        let t = registry.offer(&[file], "", "");
        let target = format!("/download?taskId={}&token={}", t.task_id, t.token);
        let mut response = Vec::new();
        write_download(&registry, &target, &mut response)
            .await
            .unwrap();
        assert!(response.ends_with(&t.zip));
        assert_eq!(response, download_response(&registry, &target));
    }

    #[tokio::test]
    async fn cancelling_an_exchange_releases_the_claimed_zip() {
        let registry = Arc::new(Registry::default());
        let offer = Arc::downgrade(&registry.offer(&[png()], "", ""));
        let (a, b) = tokio::io::duplex(4096);
        let server = {
            let registry = registry.clone();
            tokio::spawn(async move {
                let ws = tokio_tungstenite::accept_async(a).await.unwrap();
                serve_websocket(ws, &registry).await
            })
        };
        let (mut ws, _) = tokio_tungstenite::client_async("ws://pc/websocket", b)
            .await
            .unwrap();
        // The first frame proves the WebSocket has acquired the claim.
        assert!(ws.next().await.unwrap().unwrap().is_text());
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        assert!(!registry.has_offers());
        assert!(offer.upgrade().is_none());
    }

    /// The whole exchange against our own client code's frame handling, over an in-memory pipe.
    #[tokio::test]
    async fn websocket_exchange_reports_success() {
        let r = Arc::new(Registry::default());
        let t = r.offer(&[png()], "pc", "Linux PC");
        let (a, b) = tokio::io::duplex(64 * 1024);
        let server = {
            let r = r.clone();
            tokio::spawn(async move {
                let ws = tokio_tungstenite::accept_async(a).await.unwrap();
                serve_websocket(ws, &r).await
            })
        };
        let (mut ws, _) = tokio_tungstenite::client_async("ws://pc/websocket", b)
            .await
            .unwrap();
        // version negotiation
        let f = Frame::parse(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(
            (f.kind, f.name, f.id.as_str()),
            (Kind::Action, Name::VersionNegotiation, "Server1001")
        );
        ws.send(Message::text(
            Frame::ack(
                &f.id,
                Name::VersionNegotiation,
                Some("{\"version\":1}".into()),
            )
            .to_string(),
        ))
        .await
        .unwrap();
        // the offer
        let f = Frame::parse(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        let req: SendRequest = f.json().unwrap();
        assert_eq!(req.id, t.task_id);
        ws.send(Message::text(
            Frame::ack(&f.id, Name::SendRequest, Some("{}".into())).to_string(),
        ))
        .await
        .unwrap();
        // done
        let id = ClientIds::default().next_id();
        let status = Status {
            task_id: t.task_id.clone(),
            kind: frame::STATUS_COMPLETE,
            reason: String::new(),
        };
        ws.send(Message::text(
            Frame::action(
                &id,
                Name::Status,
                Some(serde_json::to_string(&status).unwrap()),
            )
            .to_string(),
        ))
        .await
        .unwrap();
        let ack = Frame::parse(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!((ack.kind, ack.name, ack.id), (Kind::Ack, Name::Status, id));
        assert!(server.await.unwrap().unwrap());
        assert!(!r.has_offers(), "a finished offer is removed");
    }
}
