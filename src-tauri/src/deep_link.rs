//! The addresses a web page hands over to the app when it is installed:
//!
//! - `harmony://join/<code>` for a session link (https://harmony.tnfangel.com/#<code>);
//! - `harmony://join/?song=<id>` (or `artist`, `album`, `playlist`) for a shared page. It is under `join` with no code
//!   in its path so that versions of the app from before pages only come to the front, rather than take it for a session.
//!
//! The app then shows the same address the web page would have.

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

/// The kinds of page the site has an address for.
const PAGES: [&str; 4] = ["song", "artist", "album", "playlist"];

/// What a `harmony://` address asks for.
#[derive(Debug, PartialEq)]
pub enum Link {
    Session(String),
    Page { kind: &'static str, id: String },
}

/// Letters, digits, `-` and `_`, like every id the site puts in an address: nothing that could carry script.
fn is_id(text: &str) -> bool {
    (1..=200).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse(url: &Url) -> Option<Link> {
    if url.scheme() != "harmony" {
        return None;
    }
    let page = url.query_pairs().find_map(|(name, id)| {
        let kind = PAGES.into_iter().find(|kind| *kind == name)?;
        is_id(&id).then(|| Link::Page { kind, id: id.into_owned() })
    });
    page.or_else(|| session_code(url).map(Link::Session))
}

impl Link {
    /// The app's address for it: what the web page would have been opened at.
    pub fn url(&self) -> Url {
        let mut url = window::app_url();
        match self {
            Link::Session(code) => url.set_fragment(Some(code)),
            Link::Page { kind, id } => {
                url.query_pairs_mut().append_pair(kind, id);
            }
        }
        url
    }

    /// Takes the page that is up there without starting it again, so what is playing carries on. Only ids that passed
    /// the checks above are written into the script.
    fn script(&self) -> String {
        match self {
            // The page reads the session from the address when it starts, so it is started again at the new one.
            Link::Session(code) => format!("history.replaceState(null, '', '/#{code}'); location.reload();"),
            // The page follows the browser's back and forward, which is how it hears of this.
            Link::Page { kind, id } => format!(
                "history.pushState(null, '', '/?{kind}={id}' + location.hash); dispatchEvent(new PopStateEvent('popstate'));"
            ),
        }
    }
}

/// Takes what a launch by link asked for, once.
pub fn take_pending(app: &AppHandle) -> Option<Link> {
    app.state::<AppState>().pending_link.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Called with the addresses the app was asked to open, at launch or while it runs.
pub fn handle(app: &AppHandle, urls: &[Url]) {
    let Some(link) = urls.iter().find_map(parse) else {
        window::show_main(app);
        return;
    };
    log::info!("Opening a link");

    match app.get_webview_window(window::LABEL) {
        Some(main) => {
            let _ = main.unminimize();
            let _ = main.show();
            let _ = main.set_focus();
            let on_app = main.url().is_ok_and(|url| window::is_app_origin(&url));
            if on_app && app.state::<AppState>().page_ready.load(Ordering::SeqCst) {
                let _ = main.eval(link.script());
            } else if let Err(error) = main.navigate(link.url()) {
                log::error!("Could not open the link: {error}");
            }
        }
        None => {
            *app.state::<AppState>().pending_link.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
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
    fn finds_a_shared_page() {
        let link = |s: &str| parse(&Url::parse(s).unwrap());
        assert_eq!(link("harmony://join/?song=vwYGbqrDsow"), Some(Link::Page { kind: "song", id: "vwYGbqrDsow".into() }));
        assert_eq!(link("harmony://join?album=MPREb_abc"), Some(Link::Page { kind: "album", id: "MPREb_abc".into() }));
        assert_eq!(link("harmony://join/dzr7x5cg"), Some(Link::Session("dzr7x5cg".into())));
        assert_eq!(link("harmony://join/?song=a'b"), None);
        assert_eq!(link("harmony://join/?library=x"), None);
        // What versions from before pages make of it: no session.
        assert_eq!(code("harmony://join/?song=vwYGbqrDsow"), None);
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
