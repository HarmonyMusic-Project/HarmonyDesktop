//! Updates, as the Electron build did them: on start the app looks for a new version; when there is one, a small window
//! with a progress bar replaces the main window while it downloads, then the installer restarts the app. When there is
//! none (or it can't be told), the main window stays, or comes back.

use std::{fs, sync::atomic::Ordering};

use tauri::{window::Color, AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{window, AppState};

const LABEL: &str = "updater";
/// Stable releases are GitHub's "latest release". The beta one is a release of its own that each beta replaces.
const STABLE_FEED: &str = "https://github.com/HarmonyDiscord/HarmonyDesktop/releases/latest/download/latest.json";
const BETA_FEED: &str = "https://github.com/HarmonyDiscord/HarmonyDesktop/releases/download/beta-channel/latest.json";

fn channel_file(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_data_dir().ok().map(|dir| dir.join("channel"))
}

/// Whether this install wants beta versions: chosen in the tray menu, or forced with HARMONY_CHANNEL=beta.
pub fn beta_enabled(app: &AppHandle) -> bool {
    if let Some(forced) = std::env::var_os("HARMONY_CHANNEL") {
        return forced == "beta";
    }
    channel_file(app).and_then(|file| fs::read_to_string(file).ok()).is_some_and(|text| text.trim() == "beta")
}

pub fn set_beta(app: &AppHandle, beta: bool) {
    let Some(file) = channel_file(app) else { return };
    let result = if beta {
        file.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&file, "beta"))
    } else {
        fs::remove_file(&file).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    };
    match result {
        Ok(()) => log::info!("Update channel: {}", if beta { "beta" } else { "stable" }),
        Err(error) => log::warn!("Could not save the update channel: {error}"),
    }
}

/// The newest version on the person's channel. Beta looks at the beta feed first, then at stable, so a stable release that
/// is newer than the last beta still reaches beta users.
async fn find_update(app: &AppHandle) -> Result<Option<Update>, Box<dyn std::error::Error>> {
    if beta_enabled(app) {
        let beta = Url::parse(BETA_FEED)?;
        match app.updater_builder().endpoints(vec![beta])?.build()?.check().await {
            Ok(Some(update)) => return Ok(Some(update)),
            Ok(None) => {}
            // No beta has been published yet, or the feed is down: stable is still worth asking.
            Err(error) => log::info!("The beta feed gave nothing: {error}"),
        }
        let stable = Url::parse(STABLE_FEED)?;
        return Ok(app.updater_builder().endpoints(vec![stable])?.build()?.check().await?);
    }
    Ok(app.updater()?.check().await?)
}

/// Debug builds are never updated: they are not an installed app.
pub fn check_on_start(app: &AppHandle) {
    if cfg!(debug_assertions) && std::env::var_os("HARMONY_CHECK_UPDATES").is_none() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = run(&app).await {
            // A warning: before the first release exists, or when offline, there is simply nothing to fetch.
            log::warn!("Auto-updater error: {error}");
            close_updater(&app);
        }
    });
}

async fn run(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    log::info!("Checking for updates...");
    let Some(update) = find_update(app).await? else {
        log::info!("Update not available.");
        return Ok(());
    };
    log::info!("Update {} available. Downloading...", update.version);

    // The updater window comes first, so there is never a moment with no window, which would quit.
    open_updater(app)?;
    if let Some(main) = app.get_webview_window(window::LABEL) {
        let _ = main.destroy();
    }

    let mut downloaded: u64 = 0;
    let mut last_percent = None;
    let handle = app.clone();
    update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                let Some(total) = total.filter(|t| *t > 0) else { return };
                let percent = (downloaded * 100 / total).min(100);
                if last_percent != Some(percent) {
                    last_percent = Some(percent);
                    if let Some(window) = handle.get_webview_window(LABEL) {
                        let _ = window.eval(format!("window.__setUpdateProgress && window.__setUpdateProgress({percent})"));
                    }
                }
            },
            || log::info!("Update downloaded. Restarting..."),
        )
        .await?;

    // On Windows the installer ends the app itself; elsewhere the new version is in place and starts now.
    app.state::<AppState>().quitting.store(true, Ordering::SeqCst);
    app.restart();
}

fn open_updater(app: &AppHandle) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("updater.html".into()))
        .title("Harmony Updater")
        .inner_size(300.0, 300.0)
        .decorations(false)
        .always_on_top(true)
        .resizable(false)
        .center()
        .background_color(Color(0x64, 0x14, 0x36, 255))
        .build()?;
    Ok(())
}

/// Drops the updater window and makes sure the app has its main window. The main one comes first, so the app is never
/// left with no window, which would quit it.
fn close_updater(app: &AppHandle) {
    if app.get_webview_window(window::LABEL).is_none() {
        window::show_main(app);
    }
    if let Some(updater) = app.get_webview_window(LABEL) {
        let _ = updater.close();
    }
}
