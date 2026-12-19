//! The miniplayer: a small window that stays on top of everything else, with the cover, the name, a slider and the
//! buttons. The player itself stays in the main window (it is the one playing the sound): the page sends what it is
//! showing here, and the buttons here are sent back to it, the way the tray's are.

use std::sync::Mutex;

use serde_json::Value;
use tauri::{
    AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, window::Color,
};

use crate::window;

pub const LABEL: &str = "mini";
/// In logical pixels.
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 150.0;
/// The gap kept to the screen's edge when it first opens, in logical pixels.
const MARGIN: f64 = 20.0;

/// What the page last said it was showing, so a window that opens a moment later starts with it.
#[derive(Default)]
pub struct MiniState {
    last: Mutex<Option<String>>,
}

pub fn is_open(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL).is_some()
}

/// Runs a line of script in the main window (where the player is).
fn in_main(app: &AppHandle, script: String) {
    if let Some(main) = app.get_webview_window(window::LABEL) {
        if let Err(error) = main.eval(script) {
            log::warn!("Could not reach the player: {error}");
        }
    }
}

/// Hands the mini window what the page is showing.
fn push(app: &AppHandle, state: &str) {
    if let Some(mini) = app.get_webview_window(LABEL) {
        // The state is JSON, which is also a JavaScript value.
        let _ = mini.eval(format!("window.__mini && window.__mini.update({state})"));
    }
}

pub fn update(app: &AppHandle, state: &Value) {
    let Ok(text) = serde_json::to_string(state) else { return };
    push(app, &text);
    *app.state::<MiniState>().last.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
}

pub fn open(app: &AppHandle) -> tauri::Result<()> {
    if let Some(existing) = app.get_webview_window(LABEL) {
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }

    let mini = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("mini.html".into()))
        .title("Harmony")
        .inner_size(WIDTH, HEIGHT)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .always_on_top(true)
        .background_color(Color(18, 18, 18, 255))
        .on_page_load({
            let app = app.clone();
            move |_, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    if let Some(last) = app.state::<MiniState>().last.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                        push(&app, &last);
                    }
                }
            }
        })
        .build()?;

    place(&mini);

    // However it goes (its own close button, Alt+F4), the page is told, so its button shows the truth.
    let app = app.clone();
    mini.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            in_main(&app, "window.dispatchEvent(new CustomEvent('harmony-mini-closed'))".into());
        }
    });
    Ok(())
}

/// The bottom right corner of the screen the main window is on, above the taskbar.
fn place(mini: &WebviewWindow) {
    let app = mini.app_handle();
    let monitor = app
        .get_webview_window(window::LABEL)
        .and_then(|main| main.current_monitor().ok().flatten())
        .or_else(|| mini.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        log::warn!("Miniplayer: no monitor to place it on");
        return;
    };
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let (width, height) = ((WIDTH * scale) as i32, (HEIGHT * scale) as i32);
    let margin = (MARGIN * scale) as i32;
    let x = area.position.x + area.size.width as i32 - width - margin;
    let y = area.position.y + area.size.height as i32 - height - margin;
    log::info!("Miniplayer placed at {x},{y} (work area {},{} {}x{}, scale {scale})", area.position.x, area.position.y, area.size.width, area.size.height);
    if let Err(error) = mini.set_position(PhysicalPosition::new(x, y)) {
        log::warn!("Miniplayer: could not move it: {error}");
    }
}

pub fn close(app: &AppHandle) {
    if let Some(mini) = app.get_webview_window(LABEL) {
        let _ = mini.close();
    }
}

/// What the buttons in the window can ask for. The player in the main window does the rest.
pub fn command(app: &AppHandle, window: &WebviewWindow, command: &str, seconds: Option<f64>) {
    match command {
        "play-pause" | "next" | "previous" => in_main(
            app,
            format!("window.dispatchEvent(new CustomEvent('harmony-command', {{ detail: '{command}' }}))"),
        ),
        "seek" => {
            if let Some(seconds) = seconds.filter(|s| s.is_finite() && *s >= 0.0) {
                in_main(
                    app,
                    format!("window.dispatchEvent(new CustomEvent('harmony-seek', {{ detail: {{ seconds: {seconds} }} }}))"),
                );
            }
        }
        "volume" => {
            if let Some(value) = seconds.filter(|v| v.is_finite()) {
                let value = value.clamp(0.0, 1.0);
                in_main(
                    app,
                    format!("window.dispatchEvent(new CustomEvent('harmony-volume', {{ detail: {{ value: {value} }} }}))"),
                );
            }
        }
        "mute" => in_main(app, "window.dispatchEvent(new CustomEvent('harmony-mute'))".to_string()),
        "show" => window::show_main(app),
        // The cover opens the app, and closes it again (to the taskbar) when it is already out.
        "toggle" => match app.get_webview_window(window::LABEL) {
            Some(main) if main.is_visible().unwrap_or(false) && !main.is_minimized().unwrap_or(false) => {
                let _ = main.minimize();
            }
            _ => window::show_main(app),
        },
        "drag" => {
            let _ = window.start_dragging();
        }
        "close" => close(app),
        _ => {}
    }
}
