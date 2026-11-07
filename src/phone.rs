//! Phone link: a small HTTP endpoint on the local network for phone automations (iOS Shortcuts,
//! MacroDroid, Tasker). When a distracting app opens, the phone asks `/phone?app=…&key=…`. During
//! a focus block LockIn answers `block` and counts it like a blocked site (the automation then
//! sends the phone to its home screen); otherwise it answers `ok`. `/status` reports the timer as
//! JSON, and `/` is a setup page the phone opens from the QR code in Settings. Every request needs
//! the pairing key; nothing leaves the local network.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the server answers with; the app thread keeps it current.
#[derive(Clone, Default)]
pub struct Status {
    /// A focus block is counting down: distracting apps get `block`.
    pub focus: bool,
    /// `focus`, `short_break` or `long_break`.
    pub phase: &'static str,
    pub remaining_secs: f64,
    pub running: bool,
}

#[derive(Default)]
pub struct Shared {
    pub status: Mutex<Status>,
    pub key: Mutex<String>,
}

/// A request the app acts on.
pub enum Event {
    /// This app opened on the phone during focus (the phone was told `block`).
    Opened(String),
}

/// The listening server; dropping it stops it and frees the port.
pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Connections served at once; more are closed straight away.
const MAX_CONNECTIONS: usize = 8;
/// A request must arrive whole within this long, however slowly it trickles in.
const REQUEST_DEADLINE: Duration = Duration::from_secs(5);

/// Reads from a connection until `until`, across however many reads.
struct Deadline<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        (&*self.stream).read(buf)
    }
}

/// Counts a connection being served until dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn serve(stream: TcpStream, shared: &Shared, tx: &Sender<Event>, wake: &dyn Fn()) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let reply = match read_request(&mut Deadline { stream: &stream, until: Instant::now() + REQUEST_DEADLINE }) {
        Some(req) => handle(&req, shared, tx, wake),
        None => Reply::text(400, "bad request"),
    };
    let _ = (&stream).write_all(&reply.bytes());
}

impl Server {
    /// Listen on every interface (the phone is on the Wi-Fi; Windows Firewall asks once). Each
    /// connection gets its own short-lived thread, so a slow client neither holds up the others
    /// nor the shutdown.
    pub fn start(port: u16, shared: Arc<Shared>, tx: Sender<Event>, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Server, String> {
        Self::listen(Ipv4Addr::UNSPECIFIED, port, shared, tx, wake)
    }

    /// `start` on one address; port 0 picks a free one.
    fn listen(ip: Ipv4Addr, port: u16, shared: Arc<Shared>, tx: Sender<Event>, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Server, String> {
        let listener = TcpListener::bind((ip, port)).map_err(|e| format!("Port {port} is unavailable ({e}); pick another."))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let busy = Arc::new(AtomicUsize::new(0));
        let thread = std::thread::Builder::new()
            .name("phone-link".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = conn else { continue };
                    if busy.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                        busy.fetch_sub(1, Ordering::Relaxed);
                        continue;
                    }
                    let slot = Slot(busy.clone());
                    let (shared, tx, wake) = (shared.clone(), tx.clone(), wake.clone());
                    // A failed spawn drops the closure, and with it the slot and the connection.
                    let _ = std::thread::Builder::new().name("phone-link-request".into()).spawn(move || {
                        let _slot = slot;
                        serve(stream, &shared, &tx, &*wake);
                    });
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Server { port, stop, thread: Some(thread) })
    }
}

impl Drop for Server {
    /// Stops accepting and waits for the accept loop only; requests in flight finish on their
    /// own within `REQUEST_DEADLINE`.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the blocking accept so the thread sees the flag.
        let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)), Duration::from_millis(300));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Request {
    method: String,
    path: String,
    host: String,
    params: Vec<(String, String)>,
    header_key: Option<String>,
}

