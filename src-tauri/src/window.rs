use std::{sync::atomic::Ordering, time::Duration};

use tauri::{
    webview::{NewWindowResponse, PageLoadEvent}, window::Color, AppHandle, Manager, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

use crate::AppState;

pub const LABEL: &str = "main";
const PROD_URL: &str = "https://harmony.tnfangel.com";
const DEV_URL: &str = "http://localhost:3000";
/// If the page is still loading after this, the error page is shown instead of a blank window.
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);
/// How long after a page finishes loading it has to say it is a real one.
const READY_GRACE: Duration = Duration::from_secs(3);

const API_SCRIPT: &str = include_str!("../scripts/api.js");
const TITLEBAR_SCRIPT: &str = include_str!("../scripts/titlebar.js");
const NO_CONTEXT_MENU_SCRIPT: &str = include_str!("../scripts/no-context-menu.js");

/// `HARMONY_DEV=1` loads the local web app instead of the real one, like NODE_ENV=development did.
fn is_dev() -> bool {
    std::env::var_os("HARMONY_DEV").is_some_and(|v| v == "1")
}

pub fn app_url() -> Url {
    // Debug builds only: lets a test point the window anywhere, e.g. at a dead port to see the error page.
    if cfg!(debug_assertions) {
        if let Some(url) = std::env::var("HARMONY_URL").ok().and_then(|v| Url::parse(&v).ok()) {
            return url;
        }
    }
    Url::parse(if is_dev() { DEV_URL } else { PROD_URL }).expect("app url")
}

/// Only the app's own pages may use the account. Anything a page loads from elsewhere is turned away.
pub fn is_app_origin(url: &Url) -> bool {
    let origin = url.origin();
    origin == app_url().origin()
}

/// The pages bundled in the app, like the error page.
pub fn is_bundled(url: &Url) -> bool {
    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
}

fn bundled_url(page: &str) -> Url {
    let base = if cfg!(windows) { "http://tauri.localhost" } else { "tauri://localhost" };
    Url::parse(&format!("{base}/{page}")).expect("bundled url")
}

pub fn show_error(window: &WebviewWindow) {
    if let Err(error) = window.navigate(bundled_url("error.html")) {
        log::error!("Could not show the error page: {error}");
    }
    let _ = window.show();
}

/// Brings the window back from the tray, or makes one if there is none.
pub fn show_main(app: &AppHandle) {
    log::info!("Showing the main window");
    match app.get_webview_window(LABEL) {
        Some(window) => {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        None => {
            if let Err(error) = create_main(app) {
                log::error!("Error creating main window: {error}");
            }
        }
    }
}

pub fn create_main(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    state.page_ready.store(false, Ordering::SeqCst);
    state.shown.store(false, Ordering::SeqCst);

    // Opened by a session link: start at that session.
    let start = crate::deep_link::take_pending(app).map_or_else(app_url, |code| crate::deep_link::url_with_code(&code));
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(start))
        .title("Harmony Desktop App")
        .inner_size(1600.0, 800.0)
        .min_inner_size(350.0, 450.0)
        .decorations(false)
        // Lets the page take files dropped on the window (to play them); Tauri's own handler would swallow them on Windows.
        .disable_drag_drop_handler()
        // Shown once a page is up, so it doesn't flash an empty window first.
        .visible(false)
        .background_color(Color(0, 0, 0, 255))
        .initialization_script(API_SCRIPT.replace("__AUDIO_BASE__", &crate::audio::base()))
        .initialization_script(TITLEBAR_SCRIPT)
        .initialization_script(NO_CONTEXT_MENU_SCRIPT)
        .on_new_window({
            let app = app.clone();
            move |url, _features| {
                crate::downloads::handle_new_window(&app, url);
                NewWindowResponse::Deny
            }
        })
        .on_page_load(|window, payload| {
            let state = window.app_handle().state::<AppState>();
            match payload.event() {
                PageLoadEvent::Started => state.page_ready.store(false, Ordering::SeqCst),
                PageLoadEvent::Finished => {
                    log::info!("Page loaded: {}", payload.url());
                    // The web view reports a failed load as finished too, with the address it was asked for. A real page
                    // answers through `page_ready` straight away; if none does, the load failed.
                    let window = window.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(READY_GRACE);
                        if !window.app_handle().state::<AppState>().page_ready.load(Ordering::SeqCst) {
                            log::error!("Main frame load failed. Showing the error page.");
                            show_error(&window);
                        }
                    });
                }
            }
        })
        .build()?;

    // A page that never finishes loading would leave no window at all.
    {
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(LOAD_TIMEOUT);
            if !handle.state::<AppState>().page_ready.load(Ordering::SeqCst) {
                log::warn!("Main window is still loading after the timeout. Showing fallback.");
                if let Some(main) = handle.get_webview_window(LABEL) {
                    show_error(&main);
                }
            }
        });
    }

    let hidden = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            let state = hidden.app_handle().state::<AppState>();
            log::info!("Close requested (quitting={}, tray={})", state.quitting.load(Ordering::SeqCst), state.has_tray.load(Ordering::SeqCst));
            if state.quitting.load(Ordering::SeqCst) || !state.has_tray.load(Ordering::SeqCst) {
                return;
            }
            api.prevent_close();
            let _ = hidden.hide();
        }
    });

    Ok(())
}
