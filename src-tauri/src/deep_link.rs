//! `harmony://join/<code>` opens a listening session in the app: the address a web page hands over when someone opens a
//! session link (https://harmony.tnfangel.com/#<code>) in a browser while the app is installed. The app then loads the
//! same address, so it joins the session exactly as the web page would have.

use std::sync::atomic::Ordering;

use tauri::{AppHandle, Manager, Url};

use crate::{window, AppState};

/// A session code as the site makes them: letters, digits, `-` and `_`. Anything else is not one, so nothing that could
/// carry script ever reaches the page.
fn is_code(text: &str) -> bool {
    (3..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The session code in a `harmony://` address: `harmony://join/<code>`, or the bare `harmony://<code>` and
/// `harmony://#<code>`.
pub fn session_code(url: &Url) -> Option<String> {
    if url.scheme() != "harmony" {
        return None;
    }
    let from_path = url.path_segments().and_then(|mut segments| segments.rfind(|s| !s.is_empty()));
    let from_host = url.host_str().filter(|host| *host != "join");
    from_path
        .or(from_host)
        .or(url.fragment())
        .map(|code| code.trim_matches('/'))
        .filter(|code| is_code(code))
        .map(str::to_owned)
}

/// The app's address with a session code on the end: what the web page would have been opened at.
pub fn url_with_code(code: &str) -> Url {
    let mut url = window::app_url();
    url.set_fragment(Some(code));
    url
}

/// Takes the code a launch by link asked for, once.
pub fn take_pending(app: &AppHandle) -> Option<String> {
    app.state::<AppState>().pending_session.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Called with the addresses the app was asked to open, at launch or while it runs.
pub fn handle(app: &AppHandle, urls: &[Url]) {
    let Some(code) = urls.iter().find_map(session_code) else {
        window::show_main(app);
        return;
    };
    log::info!("Opening a session link");

    match app.get_webview_window(window::LABEL) {
        Some(main) => {
            let _ = main.unminimize();
            let _ = main.show();
            let _ = main.set_focus();
            let on_app = main.url().is_ok_and(|url| window::is_app_origin(&url));
            if on_app && app.state::<AppState>().page_ready.load(Ordering::SeqCst) {
                // The page reads the session from the address when it starts, so it is started again at the new one.
                // `code` is only letters, digits, `-` and `_`.
                let _ = main.eval(format!("history.replaceState(null, '', '/#{code}'); location.reload();"));
            } else if let Err(error) = main.navigate(url_with_code(&code)) {
                log::error!("Could not open the session link: {error}");
            }
        }
        None => {
            *app.state::<AppState>().pending_session.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
            window::show_main(app);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(s: &str) -> Option<String> {
        session_code(&Url::parse(s).unwrap())
    }

    #[test]
    fn finds_the_code_in_each_form() {
        assert_eq!(code("harmony://join/dzr7x5cg").as_deref(), Some("dzr7x5cg"));
        assert_eq!(code("harmony://join/dzr7x5cg/").as_deref(), Some("dzr7x5cg"));
        assert_eq!(code("harmony://dzr7x5cg").as_deref(), Some("dzr7x5cg"));
        assert_eq!(code("harmony://#dzr7x5cg").as_deref(), Some("dzr7x5cg"));
        assert_eq!(code("harmony://join/#dzr7x5cg").as_deref(), Some("dzr7x5cg"));
    }

    #[test]
    fn refuses_anything_that_is_not_a_code() {
        assert_eq!(code("harmony://join/"), None);
        assert_eq!(code("harmony://join/ab"), None);
        assert_eq!(code("harmony://join/a'b"), None);
        assert_eq!(code("harmony://join/%27;alert(1);//"), None);
        assert_eq!(code("harmony://join/a%20b"), None);
        assert_eq!(code(&format!("harmony://join/{}", "a".repeat(65))), None);
        assert_eq!(code("https://harmony.tnfangel.com/#dzr7x5cg"), None);
    }
}