impl Request {
    fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// `%XX` escapes and `+` as space, as in URL queries and form bodies.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() => {
                out.push(hex(b[i + 1]).unwrap_or(0) * 16 + hex(b[i + 2]).unwrap_or(0));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

/// One HTTP/1.1 request: the head (at most 8 KiB) and a body of at most 4 KiB, as a query string,
/// a form, or a JSON object of strings (what Shortcuts' "Get Contents of URL" posts).
fn read_request(s: &mut impl Read) -> Option<Request> {
    const MAX_HEAD: usize = 8192;
    const MAX_BODY: usize = 4096;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
    };
    let head = std::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target) = (first.next()?.to_string(), first.next()?);
    let (mut len, mut host, mut header_key) = (0usize, String::new(), None);
    for line in lines {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => len = v.parse().ok()?,
            "host" => host = v.to_string(),
            "x-lockin-key" => header_key = Some(v.to_string()),
            _ => {}
        }
    }
    if len > MAX_BODY {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut params = parse_form(query);
    let body = String::from_utf8_lossy(&body);
    let body = body.trim();
    if body.starts_with('{') {
        if let Ok(serde_json::Value::Object(o)) = serde_json::from_str(body) {
            params.extend(o.into_iter().filter_map(|(k, v)| v.as_str().map(|v| (k, v.to_string()))));
        }
    } else {
        params.extend(parse_form(body));
    }
    Some(Request { method, path: percent_decode(path), host, params, header_key })
}

struct Reply {
    code: u16,
    mime: &'static str,
    body: String,
}

impl Reply {
    fn text(code: u16, body: &str) -> Reply {
        Reply { code, mime: "text/plain; charset=utf-8", body: body.to_string() }
    }

    fn bytes(&self) -> Vec<u8> {
        let reason = match self.code {
            200 => "OK",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Method Not Allowed",
        };
        format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
            self.code,
            self.mime,
            self.body.len(),
            self.body
        )
        .into_bytes()
    }
}

/// The app name for the alert: letters, digits, spaces and `.-_'&` only, at most 40 characters.
fn clean_app(name: Option<&str>) -> String {
    let name: String = name.unwrap_or_default().chars().filter(|c| c.is_alphanumeric() || " .-_'&".contains(*c)).take(40).collect();
    let name = name.trim();
    if name.is_empty() { "An app".to_string() } else { name.to_string() }
}

