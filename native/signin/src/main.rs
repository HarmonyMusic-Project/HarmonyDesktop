//! Signing in to YouTube Music with Google, in a window that is the system's own browser engine (WebView2 on Windows,
//! WebKitGTK on Linux), which Google accepts (it turns away sign-ins inside an app's embedded Chromium). The window may only visit the sign-in chain.
//! Once it reaches YouTube Music signed in, the session's cookies are printed to stdout as JSON and the helper exits
//! with 0. Closing the window without signing in exits with 1 and prints nothing.
//!
//! The sign-in is private: nothing is kept on disk, so what leaves this process is only what is printed.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{io::Write, process::exit};

use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use url::Url;
use wry::{NewWindowResponse, PageLoadEvent, WebViewBuilder};
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
#[cfg(target_os = "linux")]
use {tao::platform::unix::WindowExtUnix, wry::WebViewBuilderExtUnix};

const START_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&passive=true\
    &continue=https%3A%2F%2Fmusic.youtube.com%2F";
const MUSIC_URL: &str = "https://music.youtube.com/";
const MUSIC_HOST: &str = "music.youtube.com";
/// A signed-in session has one of these.
const SESSION_COOKIES: &[&str] = &["SAPISID", "__Secure-3PAPISID"];
/// Sign-in and cookie consent hosts, allowed on any path.
const SIGN_IN_HOSTS: &[&str] = &[
    "accounts.youtube.com",
    "consent.google.com",
    "consent.youtube.com",
    "gds.google.com",
];
/// Turns off Device Bound Session Credentials, which would tie the session to this window so that Google ends the app's
/// copy of it. The runtime ignores names it lacks, so each variant is listed.
const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,\
    DeviceBoundSessions,DeviceBoundSessionsForRestrictedSites,EnableBoundSessionCredentials";

/// accounts.google.com and its regional twins (accounts.google.co.uk, accounts.google.de, accounts.google.com.br…).
fn is_google_accounts_host(host: &str) -> bool {
    let Some(tld) = host.strip_prefix("accounts.google.") else {
        return false;
    };
    let letters = |s: &str, from: usize, to: usize| {
        (from..=to).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase())
    };
    match tld.split_once('.') {
        // co.uk, com.br, com.mx…
        Some(("co", rest)) => letters(rest, 2, 2),
        Some(("com", rest)) => letters(rest, 2, 3),
        Some(_) => false,
        None => tld == "com" || letters(tld, 2, 3),
    }
}

/// Pages the sign-in window may show.
fn is_allowed(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    match url.host_str() {
        Some(MUSIC_HOST) => true,
        // Sign-in hands over to YouTube Music through this one page.
        Some("www.youtube.com") => url.path() == "/signin",
        Some(host) => SIGN_IN_HOSTS.contains(&host) || is_google_accounts_host(host),
        None => false,
    }
}

fn on_navigation(url: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| is_allowed(&parsed))
}

/// The cookies of a signed-in YouTube Music page as JSON, or None while it isn't signed in.
fn session_json(webview: &wry::WebView) -> Option<String> {
    if !webview.url().ok()?.starts_with(MUSIC_URL) {
        return None;
    }
    let cookies = webview.cookies_for_url(MUSIC_URL).ok()?;
    if !cookies.iter().any(|c| SESSION_COOKIES.contains(&c.name())) {
        return None;
    }
    let list: Vec<serde_json::Value> = cookies
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name(),
                "value": c.value(),
                "domain": c.domain().unwrap_or(MUSIC_HOST),
                "path": c.path().unwrap_or("/"),
                "expires": c.expires_datetime().map_or(-1, |t| t.unix_timestamp()),
                "httpOnly": c.http_only().unwrap_or(false),
                "secure": c.secure().unwrap_or(true),
                "sameSite": c.same_site().map(|s| format!("{s:?}")),
            })
        })
        .collect();
    serde_json::to_string(&list).ok()
}

enum Signal {
    PageLoaded,
}

fn main() {
    let event_loop = EventLoopBuilder::<Signal>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Sign in with Google")
        .with_inner_size(LogicalSize::new(520.0, 740.0))
        .build(&event_loop)
        .unwrap_or_else(|_| exit(2));

    let builder = WebViewBuilder::new()
        .with_url(START_URL)
        // Nothing is kept on disk: what the page stores goes when the window does.
        .with_incognito(true)
        .with_navigation_handler(|url: String| on_navigation(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = proxy.send_event(Signal::PageLoaded);
            }
        });
    #[cfg(windows)]
    let builder = builder.with_additional_browser_args(BROWSER_ARGS);
    // On Linux the page goes in the window's GTK box, which works under both X11 and Wayland.
    #[cfg(target_os = "linux")]
    let webview = builder
        .build_gtk(window.default_vbox().unwrap_or_else(|| exit(3)))
        .unwrap_or_else(|_| exit(3));
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window).unwrap_or_else(|_| exit(3));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Signal::PageLoaded) => {
                if let Some(json) = session_json(&webview) {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(json.as_bytes());
                    let _ = out.flush();
                    exit(0);
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => exit(1),
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(url: &str) -> bool {
        is_allowed(&Url::parse(url).unwrap())
    }

    #[test]
    fn allows_the_sign_in_chain() {
        assert!(allowed("https://accounts.google.com/v3/signin/identifier"));
        assert!(allowed("https://accounts.google.co.uk/accounts/SetSID"));
        assert!(allowed("https://accounts.google.de/accounts/SetSID"));
        assert!(allowed("https://accounts.google.com.br/x"));
        assert!(allowed("https://accounts.youtube.com/accounts/SetSID"));
        assert!(allowed("https://consent.youtube.com/m?continue=x"));
        assert!(allowed("https://www.youtube.com/signin?action_handle_signin=true"));
        assert!(allowed("https://music.youtube.com/"));
    }

    #[test]
    fn blocks_lookalikes_and_everything_else() {
        assert!(!allowed("https://accounts.google.evil.com/accounts/SetSID"));
        assert!(!allowed("https://accounts.google.co.uk.evil.com/"));
        assert!(!allowed("https://accounts.google/"));
        assert!(!allowed("https://myaccounts.google.com/"));
        assert!(!allowed("https://accounts.evil.com/"));
        assert!(!allowed("https://music.youtube.com.evil.com/"));
        assert!(!allowed("http://accounts.google.com/"), "plain HTTP");
        assert!(!allowed("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!allowed("https://www.youtube.com/signin/extra"));
        assert!(!allowed("https://support.google.com/accounts"));
        assert!(!allowed("file:///C:/Windows/System32/calc.exe"));
        assert!(!on_navigation("javascript:alert(1)"));
        assert!(!on_navigation("not a url"));
    }
}
