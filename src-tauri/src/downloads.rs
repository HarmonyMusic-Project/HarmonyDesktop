//! What a click on a link inside the page does, which Electron handled in `setWindowOpenHandler`: a song download is
//! fetched here, to a file the person picks; other web and mail links open in the system's browser or mail app.

use tauri::{AppHandle, Manager, Url};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;
use tokio::io::AsyncWriteExt;

use crate::{audio, window};

/// A file name for a download link: the name it carries, or the video id.
pub fn song_file_name(url: &Url) -> String {
    let name = url
        .query_pairs()
        .find(|(key, _)| key == "name")
        .map(|(_, value)| value.into_owned())
        .or_else(|| audio::video_id(url.path()).map(str::to_owned))
        .unwrap_or_else(|| "song".into());
    let safe: String = name
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .take(150)
        .collect();
    format!("{safe}.m4a")
}

/// Called for every `window.open` and `target="_blank"` of the page. The page itself never opens another window.
pub fn handle_new_window(app: &AppHandle, url: Url) {
    if audio::is_stream_url(&url) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { download_song(app, url).await });
    } else if matches!(url.scheme(), "http" | "https" | "mailto") {
        if let Err(error) = app.opener().open_url(url.as_str(), None::<&str>) {
            log::error!("Could not open {url}: {error}");
        }
    } else {
        log::warn!("Refused to open a {} link from the page", url.scheme());
    }
}

async fn download_song(app: AppHandle, url: Url) {
    if let Err(error) = try_download(&app, &url).await {
        log::error!("Error downloading song: {error}");
        let dialog = app.dialog().message("The song could not be downloaded. Please try again.").title("Download failed");
        dialog.kind(MessageDialogKind::Error).show(|_| {});
    }
}

async fn try_download(app: &AppHandle, url: &Url) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut dialog = app.dialog().file().set_file_name(song_file_name(url)).add_filter("Audio", &["m4a"]);
    if let Ok(dir) = app.path().download_dir() {
        dialog = dialog.set_directory(dir);
    }
    if let Some(main) = app.get_webview_window(window::LABEL) {
        dialog = dialog.set_parent(&main);
    }
    let Some(picked) = tauri::async_runtime::spawn_blocking(move || dialog.blocking_save_file()).await? else {
        return Ok(());
    };
    let path = picked.into_path()?;

    let result = save(url, &path).await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&path).await;
    }
    result?;

    app.opener().reveal_item_in_dir(&path)?;
    Ok(())
}

/// Saves the whole song: from YouTube, or from the server like playback does.
async fn save(url: &Url, path: &std::path::Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let id = audio::video_id(url.path()).ok_or("Not a song address")?;
    let path_and_query = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    };
    let upstream = audio::fetch_upstream(id, &path_and_query, "bytes=0-").await?;
    if !(200..300).contains(&upstream.status) {
        return Err(format!("Download returned {}", upstream.status).into());
    }
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(&upstream.body).await?;
    file.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn file_name_uses_the_name_then_the_id() {
        let base = "https://harmony-streaming.tnfangel.com/stream/dQw4w9WgXcQ.m4a";
        assert_eq!(song_file_name(&url(&format!("{base}?name=Rick%20Astley%20-%20Never%2FGonna%3A"))), "Rick Astley - Never_Gonna_.m4a");
        assert_eq!(song_file_name(&url(base)), "dQw4w9WgXcQ.m4a");
        assert_eq!(song_file_name(&url("https://harmony-streaming.tnfangel.com/stream/nope")), "song.m4a");
    }

    #[test]
    fn long_names_are_cut() {
        let long = "a".repeat(400);
        let name = song_file_name(&url(&format!("https://harmony-streaming.tnfangel.com/stream/dQw4w9WgXcQ.m4a?name={long}")));
        assert_eq!(name.len(), 150 + ".m4a".len());
    }
}