fn handle(req: &Request, shared: &Shared, tx: &Sender<Event>, wake: &dyn Fn()) -> Reply {
    if req.method != "GET" && req.method != "POST" {
        return Reply::text(405, "use GET or POST");
    }
    let key = shared.key.lock().map(|k| k.clone()).unwrap_or_default();
    let given = req.param("key").or(req.header_key.as_deref());
    if key.is_empty() || given != Some(key.as_str()) {
        return Reply::text(403, "wrong or missing key");
    }
    let status = shared.status.lock().map(|s| s.clone()).unwrap_or_default();
    match req.path.trim_end_matches('/') {
        "/phone" => {
            if !status.focus {
                return Reply::text(200, "ok");
            }
            let _ = tx.send(Event::Opened(clean_app(req.param("app"))));
            wake();
            Reply::text(200, "block")
        }
        "/status" => Reply {
            code: 200,
            mime: "application/json",
            body: serde_json::json!({
                "focus": status.focus,
                "phase": status.phase,
                "running": status.running,
                "remaining_secs": status.remaining_secs.max(0.0).round(),
            })
            .to_string(),
        },
        "" => Reply { code: 200, mime: "text/html; charset=utf-8", body: setup_page(&format!("http://{}", req.host), &key) },
        _ => Reply::text(404, "not found"),
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The page the QR code opens on the phone: the URLs to paste, with copy buttons, and the steps.
fn setup_page(base: &str, key: &str) -> String {
    let check = html_escape(&format!("{base}/phone?app=Instagram&key={key}"));
    let status = html_escape(&format!("{base}/status?key={key}"));
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>LockIn phone link</title>
<style>body{{font:16px/1.5 -apple-system,system-ui,sans-serif;margin:0 auto;max-width:640px;padding:20px;background:#14171d;color:#e8eaed}}h1{{font-size:22px}}h2{{font-size:17px;margin-top:28px}}input{{width:100%;box-sizing:border-box;padding:10px;border-radius:8px;border:1px solid #3a3f4a;background:#1d2129;color:#e8eaed;font:14px ui-monospace,monospace}}button{{margin:8px 0 4px;padding:9px 16px;border:0;border-radius:999px;background:#e8eaed;color:#14171d;font-weight:600}}li{{margin:6px 0}}code{{background:#1d2129;padding:1px 5px;border-radius:5px}}.muted{{color:#9aa0a6}}</style></head><body>
<h1>LockIn phone link</h1>
<p class="muted">During a focus block this answers <code>block</code> when a distracting app opens on this phone, and LockIn counts it like a blocked site. Otherwise it answers <code>ok</code>. It only works on the same Wi-Fi as the laptop.</p>
<h2>Block check URL</h2>
<input id="check" readonly value="{check}"><button data-copy="check">Copy</button>
<p class="muted">Change <code>Instagram</code> to the app's name; it shows in LockIn's alert.</p>
<h2>iPhone: Shortcuts</h2>
<ol><li>Automation → New Automation → <b>App</b>. Choose the apps (Instagram, TikTok…), tick <b>Is Opened</b>, and pick <b>Run Immediately</b>.</li>
<li>Add <b>Get Contents of URL</b> and paste the URL above.</li>
<li>Add <b>If</b>: <i>Contents of URL</i> <b>is</b> <code>block</code>. Inside it add <b>Show Notification</b> (“Back to work”) and <b>Go to Home Screen</b>.</li></ol>
<h2>Android: MacroDroid</h2>
<ol><li>Trigger: <b>Application Launched</b>, choose the apps.</li>
<li>Action: <b>HTTP Request</b>, method GET, the URL above. Save the response body in a string variable, say <code>lockin</code>.</li>
<li>Action: <b>If</b> <code>lockin</code> equals <code>block</code>: <b>Launch Home Screen</b> and a notification.</li></ol>
<p class="muted">POST works too, with <code>app</code> and <code>key</code> as form fields or a JSON body. Laptop off or on another network: the request fails and the app just opens.</p>
<h2>Timer status (JSON)</h2>
<input id="status" readonly value="{status}"><button data-copy="status">Copy</button>
<script>document.querySelectorAll("[data-copy]").forEach(b=>b.onclick=async()=>{{const i=document.getElementById(b.dataset.copy);i.select();try{{await navigator.clipboard.writeText(i.value)}}catch(_){{document.execCommand("copy")}}b.textContent="Copied"}});</script>
</body></html>"#
    )
}

/// This PC's private IPv4 addresses that a phone on the same network could reach: the interface
/// a packet to each probe address would leave by (connecting a UDP socket sends nothing). A VPN
/// usually takes the route to the internet but not the one to the local network, hence several.
pub fn lan_ips() -> Vec<Ipv4Addr> {
    let probes = [Ipv4Addr::new(8, 8, 8, 8), Ipv4Addr::new(192, 168, 0, 1), Ipv4Addr::new(10, 0, 0, 1), Ipv4Addr::new(172, 16, 0, 1)];
    let mut out: Vec<Ipv4Addr> = Vec::new();
    for probe in probes {
        let ip = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .and_then(|s| s.connect((probe, 9)).map(|_| s))
            .and_then(|s| s.local_addr())
            .ok()
            .and_then(|a| match a.ip() {
                std::net::IpAddr::V4(v4) => Some(v4),
                _ => None,
            });
        if let Some(ip) = ip.filter(|ip| ip.is_private() && !out.contains(ip)) {
            out.push(ip);
        }
    }
    out
}

/// A fresh pairing key: 10 characters without look-alikes (about 50 bits), from std's per-process
/// hash keys, which the OS random generator seeds.
pub fn new_key() -> String {
    use std::hash::{BuildHasher, Hasher};
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    let mut x = h.finish();
    (0..10)
        .map(|_| {
            let c = ALPHABET[(x % ALPHABET.len() as u64) as usize];
            x /= ALPHABET.len() as u64;
            c as char
        })
        .collect()
}

/// A QR code: the side in modules and each module, row by row (`true` = dark).
pub type QrModules = (usize, Vec<bool>);

/// The setup page's URL as a QR code for the phone's camera; the main window paints it.
pub fn qr_modules(url: &str) -> Option<QrModules> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    Some((code.width(), dark))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn request(raw: &str) -> Request {
        read_request(&mut raw.as_bytes()).expect("parses")
    }

    fn shared(focus: bool) -> Shared {
        let s = Shared::default();
        *s.key.lock().unwrap() = "k3y".into();
        s.status.lock().unwrap().focus = focus;
        s
    }

    #[test]
    fn query_form_and_json_bodies_all_carry_the_app_and_key() {
        let get = request("GET /phone?app=Insta%20gram&key=k3y HTTP/1.1\r\nHost: 192.168.1.5:8787\r\n\r\n");
        assert_eq!((get.method.as_str(), get.path.as_str(), get.param("app"), get.host.as_str()), ("GET", "/phone", Some("Insta gram"), "192.168.1.5:8787"));
        let form = request("POST /phone HTTP/1.1\r\nContent-Length: 20\r\n\r\napp=TikTok&key=k3y\r\n");
        assert_eq!((form.param("app"), form.param("key")), (Some("TikTok"), Some("k3y")));
        let body = r#"{"app":"YouTube","key":"k3y"}"#;
        let json = request(&format!("POST /phone HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        assert_eq!((json.param("app"), json.param("key")), (Some("YouTube"), Some("k3y")));
        let header = request("GET /status HTTP/1.1\r\nX-LockIn-Key: k3y\r\n\r\n");
        assert_eq!(header.header_key.as_deref(), Some("k3y"));
        assert!(read_request(&mut "GET / HTTP/1.1\r\nContent-Length: 99999\r\n\r\n".as_bytes()).is_none());
    }

    #[test]
    fn blocks_only_during_focus_and_only_with_the_key() {
        let (tx, rx) = channel();
        let ask = |s: &Shared, raw: &str| {
            let r = handle(&request(raw), s, &tx, &|| {});
            (r.code, r.body)
        };
        let focus = shared(true);
        assert_eq!(ask(&focus, "GET /phone?app=TikTok&key=k3y HTTP/1.1\r\n\r\n"), (200, "block".into()));
        assert!(matches!(rx.try_recv(), Ok(Event::Opened(app)) if app == "TikTok"));
        assert_eq!(ask(&focus, "GET /phone?app=TikTok&key=nope HTTP/1.1\r\n\r\n").0, 403);
        assert_eq!(ask(&focus, "GET /phone?app=TikTok HTTP/1.1\r\n\r\n").0, 403);
        assert!(rx.try_recv().is_err(), "refused requests count nothing");
        let idle = shared(false);
        assert_eq!(ask(&idle, "POST /phone?key=k3y HTTP/1.1\r\n\r\n"), (200, "ok".into()));
        assert!(rx.try_recv().is_err());
        assert!(ask(&idle, "GET /status?key=k3y HTTP/1.1\r\n\r\n").1.contains("\"focus\":false"));
        // No key set yet: nothing is accepted.
        let unset = Shared::default();
        assert_eq!(ask(&unset, "GET /phone?key= HTTP/1.1\r\n\r\n").0, 403);
    }

    #[test]
    fn app_names_are_trimmed_to_plain_text() {
        assert_eq!(clean_app(Some("  <b>Insta</b>gram  ")), "bInstabgram");
        assert_eq!(clean_app(Some("")), "An app");
        assert_eq!(clean_app(None), "An app");
        assert_eq!(clean_app(Some(&"x".repeat(80))).len(), 40);
    }

    #[test]
    fn keys_are_fresh_and_readable() {
        let (a, b) = (new_key(), new_key());
        assert_eq!(a.len(), 10);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) && !a.contains(['l', 'o', '0', '1', 'i']));
    }

    #[test]
    fn a_slow_client_blocks_neither_other_requests_nor_the_shutdown() {
        let shared = Arc::new(shared(false));
        let (tx, _rx) = channel();
        let server = Server::listen(Ipv4Addr::LOCALHOST, 0, shared, tx, Arc::new(|| {})).unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, server.port));
        // Trickles a byte and then nothing: never a whole request.
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.write_all(b"G").unwrap();
        let mut quick = TcpStream::connect(addr).unwrap();
        quick.write_all(b"GET /phone?key=k3y HTTP/1.1\r\n\r\n").unwrap();
        quick.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut reply = String::new();
        quick.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200") && reply.ends_with("\r\n\r\nok"), "{reply}");
        let t = Instant::now();
        drop(server);
        assert!(t.elapsed() < Duration::from_secs(1), "shutdown took {:?}", t.elapsed());
        drop(slow);
    }
}
