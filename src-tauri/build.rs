// The commands the web app may call. Listing them here gives each an `allow-…` permission for the capability files.
const COMMANDS: &[&str] = &[
    "minimize_window",
    "maximize_window",
    "close_window",
    "force_close_app",
    "reload",
    "start_dragging",
    "page_ready",
    "set_activity",
    "account_status",
    "account_sign_in",
    "account_sign_in_cookies",
    "account_sign_out",
    "account_ask",
    "mini_open",
    "mini_close",
    "mini_is_open",
    "mini_update",
    "mini_command",
    "opened_files_take",
    "opened_files_pick",
    "opened_file_reopen",
    "opened_file_read",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run the Tauri build script");
}
