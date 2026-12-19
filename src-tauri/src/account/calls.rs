//! What the page may ask of the account. Anything else is refused, so the session can't be used for more.
//! Each call is rebuilt from the fields it is allowed to have: nothing else the page sent is passed on.
//! Port of `endpointFor` in the Electron build's account.ts.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

/// One request to YouTube Music's API.
#[derive(Debug, PartialEq)]
pub struct Endpoint {
    pub path: &'static str,
    pub query: String,
    pub body: Value,
}

const MAX_VIDEOS: usize = 50;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("pattern"));
    };
}

pattern!(VIDEO_ID, r"^[A-Za-z0-9_-]{11}$");
pattern!(PLAYLIST_ID, r"^[A-Za-z0-9_-]{2,80}$");
pattern!(CHANNEL_ID, r"^UC[A-Za-z0-9_-]{22}$");
// What a playlist's entry is called (its place in the playlist, not the song).
pattern!(ENTRY_ID, r"^[A-Za-z0-9_-]{1,80}$");
pattern!(
    BROWSE_ID,
    r"^(?:FEmusic_[A-Za-z0-9_]{1,60}|VL[A-Za-z0-9_-]{1,60}|UC[A-Za-z0-9_-]{1,60}|MPRE[A-Za-z0-9_-]{1,60}|MPLA[A-Za-z0-9_-]{1,60}|MPSP[A-Za-z0-9_-]{1,60})$"
);
pattern!(TOKEN, r"^[A-Za-z0-9_%.\-=~]{1,4096}$");

pub fn is_video_id(value: &str) -> bool {
    VIDEO_ID.is_match(value)
}

/// A string that is not too long and has no control characters.
fn text(value: &Value, max: usize) -> Option<&str> {
    let s = value.as_str()?;
    (s.encode_utf16().count() <= max && !s.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')).then_some(s)
}

fn matching<'a>(value: &'a Value, pattern: &Regex) -> Option<&'a str> {
    value.as_str().filter(|s| pattern.is_match(s))
}

fn video_ids(value: &Value) -> Option<Vec<&str>> {
    let list = value.as_array()?;
    if list.is_empty() || list.len() > MAX_VIDEOS {
        return None;
    }
    list.iter().map(|id| matching(id, &VIDEO_ID)).collect()
}

/// `encodeURIComponent`.
fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn playlist_actions(value: &Value) -> Option<Vec<Value>> {
    let list = value.as_array()?;
    if list.is_empty() || list.len() > MAX_VIDEOS {
        return None;
    }
    let mut out = Vec::new();
    for entry in list {
        let object = entry.as_object()?;
        let field = |name: &str| object.get(name).unwrap_or(&Value::Null);
        let action = field("action").as_str()?;
        out.push(match action {
            "ACTION_ADD_VIDEO" => {
                json!({ "action": action, "addedVideoId": matching(field("addedVideoId"), &VIDEO_ID)? })
            }
            "ACTION_REMOVE_VIDEO" => json!({
                "action": action,
                "removedVideoId": matching(field("removedVideoId"), &VIDEO_ID)?,
                "setVideoId": matching(field("setVideoId"), &ENTRY_ID)?,
            }),
            "ACTION_MOVE_VIDEO_BEFORE" => {
                let mut moved = Map::new();
                moved.insert("action".into(), json!(action));
                moved.insert("setVideoId".into(), json!(matching(field("setVideoId"), &ENTRY_ID)?));
                if let Some(successor) = object.get("movedSetVideoIdSuccessor") {
                    moved.insert("movedSetVideoIdSuccessor".into(), json!(matching(successor, &ENTRY_ID)?));
                }
                Value::Object(moved)
            }
            "ACTION_SET_PLAYLIST_NAME" => {
                let name = text(field("playlistName"), 150)?.trim();
                if name.is_empty() {
                    return None;
                }
                json!({ "action": action, "playlistName": name })
            }
            "ACTION_SET_PLAYLIST_DESCRIPTION" => {
                json!({ "action": action, "playlistDescription": text(field("playlistDescription"), 5000)?.trim() })
            }
            "ACTION_SET_PLAYLIST_PRIVACY" => {
                let privacy = field("playlistPrivacy").as_str()?;
                if !["PUBLIC", "UNLISTED", "PRIVATE"].contains(&privacy) {
                    return None;
                }
                json!({ "action": action, "playlistPrivacy": privacy })
            }
            _ => return None,
        });
    }
    Some(out)
}

