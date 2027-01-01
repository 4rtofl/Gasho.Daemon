// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a connection of the direct way (listen.rs) can ask, over HTTP/1.1 as of the Gasho server: whether it is there
// (/api/health), who asks (/api/me), the WebSocket of the screens (/ws/client), the files Claude sent in a session
// (/media/), and, of its own, to register this machine with a Gasho server (/api/direct/register). Who is let in was
// decided before: nothing here asks for a registration code or a cookie.
use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt, stream};
use gasho_protocol::DirectRegisterRequest;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};

use super::Direct;
use super::relay::Out;

/// The number of /api/health that says which screens it is for: the Gasho server's.
const PROTOCOL: u32 = 1;
/// The most a message of a screen's may be: the files attached to an input, as base64.
const MAX_MESSAGE: usize = 16 << 20;
const MAX_BODY: usize = 64 << 10;
/// The most of a file gasho-daemon is asked for at once (media.get).
const MEDIA_PART: u64 = 1 << 20;

type Body = UnsyncBoxBody<Bytes, std::io::Error>;
type Answer = Response<Body>;

/// Answers what comes on a connection.
pub fn take(direct: Arc<Direct>, stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static) {
    tokio::spawn(async move {
        let service = service_fn(move |req| {
            let direct = direct.clone();
            async move { Ok::<_, Infallible>(answer(direct, req).await) }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
            .await;
    });
}

fn full(text: impl Into<Bytes>) -> Body {
    Full::new(text.into()).map_err(|e| match e {}).boxed_unsync()
}

fn with_type(status: StatusCode, kind: &'static str, text: String) -> Answer {
    let mut res = Response::new(full(text));
    *res.status_mut() = status;
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn json_of(status: StatusCode, v: &Value) -> Answer {
    with_type(status, "application/json", v.to_string())
}

fn plain(status: StatusCode, text: &str) -> Answer {
    with_type(status, "text/plain; charset=utf-8", text.into())
}

async fn answer(direct: Arc<Direct>, req: Request<Incoming>) -> Answer {
    let path = req.uri().path().to_string();
    match (req.method(), path.as_str()) {
        (&Method::GET, "/api/health") => {
            let health = json!({
                "ok": true, "version": crate::daemon::DAEMON_VERSION, "protocol": PROTOCOL, "direct": true,
            });
            json_of(StatusCode::OK, &health)
        }
        (&Method::GET, "/api/me") => json_of(
            StatusCode::OK,
            &json!({ "id": "direct", "kind": "browser", "name": "direct", "createdAt": 0, "current": true }),
        ),
        (&Method::GET, "/ws/client") => screen(direct, req),
        (&Method::POST, "/api/direct/register") => register(direct, req).await,
        (&Method::GET | &Method::HEAD, p) if p.starts_with("/media/") => media(direct, req.map(|_| ())).await,
        _ => json_of(StatusCode::NOT_FOUND, &json!({ "error": "not found" })),
    }
}

async fn register(direct: Arc<Direct>, req: Request<Incoming>) -> Answer {
    let wrong = |e: &str| json_of(StatusCode::BAD_REQUEST, &json!({ "error": e }));
    let Ok(body) = Limited::new(req.into_body(), MAX_BODY).collect().await else {
        return wrong("the body is too large");
    };
    match serde_json::from_slice::<DirectRegisterRequest>(&body.to_bytes()) {
        Ok(asked) => json_of(StatusCode::OK, &json!(direct.register(asked).await)),
        Err(e) => wrong(&format!("not as expected: {e}")),
    }
}

// ---- the screens ----

fn screen(direct: Arc<Direct>, mut req: Request<Incoming>) -> Answer {
    let asks_upgrade = req
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|u| u.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let key = req.headers().get(header::SEC_WEBSOCKET_KEY).cloned();
    let (true, Some(key)) = (asks_upgrade, key) else {
        return plain(StatusCode::UPGRADE_REQUIRED, "a WebSocket is expected here");
    };
    let latest = query(&req, "operations").as_deref() == Some("latest");
    let upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(io) = upgrade.await else { return };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let ws = WebSocketStream::from_raw_socket(TokioIo::new(io), Role::Server, Some(config)).await;
        talk(direct, ws, latest).await;
    });
    let mut res = Response::new(full(""));
    *res.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let h = res.headers_mut();
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    h.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    if let Ok(accept) = HeaderValue::from_str(&derive_accept_key(key.as_bytes())) {
        h.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    }
    res
}

/// Carries what a screen says and is told, until either end closes it.
async fn talk<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    direct: Arc<Direct>,
    ws: WebSocketStream<S>,
    latest: bool,
) {
    let (mut write, mut read) = ws.split();
    let (tx, mut out) = mpsc::unbounded_channel();
    let waiting = Arc::new(AtomicUsize::new(0));
    let Some(id) = direct.join(tx, waiting.clone(), latest) else {
        let _ = write.close().await;
        return;
    };
    // Apart from the reading: a screen that writes much before it reads must not wait for itself.
    let mut writing = tokio::spawn(async move {
        while let Some(m) = out.recv().await {
            match m {
                Out::Text(text) => {
                    let len = text.len();
                    let sent = write.send(Message::text(&*text)).await;
                    waiting.fetch_sub(len, Ordering::SeqCst);
                    if sent.is_err() {
                        return;
                    }
                }
                Out::Close(code, reason) => {
                    let frame = CloseFrame {
                        code: code.into(),
                        reason: reason.into(),
                    };
                    let _ = write.send(Message::Close(Some(frame))).await;
                    return;
                }
            }
        }
    });
    loop {
        tokio::select! {
            _ = &mut writing => break,
            m = read.next() => match m {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(m @ Value::Object(_)) = serde_json::from_str::<Value>(&text) {
                        direct.on_screen(id, m);
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    direct.leave(id);
    writing.abort();
}

// ---- the files Claude sent ----

/// The first value of `name` in the query.
fn query<T>(req: &Request<T>, name: &str) -> Option<String> {
    let query = req.uri().query()?;
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

/// A part of a path, its %XX read; None when they are not UTF-8.
fn unescaped(segment: &str) -> Option<String> {
    // "+" stands for itself in a path, and for a space in a form.
    let form = format!("v={}", segment.replace('+', "%2B"));
    let (_, v) = url::form_urlencoded::parse(form.as_bytes()).next()?;
    (!v.contains('\u{fffd}')).then(|| v.into_owned())
}

/// A part of a file as gasho-daemon answered it.
struct Part {
    mime: String,
    size: u64,
    mtime: i64,
    bytes: Bytes,
}

async fn read(
    direct: &Direct,
    session: &str,
    file: &str,
    offset: u64,
    length: u64,
) -> Result<Part, (StatusCode, String)> {
    let Some(m) = direct.part(session, file, offset, length).await else {
        return Err((
            StatusCode::GATEWAY_TIMEOUT,
            "working server から応答がありません。".into(),
        ));
    };
    let p = &m["media"];
    if !p.is_object() {
        let status = if m["notFound"] == true {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::FORBIDDEN
        };
        return Err((status, m["error"].as_str().unwrap_or("読めませんでした。").into()));
    }
    let part = (|| {
        let bytes = STANDARD.decode(p["data"].as_str()?).ok()?;
        (p["offset"].as_u64()? == offset && bytes.len() as u64 <= length).then_some(Part {
            mime: p["mime"].as_str()?.to_ascii_lowercase(),
            size: p["size"].as_u64()?,
            mtime: p["mtime"].as_i64()?,
            bytes: bytes.into(),
        })
    })();
    part.ok_or_else(|| {
        (
            StatusCode::BAD_GATEWAY,
            "working server の答えが正しくありません。".into(),
        )
    })
}

/// The bytes a Range header asks for of a file of `size` bytes, the last one included: None for the whole file (a Range
/// that is not understood, or of several ranges); Err when the file has none of them.
fn range(value: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((from, to)) = value.trim().strip_prefix("bytes=").and_then(|r| r.split_once('-')) else {
        return Ok(None);
    };
    match (from.trim().parse::<u64>(), to.trim().parse::<u64>()) {
        (Ok(from), _) if from >= size => Err(()),
        (Ok(from), Ok(to)) if to >= from => Ok(Some((from, to.min(size - 1)))),
        (Ok(from), Err(_)) if to.trim().is_empty() => Ok(Some((from, size - 1))),
        (Err(_), Ok(last)) if from.trim().is_empty() => {
            if last == 0 || size == 0 {
                Err(())
            } else {
                Ok(Some((size - last.min(size), size - 1)))
            }
        }
        _ => Ok(None),
    }
}

/// GET /media/<machine>/<session>?path=…[&download=1]: a file Claude sent in the session, whole or the range asked for,
/// read from gasho-daemon part by part, which reads only those the session's conversation sent (Gasho.Hub's
/// go/internal/media).
async fn media(direct: Arc<Direct>, req: Request<()>) -> Answer {
    let path = req.uri().path();
    let rest: Vec<&str> = path["/media/".len()..].split('/').collect();
    let [machine, session] = rest[..] else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let (Some(machine), Some(session)) = (unescaped(machine), unescaped(session)) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let file = query(&req, "path").unwrap_or_default();
    if !Path::new(&file).is_absolute() {
        return plain(StatusCode::BAD_REQUEST, "パスの指定が正しくありません。");
    }
    if !direct.is_machine(&machine) {
        return plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "この working server はオフラインです。",
        );
    }
    let download = query(&req, "download").is_some_and(|d| d != "0");
    // What the file is now: the answer, and every part sent, is of that version of it.
    let now = match read(&direct, &session, &file, 0, 0).await {
        Ok(p) => p,
        Err((status, e)) => return plain(status, &e),
    };
    let size = now.size;
    let etag = format!("\"{size:x}-{:x}\"", now.mtime);
    let header_of = |name: header::HeaderName| req.headers().get(name).and_then(|v| v.to_str().ok());
    let known = header_of(header::IF_NONE_MATCH).is_some_and(|v| {
        v.split(',')
            .any(|t| t.trim() == "*" || t.trim().trim_start_matches("W/") == etag)
    });
    let wanted = header_of(header::RANGE).filter(|_| header_of(header::IF_RANGE).is_none_or(|v| v == etag));
    let part = match wanted.map_or(Ok(None), |v| range(v, size)) {
        Ok(part) => part,
        Err(()) => {
            let mut res = plain(StatusCode::RANGE_NOT_SATISFIABLE, "range not satisfiable");
            put(&mut res, header::CONTENT_RANGE, &format!("bytes */{size}"));
            return res;
        }
    };
    let (start, end) = part.map_or((0, size), |(from, to)| (from, to + 1));
    let mut res = if known || req.method() == Method::HEAD || start == end {
        Response::new(full(""))
    } else {
        let version = (size, now.mtime);
        Response::new(parts(direct, session, file.clone(), (start, end), version))
    };
    *res.status_mut() = match part {
        _ if known => StatusCode::NOT_MODIFIED,
        Some(_) => StatusCode::PARTIAL_CONTENT,
        None => StatusCode::OK,
    };
    put(&mut res, header::ETAG, &etag);
    // The file can change under the same path (Claude sends it again): it is asked for each time, by its ETag.
    put(&mut res, header::CACHE_CONTROL, "private, no-cache");
    if known {
        return res;
    }
    let shown = !download && (now.mime.starts_with("image/") || now.mime.starts_with("video/"));
    let kind = if download {
        "application/octet-stream"
    } else {
        now.mime.as_str()
    };
    put(&mut res, header::CONTENT_TYPE, kind);
    put(&mut res, header::ACCEPT_RANGES, "bytes");
    put(&mut res, header::CONTENT_LENGTH, &(end - start).to_string());
    put(&mut res, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Some((from, to)) = part {
        put(&mut res, header::CONTENT_RANGE, &format!("bytes {from}-{to}/{size}"));
    }
    let name = Path::new(&file).file_name().unwrap_or_default().to_string_lossy();
    let name: String = url::form_urlencoded::byte_serialize(name.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    let disposition = if shown { "inline" } else { "attachment" };
    put(
        &mut res,
        header::CONTENT_DISPOSITION,
        &format!("{disposition}; filename*=UTF-8''{name}"),
    );
    res
}

fn put(res: &mut Answer, name: header::HeaderName, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        res.headers_mut().insert(name, v);
    }
}

/// The bytes of a file from `start` to before `end`, each part read once the one before is taken. Cut off when the file
/// is no longer of this `version` (size and time): the screen must not get parts of two.
fn parts(direct: Arc<Direct>, session: String, file: String, (start, end): (u64, u64), version: (u64, i64)) -> Body {
    let bytes = stream::unfold(Some(start), move |at| {
        let (direct, session, file) = (direct.clone(), session.clone(), file.clone());
        async move {
            let at = at.filter(|at| *at < end)?;
            let want = MEDIA_PART.min(end - at);
            match read(&direct, &session, &file, at, want).await {
                Ok(p) if (p.size, p.mtime) == version && p.bytes.len() as u64 == want => {
                    Some((Ok(Frame::data(p.bytes)), Some(at + want)))
                }
                _ => Some((Err(std::io::Error::other("the file changed, or cannot be read")), None)),
            }
        }
    });
    StreamBody::new(bytes).boxed_unsync()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_of_the_bytes_the_file_has() {
        assert_eq!(range("bytes=0-", 10), Ok(Some((0, 9))));
        assert_eq!(range("bytes=2-4", 10), Ok(Some((2, 4))));
        assert_eq!(range("bytes=2-40", 10), Ok(Some((2, 9))));
        assert_eq!(range("bytes=-3", 10), Ok(Some((7, 9))));
        assert_eq!(range("bytes=10-", 10), Err(()));
        assert_eq!(range("bytes=-0", 10), Err(()));
        assert_eq!(range("bytes=0-1,4-5", 10), Ok(None));
        assert_eq!(range("lines=0-1", 10), Ok(None));
    }

    #[test]
    fn a_part_of_a_path_is_read_as_it_was_written() {
        assert_eq!(unescaped("a%20b+c").as_deref(), Some("a b+c"));
        assert_eq!(unescaped("%E8%A1%A8").as_deref(), Some("表"));
        assert_eq!(unescaped("%ff"), None);
    }
}
