//! Google turns away sign-ins inside an app's embedded Chromium, but accepts the system's own browser engine (WebView2,
//! WebKitGTK). So signing in is done by a small program of our own (native/signin), shipped as a sidecar next to the app.
//! It shows Google's page and, once YouTube Music is open and signed in, prints the session's cookies as JSON and exits with 0.
//! Closing its window first exits with 1 and prints nothing.

use std::{path::PathBuf, process::Stdio, time::Duration};

use serde::Deserialize;
use tokio::process::Command;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Unix seconds; zero or less for a cookie that ends with the browser.
    pub expires: i64,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub secure: bool,
    pub same_site: Option<String>,
}

const GIVE_UP: Duration = Duration::from_secs(15 * 60);

/// Where the helper is: next to the app, where Tauri puts sidecars. Built for 64-bit Windows and 64-bit Linux only.
pub fn path() -> Option<PathBuf> {
    if !(cfg!(any(windows, target_os = "linux")) && cfg!(target_arch = "x86_64")) {
        return None;
    }
    let name = if cfg!(windows) { "harmony-signin.exe" } else { "harmony-signin" };
    let file = std::env::current_exe().ok()?.parent()?.join(name);
    file.exists().then_some(file)
}

/// Opens the sign-in and returns the session's cookies, or None when it was closed first, or can't run here.
pub async fn sign_in() -> Option<Vec<BrowserCookie>> {
    let file = path()?;
    let child = Command::new(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Dropped (on a timeout, say) means closed: no sign-in window is left behind.
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| log::warn!("The sign-in helper could not start: {error}"))
        .ok()?;

    let output = match tokio::time::timeout(GIVE_UP, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            log::warn!("The sign-in helper failed: {error}");
            return None;
        }
        Err(_) => {
            log::warn!("The sign-in was given up after {} minutes", GIVE_UP.as_secs() / 60);
            return None;
        }
    };

    match output.status.code() {
        Some(0) => serde_json::from_slice(&output.stdout)
            .map_err(|_| log::warn!("The sign-in helper gave an answer that could not be read"))
            .ok(),
        // 1 is the window being closed. Anything else is the helper failing, most likely for want of WebView2 or, on Linux, WebKitGTK.
        Some(1) => None,
        code => {
            log::warn!("The sign-in helper stopped with code {code:?}");
            None
        }
    }
}
