//! Feedback from the main window.
//!
//! No webhook is compiled in: anything inside a distributed exe can be extracted, so a shared
//! webhook in a release would be public. Instead the endpoint is read at send time, on this PC
//! only, from the `LOCKIN_FEEDBACK_WEBHOOK` environment variable or the first line of
//! `feedback-webhook.txt` in the data folder (`%APPDATA%\LockIn`). With one set, the form posts to
//! it (a Discord webhook) over WinHTTP; without one, the form offers a prefilled GitHub issue and a
//! copy of the message with diagnostics. The address itself is never shown, logged or returned in
//! an error.

use serde_json::json;
use std::sync::Mutex;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

/// Runtime-only endpoint file in the data folder.
pub const ENDPOINT_FILE: &str = "feedback-webhook.txt";
const ENDPOINT_ENV: &str = "LOCKIN_FEEDBACK_WEBHOOK";

/// Longest message accepted (Discord's embed description limit is 4096).
pub const MAX_LEN: usize = 3500;

/// Last send for the dashboard: a counter (one per send) and its outcome; `None` while sending.
static STATUS: Mutex<(u32, Option<Result<(), String>>)> = Mutex::new((0, None));

pub fn status() -> (u32, Option<Result<(), String>>) {
    STATUS.lock().unwrap().clone()
}

/// A usable endpoint: `https://` with a host and a path, nothing else on the line.
fn parse_endpoint(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim();
    let rest = line.strip_prefix("https://")?;
    let slash = rest.find('/')?;
    (slash > 0 && rest.len() > slash + 1 && !line.chars().any(char::is_whitespace)).then(|| line.to_string())
}

/// The endpoint configured on this PC, read now (environment first, then the data-folder file).
fn endpoint() -> Option<String> {
    if let Some(url) = std::env::var(ENDPOINT_ENV).ok().as_deref().and_then(parse_endpoint) {
        return Some(url);
    }
    std::fs::read_to_string(crate::config::data_dir().join(ENDPOINT_FILE)).ok().as_deref().and_then(parse_endpoint)
}

/// Whether this PC has a feedback endpoint set up (the form sends directly).
pub fn configured() -> bool {
    endpoint().is_some()
}

/// Version and system facts for a bug report; nothing personal (no paths, keys or site lists).
pub fn diagnostics(s: &crate::config::Settings) -> String {
    let os = std::env::var("OS").unwrap_or_default();
    format!(
        "LockIn {} on {} ({})\ncamera {} · positions {} · screen checks {} · fold {} · theme {:?}",
        env!("CARGO_PKG_VERSION"),
        if os.is_empty() { "Windows".to_string() } else { os },
        std::env::consts::ARCH,
        if s.camera_enabled { "on" } else { "off" },
        s.calibrations.len(),
        if s.screen_enabled { "on" } else { "off" },
        if s.pill_fold { "on" } else { "off" },
        s.pill_theme,
    )
}

/// New GitHub issue in the browser, prefilled with the message and diagnostics (the user reviews
/// and submits it there; nothing is sent by LockIn).
pub fn issue_url(message: &str, diagnostics: &str) -> String {
    let body: String = format!("{}\n\n---\n{diagnostics}", message.trim()).chars().take(1800).collect();
    let title: String = message.trim().lines().next().unwrap_or("Feedback").chars().take(80).collect();
    format!("{}/issues/new?title={}&body={}", env!("CARGO_PKG_REPOSITORY"), encode(&title), encode(&body))
}

/// Percent-encoding for a URL query value.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Post in the background; `done` runs when the outcome is in `status()`.
pub fn send(message: &str, contact: &str, done: impl FnOnce() + Send + 'static) {
    let message: String = message.trim().chars().take(MAX_LEN).collect();
    if message.is_empty() {
        return;
    }
    let Some(url) = endpoint() else {
        let mut s = STATUS.lock().unwrap();
        *s = (s.0.wrapping_add(1), Some(Err("Feedback isn't set up on this PC. Open it as a GitHub issue instead.".into())));
        drop(s);
        done();
        return;
    };
    let contact: String = contact.trim().chars().take(200).collect();
    {
        let mut s = STATUS.lock().unwrap();
        *s = (s.0.wrapping_add(1), None);
    }
    let mut fields = vec![json!({ "name": "Version", "value": env!("CARGO_PKG_VERSION"), "inline": true })];
    if !contact.is_empty() {
        fields.push(json!({ "name": "Contact", "value": contact, "inline": true }));
    }
    let body = json!({
        "username": "LockIn feedback",
        // Text from users must never ping anyone.
        "allowed_mentions": { "parse": [] },
        "embeds": [{ "title": "Feedback", "description": message, "color": 0x8CC7A5, "fields": fields }],
    })
    .to_string();
    std::thread::Builder::new()
        .name("feedback".into())
        .spawn(move || {
            let result = post_json(&url, &body);
            STATUS.lock().unwrap().1 = Some(result);
            done();
        })
        .expect("spawn feedback thread");
}

/// Handles closed on drop.
struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a handle this module opened and has not closed.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn post_json(url: &str, body: &str) -> Result<(), String> {
    let rest = url.strip_prefix("https://").ok_or("The feedback address is not https")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    // Errors name the step only, never the address.
    let failed = |what: &str| format!("Could not reach the feedback service ({what}). Check your connection.");
    // SAFETY: plain WinHTTP calls; every pointer outlives the call that uses it.
    unsafe {
        let session = Handle(WinHttpOpen(&HSTRING::from("LockIn"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(failed("session"));
        }
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 15_000);
        let connect = Handle(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if connect.0.is_null() {
            return Err(failed("connect"));
        }
        let request = Handle(WinHttpOpenRequest(connect.0, &HSTRING::from("POST"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if request.0.is_null() {
            return Err(failed("request"));
        }
        let headers: Vec<u16> = "Content-Type: application/json\r\n".encode_utf16().collect();
        let len = body.len() as u32;
        WinHttpSendRequest(request.0, Some(&headers), Some(body.as_ptr().cast()), len, len, 0).map_err(|_| failed("send"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|_| failed("response"))?;
        let mut code = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some((&mut code as *mut u32).cast()), &mut size, std::ptr::null_mut())
            .map_err(|_| failed("status"))?;
        match code {
            200..=299 => Ok(()),
            429 => Err("Too much feedback at once. Try again in a minute.".into()),
            _ => Err(format!("The feedback service refused the message (HTTP {code}).")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_needs_one_https_line_with_a_path() {
        assert_eq!(parse_endpoint("https://example.com/api/x\n"), Some("https://example.com/api/x".into()));
        assert_eq!(parse_endpoint("  https://example.com/a/b  \nsecond"), Some("https://example.com/a/b".into()));
        assert_eq!(parse_endpoint("http://example.com/a"), None);
        assert_eq!(parse_endpoint("https://example.com"), None);
        assert_eq!(parse_endpoint("https://example.com/"), None);
        assert_eq!(parse_endpoint(""), None);
    }

    #[test]
    fn issue_link_carries_the_message_encoded() {
        let url = issue_url("Ball froze & stuck?\nmore", "LockIn 0.1.2");
        assert!(url.starts_with(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues/new?title=Ball%20froze%20%26%20stuck%3F&body=")));
        assert!(!url[url.find("body=").unwrap()..].contains(' '));
    }
}
