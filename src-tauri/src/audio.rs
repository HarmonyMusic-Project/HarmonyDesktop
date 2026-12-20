//! Plays audio straight from YouTube, from the user's own connection, with the Harmony streaming server as backup.
//! The web app asks for songs at `<AUDIO_BASE>/stream/<id>.m4a` (the base comes from `window.api.audioBase`), and this
//! module answers those requests. The YouTube part mirrors StreamingService/src/util/resolveStream.ts, so keep the two in step.
//!
//! A custom scheme answers with a whole body at a time, so a ranged request is answered with one piece (a few MB) of
//! the range, and the player asks for the next piece: valid for any HTTP range, and it starts playing at once.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tauri::{
    http::{header, response::Builder, Method, Request, Response, StatusCode},
    Url,
};
use tokio::sync::OnceCell;

/// Where the page finds the scheme. Windows has no custom schemes of its own: wry serves them on a `.localhost` host.
#[cfg(windows)]
pub const BASE: &str = "http://harmony-audio.localhost";
#[cfg(not(windows))]
pub const BASE: &str = "harmony-audio://localhost";

/// Where the page finds the songs. Linux has its own address (see `start_local_server`), the others use `BASE`.
pub fn base() -> String {
    #[cfg(target_os = "linux")]
    {
        LOCAL_BASE.get().cloned().unwrap_or_else(|| SERVER.to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        BASE.to_owned()
    }
}
pub const SCHEME: &str = "harmony-audio";

pub const SERVER: &str = "https://harmony-streaming.tnfangel.com";
const API: &str = "https://music.youtube.com/youtubei/v1";
/// AAC (140) first, Opus only as a last resort.
const PREFERRED_ITAGS: [u64; 5] = [140, 251, 250, 249, 139];
/// A slow answer from YouTube must not hold playback back for longer than the server would take.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(8);
const FETCH_TIMEOUT: Duration = Duration::from_secs(40);
const MAX_CACHED: usize = 200;
/// The most of a range answered at once. YouTube serves a short piece at full speed, but an open-ended request at playback speed.
const CHUNK: u64 = 2 * 1024 * 1024;

struct Client {
    name: &'static str,
    id: &'static str,
    origin: &'static str,
    user_agent: &'static str,
    context: &'static [(&'static str, &'static str)],
}

impl Client {
    fn version(&self) -> &'static str {
        self.context.iter().find(|(key, _)| *key == "clientVersion").map_or("", |(_, value)| value)
    }
}

// Clients that are handed plain URLs. YouTube tends to break one at a time, so they are tried in order.
static CLIENTS: [Client; 2] = [
    Client {
        name: "IOS_PRODUCER",
        id: "92",
        origin: "https://www.youtube.com",
        user_agent: "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        context: &[
            ("clientVersion", "0.147.945"),
            ("deviceMake", "Apple"),
            ("deviceModel", "iPhone16,2"),
            ("osName", "iPhone"),
            ("osVersion", "18.3.2.22D82"),
        ],
    },
    Client {
        name: "VISIONOS",
        id: "101",
        origin: "https://music.youtube.com",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
        context: &[
            ("clientVersion", "1.02"),
            ("deviceMake", "Apple"),
            ("deviceModel", "RealityDevice17,1"),
            ("osName", "visionOS"),
            ("osVersion", "26.5.23O471"),
        ],
    },
];

#[derive(Clone)]
struct Stream {
    url: String,
    client: &'static Client,
    expires_at: Instant,
}

static CACHE: Mutex<Option<HashMap<String, Stream>>> = Mutex::new(None);
static VISITOR: OnceCell<String> = OnceCell::const_new();
static HTTP: OnceLock<reqwest::Client> = OnceLock::new();

fn http() -> &'static reqwest::Client {
    HTTP.get_or_init(|| {
        reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build().expect("http client")
    })
}

fn cache<T>(f: impl FnOnce(&mut HashMap<String, Stream>) -> T) -> T {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

type Failure = String;

async fn post_json(url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value, Failure> {
    let mut request = http().post(url).timeout(RESOLVE_TIMEOUT).json(body);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("{url} returned {}", response.status()));
    }
    response.json().await.map_err(|e| e.to_string())
}

