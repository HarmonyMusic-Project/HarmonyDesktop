mod account;
mod audio;
mod commands;
mod deep_link;
mod downloads;
mod files;
mod mini;
mod rpc;
mod tray;
mod updater;
mod window;
#[cfg(windows)]
mod win_mixer;

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{Manager, RunEvent};
use tauri_plugin_deep_link::DeepLinkExt;

/// Shared by the window, the tray and the commands.
#[derive(Default)]
pub struct AppState {
    /// Closing the window only hides it; this says the app is really on its way out.
    pub quitting: AtomicBool,
    /// Without a tray icon there would be no way back to a hidden window, so then closing still quits.
    pub has_tray: AtomicBool,
    /// A real page of the app or of the bundled ones is up in the main window.
    pub page_ready: AtomicBool,
    /// The main window has been shown once; it is not brought back to the front by later loads.
    pub shown: AtomicBool,
    /// A session code from a `harmony://` link that started the app, until the window it is for exists.
    pub pending_session: std::sync::Mutex<Option<String>>,
    /// Audio files the app was asked to open, until the page has taken them.
    pub opened: std::sync::Mutex<files::Opened>,
}

/// Set on the new process when the app restarts itself, so it waits for the old one to let go of the single-instance lock.
const RESTART_ENV: &str = "HARMONY_RESTARTED";

/// Starts the app again and quits this one.
pub fn restart(app: &tauri::AppHandle) {
    match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).env(RESTART_ENV, "1").spawn()) {
        Ok(_) => {
            app.state::<AppState>().quitting.store(true, Ordering::SeqCst);
            app.exit(0);
        }
        Err(error) => log::error!("Could not restart: {error}"),
    }
}

/// A log file that survives a crash: each line is written as it is made, the files are rotated so they can't fill the disk,
/// and the noise of the libraries is left out of releases.
fn logging() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    use log::LevelFilter::{Debug, Info, Warn};
    use tauri_plugin_log::RotationStrategy;

    let mut builder = tauri_plugin_log::Builder::new()
        .level(if cfg!(debug_assertions) { Debug } else { Info })
        .max_file_size(2_000_000)
        .rotation_strategy(RotationStrategy::KeepSome(5));
    for noisy in ["keyring", "reqwest", "hyper_util", "hyper", "rustls", "tao", "tauri::manager", "tracing"] {
        builder = builder.level_for(noisy, Warn);
    }
    builder.build()
}

/// A panic ends the app (release builds abort), so what it said goes to the log first.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("The app crashed: {info}\n{}", std::backtrace::Backtrace::force_capture());
        log::logger().flush();
        previous(info);
    }));
}

pub fn run() {
    log_panics();
    if std::env::var_os(RESTART_ENV).is_some() {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }

    let app = tauri::Builder::default()
        .manage(AppState::default())
        .manage(mini::MiniState::default())
        .plugin(logging())
        // A second launch (or a click on the app in the dock) brings the hidden window back.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            files::handle(app, files::from_args(&args, Some(std::path::Path::new(&cwd))))
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .register_asynchronous_uri_scheme_protocol(audio::SCHEME, |_context, request, responder| {
            tauri::async_runtime::spawn(async move { responder.respond(audio::respond(request).await) });
        })
        .invoke_handler(tauri::generate_handler![
            commands::minimize_window,
            commands::maximize_window,
            commands::close_window,
            commands::force_close_app,
            commands::reload,
            commands::start_dragging,
            commands::page_ready,
            commands::set_activity,
            commands::account_status,
            commands::account_sign_in,
            commands::account_sign_in_cookies,
            commands::account_sign_out,
            commands::account_ask,
            commands::mini_open,
            commands::mini_close,
            commands::mini_is_open,
            commands::mini_update,
            commands::mini_command,
            commands::opened_files_take,
            commands::opened_files_pick,
            commands::opened_file_reopen,
            commands::opened_file_read,
        ])
        .setup(|app| {
            log::info!("Harmony {} starting on {}", app.package_info().version, std::env::consts::OS);
            app.manage(rpc::Rpc::start());
            // The volume mixer would list the webview's sound under the webview's name.
            #[cfg(windows)]
            win_mixer::start();

            // The account: its session is read from disk here, and kept fresh for as long as the app runs.
            let dir = app.path().app_data_dir()?;
            app.manage(account::Account::new(dir));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { handle.state::<account::Account>().keep_alive().await });

            // harmony:// links bring the window back, as they did in the Electron build (the scheme was registered, with
            // nothing more done with the address). The installer registers the scheme; a debug build must not take it over
            // from the installed app, so it only does so when asked.
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| deep_link::handle(&handle, &event.urls()));
            // Started by a link: the window it is for doesn't exist yet, so the code waits for it.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                if let Some(code) = urls.iter().find_map(deep_link::session_code) {
                    *app.state::<AppState>().pending_session.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
                }
            }
            // Started by an audio file: the page plays it once it is up.
            let launch_args: Vec<String> = std::env::args().collect();
            let launched_with = files::from_args(&launch_args, None);
            if !launched_with.is_empty() {
                files::register(app.handle(), launched_with);
            }
            let wants_registration = !cfg!(debug_assertions) || std::env::var_os("HARMONY_REGISTER_PROTOCOL").is_some();
            #[cfg(any(windows, target_os = "linux"))]
            if wants_registration {
                if let Err(error) = app.deep_link().register_all() {
                    log::warn!("Could not register the harmony:// scheme: {error}");
                }
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            let _ = wants_registration;

            #[cfg(target_os = "linux")]
            audio::start_local_server();

            tray::create(app.handle());
            window::create_main(app.handle())?;
            updater::check_on_start(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Harmony");

    app.run(|handle, event| match event {
        RunEvent::ExitRequested { .. } => {
            handle.state::<AppState>().quitting.store(true, Ordering::SeqCst);
        }
        // macOS dock click; harmless elsewhere.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => window::show_main(handle),
        _ => {}
    });
}
