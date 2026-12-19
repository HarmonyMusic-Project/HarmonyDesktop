use std::sync::atomic::Ordering;

use tauri::{
    menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
};

use crate::{updater, window, AppState};

/// Asks the page to play, pause or change song; the player there knows what comes next.
fn player_command(app: &AppHandle, command: &str) {
    if let Some(main) = app.get_webview_window(window::LABEL) {
        let script = format!("window.dispatchEvent(new CustomEvent('harmony-command', {{ detail: '{command}' }}))");
        if let Err(error) = main.eval(script) {
            log::warn!("Player command failed: {error}");
        }
    }
}

pub fn create(app: &AppHandle) {
    if let Err(error) = try_create(app) {
        // The app still works, but closing the window will then quit.
        log::error!("Error creating tray icon: {error}");
    }
}

fn try_create(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str, label: &str| MenuItemBuilder::with_id(id, label).build(app);
    let beta = CheckMenuItemBuilder::with_id("beta", "Get beta updates").checked(updater::beta_enabled(app)).build(app)?;
    let beta_item = beta.clone();
    let menu = MenuBuilder::new(app)
        .item(&item("open", "Open Harmony")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&item("play-pause", "Play / Pause")?)
        .item(&item("next", "Next")?)
        .item(&item("previous", "Previous")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&item("reload", "Reload")?)
        .item(&beta)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&item("restart", "Restart")?)
        .item(&item("quit", "Quit")?)
        .build()?;

    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Harmony")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "open" => window::show_main(app),
            id @ ("play-pause" | "next" | "previous") => player_command(app, id),
            "reload" => {
                window::show_main(app);
                if let Some(main) = app.get_webview_window(window::LABEL) {
                    let _ = main.navigate(window::app_url());
                }
            }
            "beta" => updater::set_beta(app, beta_item.is_checked().unwrap_or(false)),
            "restart" => crate::restart(app),
            "quit" => {
                app.state::<AppState>().quitting.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                window::show_main(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    app.state::<AppState>().has_tray.store(true, Ordering::SeqCst);
    Ok(())
}