async fn visitor_data() -> Result<&'static String, Failure> {
    VISITOR
        .get_or_try_init(|| async {
            let body = json!({
                "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": "1.20251201.01.00" } },
                "browseId": "FEmusic_home",
            });
            let json = post_json(&format!("{API}/browse?prettyPrint=false"), &[], &body).await?;
            Ok(json["responseContext"]["visitorData"].as_str().unwrap_or_default().to_owned())
        })
        .await
}

async fn ask(client: &'static Client, video_id: &str) -> Result<Stream, Failure> {
    let visitor = visitor_data().await?;
    let mut context = json!({
        "clientName": client.name,
        "userAgent": client.user_agent,
        "hl": "en",
        "visitorData": visitor,
    });
    for (key, value) in client.context {
        context[*key] = json!(value);
    }
    let body = json!({
        "context": { "client": context },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let headers = [
        ("user-agent", client.user_agent),
        ("origin", client.origin),
        ("x-goog-visitor-id", visitor.as_str()),
        ("x-youtube-client-name", client.id),
        ("x-youtube-client-version", client.version()),
    ];
    let json = post_json(&format!("{API}/player?prettyPrint=false"), &headers, &body).await?;

    let status = json["playabilityStatus"]["status"].as_str().unwrap_or_default();
    if status != "OK" {
        let reason = json["playabilityStatus"]["reason"].as_str().unwrap_or_default();
        return Err(format!("{}: {status} {reason}", client.name).trim().to_owned());
    }

    let audio: Vec<&Value> = json["streamingData"]["adaptiveFormats"]
        .as_array()
        .map(|formats| {
            formats
                .iter()
                .filter(|f| f["url"].is_string() && f["mimeType"].as_str().is_some_and(|m| m.starts_with("audio/")))
                .collect()
        })
        .unwrap_or_default();
    let format = PREFERRED_ITAGS
        .iter()
        .find_map(|itag| audio.iter().find(|f| f["itag"].as_u64() == Some(*itag)))
        .or_else(|| audio.first())
        .ok_or_else(|| format!("{}: no audio stream", client.name))?;

    let lifetime = match &json["streamingData"]["expiresInSeconds"] {
        Value::String(s) => s.parse::<f64>().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    };
    let lifetime = lifetime.filter(|s| s.is_finite() && *s > 0.0).map_or(Duration::from_secs(3600), |s| Duration::from_secs_f64(s * 0.8));
    Ok(Stream { url: format["url"].as_str().unwrap_or_default().to_owned(), client, expires_at: Instant::now() + lifetime })
}

/// What an upstream answered, whole.
pub struct Upstream {
    pub status: u16,
    pub content_type: Option<String>,
    pub content_range: Option<String>,
    pub body: Vec<u8>,
}

async fn read_upstream(response: reqwest::Response) -> Result<Upstream, Failure> {
    let text = |name| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let (status, content_type, content_range) = (response.status().as_u16(), text("content-type"), text("content-range"));
    let body = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
    Ok(Upstream { status, content_type, content_range, body })
}

/// The audio straight from YouTube, or an error when no client gets a URL that YouTube is willing to serve.
async fn from_youtube(video_id: &str, range: &str) -> Result<Upstream, Failure> {
    let mut errors: Vec<String> = Vec::new();
    let cached = cache(|c| c.get(video_id).filter(|s| s.expires_at > Instant::now()).cloned());
    // The one that worked last time goes first, then each client with a fresh URL.
    let mut attempts: Vec<Result<Stream, &'static Client>> = Vec::new();
    attempts.extend(cached.map(Ok));
    attempts.extend(CLIENTS.iter().map(Err));

    for attempt in attempts {
        let stream = match attempt {
            Ok(stream) => stream,
            Err(client) => match ask(client, video_id).await {
                Ok(stream) => stream,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            },
        };
        let result = http()
            .get(&stream.url)
            .header("user-agent", stream.client.user_agent)
            .header("range", range)
            .timeout(FETCH_TIMEOUT)
            .send()
            .await;
        match result {
            Ok(response) if response.status().is_success() => {
                let upstream = read_upstream(response).await?;
                cache(|c| {
                    c.insert(video_id.to_owned(), stream);
                    if c.len() > MAX_CACHED {
                        if let Some(oldest) = c.iter().min_by_key(|(_, s)| s.expires_at).map(|(id, _)| id.clone()) {
                            c.remove(&oldest);
                        }
                    }
                });
                return Ok(upstream);
            }
            Ok(response) => {
                cache(|c| c.remove(video_id));
                errors.push(format!("{}: stream refused with {}", stream.client.name, response.status()));
            }
            Err(error) => errors.push(error.to_string()),
        }
    }
    Err(errors.join("; "))
}

/// A song, or a piece of it: from YouTube, or from the server when that doesn't work.
pub async fn fetch_upstream(video_id: &str, path_and_query: &str, range: &str) -> Result<Upstream, Failure> {
    match from_youtube(video_id, range).await {
        Ok(upstream) => Ok(upstream),
        Err(error) => {
            log::warn!("Local audio failed for {video_id}, using the server: {error}");
            let response = http()
                .get(format!("{SERVER}{path_and_query}"))
                .header("range", range)
                .timeout(FETCH_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            read_upstream(response).await
        }
    }
}

/// `/stream/<11 characters>.<m4a|mp4|webm>`: the id of the video.
pub fn video_id(path: &str) -> Option<&str> {
    let (id, extension) = path.strip_prefix("/stream/")?.rsplit_once('.')?;
    let valid = id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    (valid && matches!(extension, "m4a" | "mp4" | "webm")).then_some(id)
}

/// Whether a link is one of this module's (or the server's) song addresses: a download.
pub fn is_stream_url(url: &Url) -> bool {
    let ours = url.scheme() == SCHEME
        || url.host_str() == Some("harmony-audio.localhost")
        || (cfg!(target_os = "linux") && url.host_str() == Some("127.0.0.1"));
    (ours || url.as_str().starts_with(&format!("{SERVER}/stream/"))) && url.path().starts_with("/stream/")
}

/// What the page asked for.
#[derive(Debug, PartialEq)]
enum Wanted {
    /// No range: all of it, answered as one.
    Whole,
    /// `bytes=start-` or `bytes=start-end`.
    Range { start: u64, end: Option<u64> },
    /// Anything else (a suffix range), handed on as it is.
    Other(String),
}

fn parse_range(header: Option<&str>) -> Wanted {
    let Some(header) = header else { return Wanted::Whole };
    let parsed = header.strip_prefix("bytes=").and_then(|spec| spec.split_once('-')).and_then(|(from, to)| {
        let start = from.parse().ok()?;
        let end = if to.is_empty() { None } else { Some(to.parse().ok()?) };
        Some(Wanted::Range { start, end })
    });
    parsed.unwrap_or_else(|| Wanted::Other(header.to_owned()))
}

impl Wanted {
    /// The last byte answered: the end asked for, but no more than one piece.
    fn last(&self) -> Option<u64> {
        match self {
            Wanted::Range { start, end } => Some(end.map_or(start + CHUNK - 1, |e| e.min(start + CHUNK - 1))),
            _ => None,
        }
    }

    fn upstream_range(&self) -> String {
        match self {
            // YouTube throttles a download that asks for no range to about playback speed, so always ask for one.
            Wanted::Whole => "bytes=0-".to_owned(),
            Wanted::Range { start, .. } => format!("bytes={start}-{}", self.last().unwrap_or(*start)),
            Wanted::Other(range) => range.clone(),
        }
    }
}

fn base_response(status: u16) -> Builder {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY))
        // The page may read the audio it plays, which its sound wave does.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, "content-range, content-length, accept-ranges")
}

fn plain(status: u16, message: &str) -> Response<Vec<u8>> {
    base_response(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(message.as_bytes().to_vec())
        .expect("response")
}

/// The answer for the page, from what the upstream gave back.
fn answer(wanted: &Wanted, upstream: Upstream) -> Response<Vec<u8>> {
    let Upstream { status, content_type, content_range, mut body } = upstream;
    let mut out_status = status;
    let mut out_range = None;

    if (200..300).contains(&status) {
        match wanted {
            Wanted::Whole => {
                // Asked for the whole file, so answer it as one.
                out_status = 200;
            }
            Wanted::Range { start, .. } => {
                if status == 206 {
                    out_status = 206;
                    out_range = content_range;
                } else {
                    // The upstream ignored the range and sent everything: cut the piece out of it.
                    let total = body.len() as u64;
                    let last = wanted.last().unwrap_or(*start).min(total.saturating_sub(1));
                    if *start >= total {
                        return plain(416, "Range not satisfiable");
                    }
                    body = body[*start as usize..=last as usize].to_vec();
                    out_status = 206;
                    out_range = Some(format!("bytes {start}-{last}/{total}"));
                }
            }
            Wanted::Other(_) => {
                out_range = content_range;
            }
        }
    }

    let mut builder = base_response(out_status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .header(header::CONTENT_TYPE, content_type.unwrap_or_else(|| "audio/mp4".to_owned()));
    if let Some(range) = out_range {
        builder = builder.header(header::CONTENT_RANGE, range);
    }
    builder.body(body).expect("response")
}

#[cfg(target_os = "linux")]
static LOCAL_BASE: OnceLock<String> = OnceLock::new();

/// WebKitGTK can't play media from a custom scheme (it fails with "unable to load media" before asking for anything), but it
/// plays from plain http. So on Linux the same answers are served on a port of this machine only, and the page is pointed there.
/// Must run before the window is made, so the page gets the address.
#[cfg(target_os = "linux")]
pub fn start_local_server() {
    let listener = match std::net::TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => return log::error!("Could not open the local audio port: {error}"),
    };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else { return };
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let _ = LOCAL_BASE.set(format!("http://127.0.0.1:{port}"));
    log::info!("Audio is served on 127.0.0.1:{port}");
    tauri::async_runtime::spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            tauri::async_runtime::spawn(async move {
                if let Err(error) = serve_connection(stream).await {
                    log::debug!("Audio connection: {error}");
                }
            });
        }
    });
}

