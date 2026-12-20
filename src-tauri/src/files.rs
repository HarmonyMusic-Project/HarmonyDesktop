//! Audio files the app was asked to open ("Open with", a double click on an installed file type, or a second launch with a
//! file). The page plays them as local files: it asks for the ones waiting, then reads each by the token it was given.
//! Only paths that arrived this way can be read, never one the page names.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::UNIX_EPOCH,
};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::{window, AppState};

/// What the installer registers the app for. Browsers decide what they can play; this is what the app offers to open.
pub const EXTENSIONS: &[&str] =
    &["mp3", "m4a", "m4b", "aac", "flac", "ogg", "oga", "opus", "wav", "weba", "webm", "mka", "aif", "aiff", "mp4", "m4v", "mov", "mkv", "ogv"];

/// A file is read whole to be played, so a limit keeps one mistaken double click from filling the memory.
const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Default)]
pub struct Opened {
    next: u64,
    known: HashMap<String, PathBuf>,
    waiting: Vec<String>,
}

#[derive(Serialize)]
pub struct OpenedFile {
    token: String,
    name: String,
    size: u64,
    /// Milliseconds since 1970, like `File.lastModified`: together with the name and size it names the song.
    modified: u64,
    /// Where it is, for the page to keep so it can be opened again later (`reopen` only agrees to paths chosen here before).
    path: String,
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(e)))
}

/// The audio files among a launch's arguments (the first one is the program itself).
pub fn from_args(args: &[String], cwd: Option<&Path>) -> Vec<PathBuf> {
    args.iter()
        .skip(1)
        .filter(|arg| !arg.starts_with('-') && !arg.contains("://"))
        .map(|arg| {
            let path = PathBuf::from(arg);
            match cwd {
                Some(cwd) if path.is_relative() => cwd.join(path),
                _ => path,
            }
        })
        .filter(|path| is_audio(path) && path.is_file())
        .collect()
}

/// Gives each path a token the page can read it by.
fn tokens_for(state: &AppState, paths: Vec<PathBuf>) -> Vec<String> {
    let mut opened = state.opened.lock().unwrap_or_else(|e| e.into_inner());
    paths
        .into_iter()
        .map(|path| {
            opened.next += 1;
            let token = format!("f{}", opened.next);
            opened.known.insert(token.clone(), path);
            token
        })
        .collect()
}

/// The paths the person has chosen or opened with the app, kept between runs: the only ones a page can ask to read again.
const KNOWN_FILE: &str = "opened-files.json";
const KEEP_KNOWN: usize = 500;

fn known_file(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|dir| dir.join(KNOWN_FILE))
}

fn known_paths(app: &AppHandle) -> Vec<String> {
    known_file(app)
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn remember_paths(app: &AppHandle, paths: &[PathBuf]) {
    let (Some(file), false) = (known_file(app), paths.is_empty()) else { return };
    let mut known = known_paths(app);
    for path in paths {
        let path = path.to_string_lossy().into_owned();
        known.retain(|k| *k != path);
        known.push(path);
    }
    let start = known.len().saturating_sub(KEEP_KNOWN);
    let result = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&file, serde_json::to_string(&known[start..]).unwrap_or_default()));
    if let Err(error) = result {
        log::warn!("Could not save the opened files: {error}");
    }
}

/// A file chosen before, by its path, if it is still there.
pub fn reopen(app: &AppHandle, path: &str) -> Option<OpenedFile> {
    if !known_paths(app).iter().any(|known| known == path) {
        return None;
    }
    let state = app.state::<AppState>();
    let tokens = tokens_for(&state, vec![PathBuf::from(path)]);
    describe(&state, tokens).into_iter().next()
}

/// Remembers the files for the page to take.
pub fn register(app: &AppHandle, paths: Vec<PathBuf>) {
    log::info!("Opening {} audio file(s)", paths.len());
    remember_paths(app, &paths);
    let state = app.state::<AppState>();
    let tokens = tokens_for(&state, paths);
    state.opened.lock().unwrap_or_else(|e| e.into_inner()).waiting.extend(tokens);
}

/// How many files one folder gives, and how deep it is looked into.
const MAX_FOLDER_FILES: usize = 1000;
const MAX_DEPTH: usize = 8;

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = read.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if out.len() >= MAX_FOLDER_FILES {
            return;
        }
        if path.is_dir() {
            if depth < MAX_DEPTH {
                walk(&path, depth + 1, out);
            }
        } else if is_audio(&path) {
            out.push(path);
        }
    }
}

/// Asks with the system's own dialog for files, or for a folder (and takes the audio files in it): the web view's own picker
/// would ask "upload these files to this site?" for a folder.
pub async fn pick(app: &AppHandle, folder: bool) -> Vec<OpenedFile> {
    use tauri_plugin_dialog::DialogExt;
    let mut dialog = app.dialog().file();
    if let Some(main) = app.get_webview_window(window::LABEL) {
        dialog = dialog.set_parent(&main);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        if folder {
            dialog.blocking_pick_folder().map(|f| vec![f])
        } else {
            dialog.add_filter("Audio and video", EXTENSIONS).blocking_pick_files()
        }
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();

    let mut paths = Vec::new();
    for item in chosen {
        let Ok(path) = item.into_path() else { continue };
        if folder {
            walk(&path, 0, &mut paths);
        } else if is_audio(&path) && path.is_file() {
            paths.push(path);
        }
    }
    remember_paths(app, &paths);
    let state = app.state::<AppState>();
    let tokens = tokens_for(&state, paths);
    describe(&state, tokens)
}

/// Files asked for while the app runs: brings the window up and tells the page.
pub fn handle(app: &AppHandle, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        window::show_main(app);
        return;
    }
    register(app, paths);
    window::show_main(app);
    notify(app);
}

/// Tells the page, if it is already up, that files are waiting.
fn notify(app: &AppHandle) {
    if let Some(main) = app.get_webview_window(window::LABEL) {
        let on_app = main.url().is_ok_and(|url| window::is_app_origin(&url));
        if on_app && app.state::<AppState>().page_ready.load(Ordering::SeqCst) {
            let _ = main.eval("window.dispatchEvent(new Event('harmony-open-files'))");
        }
    }
}

/// The files waiting for the page, once each.
pub fn take(state: &AppState) -> Vec<OpenedFile> {
    let tokens = std::mem::take(&mut state.opened.lock().unwrap_or_else(|e| e.into_inner()).waiting);
    describe(state, tokens)
}

fn describe(state: &AppState, tokens: Vec<String>) -> Vec<OpenedFile> {
    let opened = state.opened.lock().unwrap_or_else(|e| e.into_inner());
    tokens
        .into_iter()
        .filter_map(|token| {
            let path = opened.known.get(&token)?;
            let meta = std::fs::metadata(path).ok().filter(|m| m.is_file() && m.len() <= MAX_BYTES)?;
            let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some(OpenedFile { token, name, size: meta.len(), modified, path: path.to_string_lossy().into_owned() })
        })
        .collect()
}

pub fn path_of(state: &AppState, token: &str) -> Option<PathBuf> {
    state.opened.lock().unwrap_or_else(|e| e.into_inner()).known.get(token).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_only_audio_files_that_exist() {
        let dir = std::env::temp_dir().join("harmony-files-test");
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("a b.MP3");
        std::fs::write(&song, b"x").unwrap();
        std::fs::write(dir.join("c.txt"), b"x").unwrap();
        let args = ["harmony.exe", "a b.MP3", "c.txt", "gone.mp3", "harmony://join/abc", "--flag"].map(String::from);
        assert_eq!(from_args(&args, Some(&dir)), vec![song]);
    }
}