/// The request for a call, or None when the page asked for something that is not allowed. The call is whatever the page
/// sent, which may be anything.
pub fn endpoint_for(call: &Value) -> Option<Endpoint> {
    let field = |name: &str| call.get(name).unwrap_or(&Value::Null);
    let endpoint = |path, query: String, body| Some(Endpoint { path, query, body });

    match call.get("type")?.as_str()? {
        "browse" => {
            let browse_id = matching(field("browseId"), &BROWSE_ID)?;
            let mut body = json!({ "browseId": browse_id });
            if let Some(params) = call.get("params") {
                body["params"] = json!(matching(params, &TOKEN)?);
            }
            endpoint("browse", String::new(), body)
        }
        "continuation" => {
            let token = encode_component(matching(field("token"), &TOKEN)?);
            endpoint("browse", format!("&ctoken={token}&continuation={token}&type=next"), json!({}))
        }
        "accountMenu" => endpoint("account/account_menu", String::new(), json!({})),
        "next" => {
            let id = matching(field("videoId"), &VIDEO_ID)?;
            endpoint("next", String::new(), json!({ "videoId": id }))
        }
        "rate" => {
            let id = matching(field("videoId"), &VIDEO_ID)?;
            let path = match field("rating").as_str()? {
                "LIKE" => "like/like",
                "DISLIKE" => "like/dislike",
                "INDIFFERENT" => "like/removelike",
                _ => return None,
            };
            endpoint(path, String::new(), json!({ "target": { "videoId": id } }))
        }
        "save" => {
            let id = matching(field("playlistId"), &PLAYLIST_ID)?;
            let path = if field("saved").as_bool()? { "like/like" } else { "like/removelike" };
            endpoint(path, String::new(), json!({ "target": { "playlistId": id } }))
        }
        "subscribe" => {
            let id = matching(field("channelId"), &CHANNEL_ID)?;
            let path = if field("subscribed").as_bool()? { "subscription/subscribe" } else { "subscription/unsubscribe" };
            endpoint(path, String::new(), json!({ "channelIds": [id] }))
        }
        "playlists" => {
            let ids = video_ids(field("videoIds"))?;
            endpoint("playlist/get_add_to_playlist", String::new(), json!({ "videoIds": ids }))
        }
        "editPlaylist" => {
            let actions = playlist_actions(field("actions"))?;
            let id = matching(field("playlistId"), &PLAYLIST_ID)?;
            endpoint("browse/edit_playlist", String::new(), json!({ "playlistId": id, "actions": actions }))
        }
        "createPlaylist" => {
            let title = text(field("title"), 150)?.trim();
            if title.is_empty() {
                return None;
            }
            let ids = match call.get("videoIds") {
                None => Vec::new(),
                Some(list) => video_ids(list)?,
            };
            // Private to begin with, as Lily makes them: what the account shares is its own to decide.
            let mut body = json!({ "title": title, "privacyStatus": "PRIVATE" });
            if !ids.is_empty() {
                body["videoIds"] = json!(ids);
            }
            endpoint("playlist/create", String::new(), body)
        }
        "deletePlaylist" => {
            let id = matching(field("playlistId"), &PLAYLIST_ID)?;
            endpoint("playlist/delete", String::new(), json!({ "playlistId": id }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "dQw4w9WgXcQ";

    fn path(call: Value) -> Option<&'static str> {
        endpoint_for(&call).map(|e| e.path)
    }

    #[test]
    fn feeds() {
        let e = endpoint_for(&json!({ "type": "browse", "browseId": "FEmusic_home" })).unwrap();
        assert_eq!((e.path, e.body), ("browse", json!({ "browseId": "FEmusic_home" })));
        let e = endpoint_for(&json!({ "type": "browse", "browseId": "VLPLabc", "params": "ggMGCgQIgAE%3D" })).unwrap();
        assert_eq!(e.body, json!({ "browseId": "VLPLabc", "params": "ggMGCgQIgAE%3D" }));
        let e = endpoint_for(&json!({ "type": "continuation", "token": "ab=c%3D" })).unwrap();
        assert_eq!(e.query, "&ctoken=ab%3Dc%253D&continuation=ab%3Dc%253D&type=next");
        assert_eq!(path(json!({ "type": "accountMenu" })), Some("account/account_menu"));
    }

    #[test]
    fn refuses_what_is_not_listed_or_not_well_formed() {
        assert_eq!(path(json!({ "type": "browse", "browseId": "../../account/delete" })), None);
        assert_eq!(path(json!({ "type": "browse", "browseId": "FEmusic_home", "params": null })), None);
        assert_eq!(path(json!({ "type": "browse", "browseId": "FEmusic_home", "params": "" })), None);
        assert_eq!(path(json!({ "type": "browse", "browseId": "FEmusic_home\n" })), None);
        assert_eq!(path(json!({ "type": "unknown" })), None);
        assert_eq!(path(json!({ "type": "next", "videoId": "short" })), None);
        assert_eq!(path(json!({ "type": "rate", "videoId": ID, "rating": "SPAM" })), None);
        assert_eq!(path(json!("browse")), None);
        assert_eq!(path(json!(null)), None);
        assert_eq!(path(json!({ "type": "save", "playlistId": "PLabc", "saved": "yes" })), None);
        assert_eq!(path(json!({ "type": "subscribe", "channelId": "UCshort", "subscribed": true })), None);
    }

    #[test]
    fn actions_on_songs_and_pages() {
        assert_eq!(path(json!({ "type": "rate", "videoId": ID, "rating": "LIKE" })), Some("like/like"));
        assert_eq!(path(json!({ "type": "rate", "videoId": ID, "rating": "INDIFFERENT" })), Some("like/removelike"));
        assert_eq!(path(json!({ "type": "save", "playlistId": "PLabc", "saved": false })), Some("like/removelike"));
        let channel = format!("UC{}", "a".repeat(22));
        assert_eq!(
            path(json!({ "type": "subscribe", "channelId": channel, "subscribed": false })),
            Some("subscription/unsubscribe")
        );
        let ids: Vec<_> = (0..51).map(|_| ID).collect();
        assert_eq!(path(json!({ "type": "playlists", "videoIds": ids })), None);
        assert_eq!(path(json!({ "type": "playlists", "videoIds": [] })), None);
        assert_eq!(path(json!({ "type": "playlists", "videoIds": [ID] })), Some("playlist/get_add_to_playlist"));
    }

    #[test]
    fn playlist_actions_are_rebuilt_without_extra_fields() {
        let e = endpoint_for(&json!({
            "type": "editPlaylist",
            "playlistId": "PLabc",
            "actions": [
                { "action": "ACTION_ADD_VIDEO", "addedVideoId": ID, "evil": "x" },
                { "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": "  Mine  " },
                { "action": "ACTION_MOVE_VIDEO_BEFORE", "setVideoId": "abc" },
            ]
        }))
        .unwrap();
        assert_eq!(
            e.body["actions"],
            json!([
                { "action": "ACTION_ADD_VIDEO", "addedVideoId": ID },
                { "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": "Mine" },
                { "action": "ACTION_MOVE_VIDEO_BEFORE", "setVideoId": "abc" },
            ])
        );
        let bad = |action: Value| endpoint_for(&json!({ "type": "editPlaylist", "playlistId": "PLabc", "actions": [action] }));
        assert!(bad(json!({ "action": "ACTION_DELETE_EVERYTHING" })).is_none());
        assert!(bad(json!({ "action": "ACTION_SET_PLAYLIST_PRIVACY", "playlistPrivacy": "WORLD" })).is_none());
        assert!(bad(json!({ "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": "a\u{0}b" })).is_none());
        assert!(bad(json!({ "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": "   " })).is_none());
    }

    #[test]
    fn new_playlists_start_private() {
        let e = endpoint_for(&json!({ "type": "createPlaylist", "title": " Road trip ", "videoIds": [ID] })).unwrap();
        assert_eq!(e.body, json!({ "title": "Road trip", "privacyStatus": "PRIVATE", "videoIds": [ID] }));
        let e = endpoint_for(&json!({ "type": "createPlaylist", "title": "Empty" })).unwrap();
        assert_eq!(e.body, json!({ "title": "Empty", "privacyStatus": "PRIVATE" }));
        assert!(endpoint_for(&json!({ "type": "createPlaylist", "title": "x", "videoIds": [] })).is_none());
        assert!(endpoint_for(&json!({ "type": "createPlaylist", "title": "x".repeat(151) })).is_none());
    }
}