/// One request, one answer, then the connection closes.
#[cfg(target_os = "linux")]
async fn serve_connection(mut stream: tokio::net::TcpStream) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut head = Vec::new();
    let mut chunk = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await?;
        if read == 0 || head.len() > 16 * 1024 {
            return Ok(());
        }
        head.extend_from_slice(&chunk[..read]);
    }

    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target) = (first.next().unwrap_or_default(), first.next().unwrap_or("/"));
    let range = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("range"))
        .map(|(_, value)| value.trim().to_owned());

    let mut builder = Request::builder().method(method).uri(format!("http://127.0.0.1{target}"));
    if let Some(range) = range {
        builder = builder.header(header::RANGE, range);
    }
    let response = match builder.body(Vec::new()) {
        Ok(request) => respond(request).await,
        Err(_) => plain(400, "Bad request"),
    };

    let (parts, body) = response.into_parts();
    let mut out = format!("HTTP/1.1 {} {}\r\n", parts.status.as_u16(), parts.status.canonical_reason().unwrap_or(""));
    for (name, value) in &parts.headers {
        if let Ok(value) = value.to_str() {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    if !parts.headers.contains_key(header::CONTENT_LENGTH) {
        out.push_str("content-length: 0\r\n");
    }
    out.push_str("connection: close\r\n\r\n");
    stream.write_all(out.as_bytes()).await?;
    if method != "HEAD" {
        stream.write_all(&body).await?;
    }
    stream.shutdown().await
}

/// Answers a request for the scheme.
pub async fn respond(request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() == Method::OPTIONS {
        return base_response(204)
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "range")
            .body(Vec::new())
            .expect("response");
    }

    let uri = request.uri();
    let Some(video_id) = video_id(uri.path()) else { return plain(404, "Not found") };
    let path_and_query = uri.path_and_query().map_or(uri.path(), |p| p.as_str());
    let wanted = parse_range(request.headers().get(header::RANGE).and_then(|v| v.to_str().ok()));

    match fetch_upstream(video_id, path_and_query, &wanted.upstream_range()).await {
        Ok(upstream) => answer(&wanted, upstream),
        Err(error) => {
            log::error!("{video_id}: {error}");
            plain(502, &format!("Could not get the song: {error}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_read() {
        assert_eq!(parse_range(None), Wanted::Whole);
        assert_eq!(parse_range(Some("bytes=0-")), Wanted::Range { start: 0, end: None });
        assert_eq!(parse_range(Some("bytes=10-20")), Wanted::Range { start: 10, end: Some(20) });
        assert_eq!(parse_range(Some("bytes=-500")), Wanted::Other("bytes=-500".into()));
        assert_eq!(parse_range(Some("bytes=0-1,5-9")), Wanted::Other("bytes=0-1,5-9".into()));
    }

    #[test]
    fn open_ended_ranges_are_cut_to_one_piece() {
        assert_eq!(parse_range(Some("bytes=0-")).upstream_range(), format!("bytes=0-{}", CHUNK - 1));
        assert_eq!(parse_range(Some("bytes=100-199")).upstream_range(), "bytes=100-199");
        assert_eq!(parse_range(None).upstream_range(), "bytes=0-");
    }

    fn up(status: u16, range: Option<&str>, len: usize) -> Upstream {
        Upstream { status, content_type: Some("audio/mp4".into()), content_range: range.map(str::to_owned), body: vec![7; len] }
    }

    #[test]
    fn a_whole_request_is_answered_with_200_and_a_length() {
        let r = answer(&Wanted::Whole, up(206, Some("bytes 0-9/10"), 10));
        assert_eq!(r.status(), 200);
        assert!(r.headers().get("content-range").is_none());
        assert_eq!(r.headers()["content-length"], "10");
        assert_eq!(r.headers()["access-control-allow-origin"], "*");
    }

    #[test]
    fn a_ranged_request_keeps_its_range_and_gets_a_length() {
        let r = answer(&Parse(Some("bytes=5-")), up(206, Some("bytes 5-9/10"), 5));
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers()["content-range"], "bytes 5-9/10");
        assert_eq!(r.headers()["content-length"], "5");
    }

    #[test]
    fn an_upstream_that_ignores_the_range_is_cut() {
        let r = answer(&Parse(Some("bytes=2-4")), up(200, None, 10));
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers()["content-range"], "bytes 2-4/10");
        assert_eq!(r.body().len(), 3);
        assert_eq!(answer(&Parse(Some("bytes=50-")), up(200, None, 10)).status(), 416);
    }

    #[test]
    fn failures_pass_through() {
        assert_eq!(answer(&Wanted::Whole, up(404, None, 0)).status(), 404);
    }

    #[test]
    fn ids_and_addresses() {
        assert_eq!(video_id("/stream/dQw4w9WgXcQ.m4a"), Some("dQw4w9WgXcQ"));
        assert_eq!(video_id("/stream/short.m4a"), None);
        assert_eq!(video_id("/video/dQw4w9WgXcQ"), None);
        assert!(is_stream_url(&Url::parse("http://harmony-audio.localhost/stream/dQw4w9WgXcQ.m4a?dl=1").unwrap()));
        assert!(is_stream_url(&Url::parse("harmony-audio://localhost/stream/dQw4w9WgXcQ.m4a").unwrap()));
        assert!(is_stream_url(&Url::parse("https://harmony-streaming.tnfangel.com/stream/dQw4w9WgXcQ.m4a").unwrap()));
        assert!(!is_stream_url(&Url::parse("https://evil.example/stream/dQw4w9WgXcQ.m4a").unwrap()));
    }

    #[allow(non_snake_case)]
    fn Parse(header: Option<&str>) -> Wanted {
        parse_range(header)
    }
}
