//! What the web app can ask of the app. The Electron build's `ipcMain` handlers, one for one.
//! Tauri's capabilities already limit these to Harmony's own origins; the checks here are a second lock.

use serde_json::{json, Value};
use std::sync::atomic::Ordering;

use tauri::{Manager, State, WebviewWindow};

use crate::{account::Account, mini, rpc::Rpc, window, AppState};

/// Harmony's own site, or a page bundled in the app (the error page).
fn trusted(window: &WebviewWindow) -> bool {
    window.url().is_ok_and(|url| window::is_app_origin(&url) || window::is_bundled(&url))
}

fn from_app(window: &WebviewWindow) -> bool {
    window.url().is_ok_and(|url| window::is_app_origin(&url))
}

#[tauri::command]
pub fn minimize_window(window: WebviewWindow) {
    if trusted(&window) {
        if let Err(error) = window.minimize() {
            log::error!("Error minimizing window: {error}");
        }
    }
}

#[tauri::command]
pub fn maximize_window(window: WebviewWindow) {
    if !trusted(&window) {
        return;
    }
    let result = if window.is_maximized().unwrap_or(false) { window.unmaximize() } else { window.maximize() };
    if let Err(error) = result {
        log::error!("Error maximizing/unmaximizing window: {error}");
    }
}

#[tauri::command]
pub fn close_window(window: WebviewWindow) {
    if trusted(&window) {
        if let Err(error) = window.close() {
            log::error!("Error handling close window: {error}");
        }
    }
}

/// The Electron build exposed this to the page but never handled it, so it still does nothing.
#[tauri::command]
pub fn force_close_app() {}

/// The error page's Retry: loads the app again.
#[tauri::command]
pub fn reload(window: WebviewWindow) {
    if trusted(&window) {
        let _ = window.navigate(window::app_url());
    }
}

/// The injected script says a real page is up. The first one is what the window waits for before it appears.
#[tauri::command]
pub fn page_ready(window: WebviewWindow) {
    if !trusted(&window) {
        return;
    }
    let state = window.app_handle().state::<AppState>();
    state.page_ready.store(true, Ordering::SeqCst);
    if !state.shown.swap(true, Ordering::SeqCst) {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[tauri::command]
pub fn start_dragging(window: WebviewWindow) {
    if trusted(&window) {
        let _ = window.start_dragging();
    }
}

/// Discord presence. Nothing is waited for: the activity is queued for the thread that talks to Discord.
#[tauri::command]
pub fn set_activity(window: WebviewWindow, rpc: State<'_, Rpc>, activity: Option<Value>) {
    if let (true, Some(activity)) = (from_app(&window), activity) {
        rpc.set_activity(activity);
    }
}

// The Google account. The session stays in the app: the page can sign in, sign out and make a few requests as it.

#[tauri::command]
pub async fn account_status(window: WebviewWindow, account: State<'_, Account>) -> Result<Value, String> {
    Ok(json!({ "signedIn": from_app(&window) && account.is_signed_in(), "canSignIn": account.can_sign_in() }))
}

#[tauri::command]
pub async fn account_sign_in(window: WebviewWindow, account: State<'_, Account>) -> Result<Value, String> {
    if !from_app(&window) {
        return Ok(json!({ "signedIn": false }));
    }
    Ok(json!({ "signedIn": account.sign_in().await }))
}

/// Signs in with cookies the person pasted. Answers `{ signedIn, reason? }`; the cookies themselves go no further.
#[tauri::command]
pub async fn account_sign_in_cookies(
    window: WebviewWindow,
    account: State<'_, Account>,
    cookies: Vec<crate::account::BrowserCookie>,
) -> Result<Value, String> {
    if !from_app(&window) {
        return Ok(json!({ "signedIn": false, "reason": "refused" }));
    }
    Ok(match account.sign_in_with_cookies(&cookies).await {
        "ok" => json!({ "signedIn": true }),
        reason => json!({ "signedIn": account.is_signed_in(), "reason": reason }),
    })
}

#[tauri::command]
pub async fn account_sign_out(window: WebviewWindow, account: State<'_, Account>) -> Result<Value, String> {
    if from_app(&window) {
        account.sign_out();
    }
    Ok(json!({ "signedIn": false }))
}

#[tauri::command]
pub async fn account_ask(window: WebviewWindow, account: State<'_, Account>, call: Value) -> Result<Value, String> {
    if !from_app(&window) {
        return Ok(json!({ "ok": false, "reason": "refused" }));
    }
    Ok(account.ask(&call).await)
}

// The miniplayer. The page opens and closes it and tells it what to show; its own buttons come back through `mini_command`.

#[tauri::command]
// Async: a window made from a plain command can hang on Windows.
pub async fn mini_open(window: WebviewWindow) {
    if from_app(&window) {
        if let Err(error) = mini::open(window.app_handle()) {
            log::error!("Could not open the miniplayer: {error}");
        }
    }
}

#[tauri::command]
pub fn mini_close(window: WebviewWindow) {
    if from_app(&window) {
        mini::close(window.app_handle());
    }
}

#[tauri::command]
pub fn mini_is_open(window: WebviewWindow) -> bool {
    from_app(&window) && mini::is_open(window.app_handle())
}

#[tauri::command]
pub fn mini_update(window: WebviewWindow, state: Value) {
    if from_app(&window) {
        mini::update(window.app_handle(), &state);
    }
}

/// From the miniplayer's own page, which is bundled in the app, and from nowhere else.
#[tauri::command]
pub fn mini_command(window: WebviewWindow, command: String, seconds: Option<f64>) {
    if window.label() == mini::LABEL && window.url().is_ok_and(|url| window::is_bundled(&url)) {
        mini::command(window.app_handle(), &window, &command, seconds);
    }
}

// Audio files the app was asked to open (see files.rs).

#[tauri::command]
pub fn opened_files_take(window: WebviewWindow, state: State<'_, AppState>) -> Vec<crate::files::OpenedFile> {
    if from_app(&window) { crate::files::take(&state) } else { Vec::new() }
}

/// Asks for files or a folder with the system's dialog; answers the audio files chosen, as `opened_files_take` does.
#[tauri::command]
pub async fn opened_files_pick(window: WebviewWindow, folder: bool) -> Vec<crate::files::OpenedFile> {
    if from_app(&window) { crate::files::pick(window.app_handle(), folder).await } else { Vec::new() }
}

/// A file chosen before, by the path the page kept: only paths chosen through the app are answered.
#[tauri::command]
pub fn opened_file_reopen(window: WebviewWindow, path: String) -> Option<crate::files::OpenedFile> {
    if from_app(&window) { crate::files::reopen(window.app_handle(), &path) } else { None }
}

/// One file's bytes, by the token `opened_files_take` gave.
#[tauri::command]
pub async fn opened_file_read(
    window: WebviewWindow,
    state: State<'_, AppState>,
    token: String,
) -> Result<tauri::ipc::Response, String> {
    if !from_app(&window) {
        return Err("not allowed".into());
    }
    let path = crate::files::path_of(&state, &token).ok_or("unknown file")?;
    let bytes = tokio::fs::read(path).await.map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}
