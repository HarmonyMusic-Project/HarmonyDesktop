//! Signing in with Google and asking YouTube Music as the account, the way Lily does: signing in happens in the system's own
//! browser engine through a small helper program (see `helper`). The YouTube session it hands back is kept in a store of the
//! app's own that the operating system protects (see `store`), and is used to ask YouTube Music for what belongs to the
//! account (the home feed, the library). It never leaves this process: the page can only make the few requests listed in
//! `calls`, and is given YouTube's answers, never the cookies. Port of the Electron build's account.ts.

mod calls;
mod helper;
mod store;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use cookie_store::{CookieStore, RawCookie};
use rand::Rng;
use reqwest::Url;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tokio::sync::OnceCell;

pub use helper::BrowserCookie;
use store::{Jar, Vault};

const MUSIC: &str = "https://music.youtube.com";
/// A signed-in session has one of these.
const SESSION_COOKIES: [&str; 2] = ["SAPISID", "__Secure-3PAPISID"];
/// What the app says it is when it asks YouTube Music for the account's things.
const API_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
const BUILT_IN_VERSION: &str = "1.20251201.01.00";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const RENEW_EVERY: Duration = Duration::from_secs(30 * 60);
/// A session cookie ends with the browser, but a person who signed in expects to still be signed in tomorrow.
const SESSION_COOKIE_KEPT: cookie::time::Duration = cookie::time::Duration::days(30);
/// Saving after every request would be a lot of writing: a changed session is saved at most this often.
const SAVE_AT_MOST_EVERY: Duration = Duration::from_secs(60);

pub struct Account {
    jar: Arc<Jar>,
    client: reqwest::Client,
    vault: Option<Vault>,
    last_saved: Mutex<Option<Instant>>,
    signing_in: tokio::sync::Mutex<()>,
    version: OnceCell<String>,
}

fn is_youtube(domain: &str) -> bool {
    let host = domain.trim_start_matches('.');
    host == "youtube.com" || host.ends_with(".youtube.com")
}

fn music_url() -> Url {
    Url::parse(&format!("{MUSIC}/")).expect("music url")
}

/// The `Authorization` header a signed-in YouTube page sends: a hash of its session cookie, the time and the site.
pub fn authorization(cookies: &[(String, String)], now_seconds: u64) -> Option<String> {
    let value = |name: &str| cookies.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let hash = |id: &str| {
        let digest = Sha1::digest(format!("{now_seconds} {id} {MUSIC}").as_bytes());
        format!("{now_seconds}_{}", digest.iter().map(|b| format!("{b:02x}")).collect::<String>())
    };

    let mut parts = Vec::new();
    if let Some(main) = value("SAPISID").or_else(|| value("__Secure-3PAPISID")) {
        parts.push(format!("SAPISIDHASH {}", hash(main)));
    }
    if let Some(first) = value("__Secure-1PAPISID") {
        parts.push(format!("SAPISID1PHASH {}", hash(first)));
    }
    if let Some(third) = value("__Secure-3PAPISID") {
        parts.push(format!("SAPISID3PHASH {}", hash(third)));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn refused() -> Value {
    json!({ "ok": false, "reason": "refused" })
}

fn signed_out(status: Option<u16>) -> Value {
    match status {
        Some(status) => json!({ "ok": false, "reason": "signed-out", "status": status }),
        None => json!({ "ok": false, "reason": "signed-out" }),
    }
}

fn failed(status: Option<u16>) -> Value {
    match status {
        Some(status) => json!({ "ok": false, "reason": "failed", "status": status }),
        None => json!({ "ok": false, "reason": "failed" }),
    }
}

impl Account {
    /// `dir` is where the encrypted session is kept between runs.
    pub fn new(dir: PathBuf) -> Self {
        let vault = Vault::os(dir.join("account.session"));
        let saved = vault.as_ref().and_then(Vault::load).unwrap_or_else(CookieStore::default);
        Self::with(vault, saved)
    }

    fn with(vault: Option<Vault>, saved: CookieStore) -> Self {
        let jar = Arc::new(Jar::with(saved));
        let client = reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("http client");
        Self {
            jar,
            client,
            vault,
            last_saved: Mutex::new(None),
            signing_in: tokio::sync::Mutex::new(()),
            version: OnceCell::new(),
        }
    }

    /// Whether signing in is possible here: only where the helper is, which is 64-bit Windows and 64-bit Linux.
    pub fn can_sign_in(&self) -> bool {
        helper::path().is_some()
    }

    pub fn is_signed_in(&self) -> bool {
        self.jar.for_url(&music_url()).iter().any(|(name, _)| SESSION_COOKIES.contains(&name.as_str()))
    }

    /// Saves the session, unless it was saved a moment ago and `force` is not set.
    fn persist(&self, force: bool) {
        let Some(vault) = &self.vault else { return };
        let mut last = self.last_saved.lock().unwrap_or_else(|e| e.into_inner());
        if !force && last.is_some_and(|at| at.elapsed() < SAVE_AT_MOST_EVERY) {
            return;
        }
        *last = Some(Instant::now());
        if let Err(error) = self.jar.lock(|store| vault.save(store)) {
            log::warn!("Could not save the account's session: {error}");
        }
    }

    /// Takes the YouTube cookies of a browser's sign-in into the app's own session. Only YouTube's: nothing else is needed.
    fn import_cookies(&self, cookies: &[BrowserCookie]) {
        let mut taken = 0;
        for cookie in cookies.iter().filter(|c| is_youtube(&c.domain)) {
            let host = cookie.domain.trim_start_matches('.');
            let Ok(url) = Url::parse(&format!("https://{host}{}", cookie.path)) else { continue };
            let mut raw = RawCookie::build((cookie.name.clone(), cookie.value.clone()))
                .path(cookie.path.clone())
                .secure(cookie.secure)
                .http_only(cookie.http_only);
            // The helper can't say whether a cookie is for the host alone or for every subdomain (its cookie reader drops
            // the dot that tells them apart), so each is taken for the whole site, which covers both. A __Host- cookie
            // may not name a domain at all.
            if !cookie.name.starts_with("__Host-") {
                raw = raw.domain(host.to_owned());
            }
            raw = match cookie.expires {
                seconds if seconds > 0 => match cookie::time::OffsetDateTime::from_unix_timestamp(seconds) {
                    Ok(at) => raw.expires(at),
                    Err(_) => raw.max_age(SESSION_COOKIE_KEPT),
                },
                _ => raw.max_age(SESSION_COOKIE_KEPT),
            };
            raw = match cookie.same_site.as_deref() {
                Some("Strict") => raw.same_site(cookie::SameSite::Strict),
                Some("Lax") => raw.same_site(cookie::SameSite::Lax),
                Some("None") => raw.same_site(cookie::SameSite::None),
                _ => raw,
            };
            match self.jar.lock(|store| store.insert_raw(&raw.build(), &url)) {
                Ok(_) => taken += 1,
                Err(error) => log::warn!("A cookie of the sign-in was not taken ({}): {error}", cookie.name),
            }
        }
        // Names only, never values: enough to see what arrived.
        let names: Vec<_> = cookies.iter().filter(|c| is_youtube(&c.domain)).map(|c| c.name.as_str()).collect();
        log::info!("Sign-in: {} cookies from the helper, {taken} YouTube ones taken: {}", cookies.len(), names.join(", "));
    }

    /// Opens Google's sign-in and says whether the person ended up signed in.
    pub async fn sign_in(&self) -> bool {
        // A second request while one is open waits for it and gives its answer.
        let Ok(_open) = self.signing_in.try_lock() else {
            let _ = self.signing_in.lock().await;
            return self.is_signed_in();
        };
        let Some(cookies) = helper::sign_in().await else { return false };
        self.import_cookies(&cookies);
        self.persist(true);
        self.is_signed_in()
    }

    /// Signs in with cookies the person pasted from their own browser, once YouTube Music has answered to them as an account.
    /// Says "ok", "invalid" (YouTube does not take them as a signed-in account) or "failed" (it could not be asked). Whatever
    /// session there was is kept when they are not taken. The cookies are never logged.
    pub async fn sign_in_with_cookies(&self, cookies: &[BrowserCookie]) -> &'static str {
        const MAX_COOKIES: usize = 200;
        let sane = |text: &str| text.len() <= 4096 && !text.chars().any(|c| c.is_control());
        if cookies.is_empty()
            || cookies.len() > MAX_COOKIES
            || !cookies.iter().all(|c| sane(&c.name) && sane(&c.value) && sane(&c.path) && sane(&c.domain) && !c.name.is_empty())
        {
            return "invalid";
        }
        let Ok(_open) = self.signing_in.try_lock() else { return "failed" };

        let before = self.jar.lock(|store| store.clone());
        self.jar.lock(|store| store.clear());
        self.import_cookies(cookies);

        let verdict = if !self.is_signed_in() {
            "invalid"
        } else {
            match self.ask(&json!({ "type": "accountMenu" })).await {
                answer if answer["ok"] == true => {
                    let signed = answer["json"]["responseContext"]["serviceTrackingParams"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|group| group["params"].as_array().into_iter().flatten())
                        .find(|param| param["key"] == "logged_in")
                        .is_some_and(|param| param["value"] == "1");
                    if signed { "ok" } else { "invalid" }
                }
                answer if answer["reason"] == "signed-out" => "invalid",
                _ => "failed",
            }
        };

        if verdict != "ok" {
            self.jar.lock(|store| *store = before);
        }
        self.persist(true);
        verdict
    }

    /// Forgets the session here. Google's own sign-in elsewhere is left alone.
    pub fn sign_out(&self) {
        self.jar.lock(|store| store.clear());
        if let Some(vault) = &self.vault {
            vault.erase();
        }
    }

    fn authorization(&self) -> Option<String> {
        authorization(&self.jar.for_url(&music_url()), now_seconds())
    }

    /// YouTube turns away versions that fall far behind, so the live one is read from the site once per run.
    async fn client_version(&self) -> &str {
        self.version
            .get_or_init(|| async {
                let read = async {
                    let page = self.client.get(music_url()).timeout(Duration::from_secs(10)).send().await.ok()?.text().await.ok()?;
                    let page = &page[..page.len().min(2 << 20)];
                    let marker = "\"INNERTUBE_CLIENT_VERSION\":\"";
                    let rest = &page[page.find(marker)? + marker.len()..];
                    let version = &rest[..rest.find('"')?];
                    let valid = regex::Regex::new(r"^\d\.\d{8}\.\d{2}\.\d{2}$").ok()?.is_match(version);
                    valid.then(|| version.to_owned())
                };
                read.await.unwrap_or_else(|| BUILT_IN_VERSION.to_owned())
            })
            .await
    }

    fn post(&self, url: String, auth: &str) -> reqwest::RequestBuilder {
        self.client
            .post(url)
            .timeout(REQUEST_TIMEOUT)
            .header("user-agent", API_USER_AGENT)
            .header("authorization", auth)
            .header("x-goog-authuser", "0")
            .header("x-origin", MUSIC)
            .header("origin", MUSIC)
            .header("referer", format!("{MUSIC}/"))
            .header("accept-language", "en-US,en;q=0.9")
    }

    async fn context(&self) -> Value {
        json!({ "client": { "clientName": "WEB_REMIX", "clientVersion": self.client_version().await, "hl": "en", "gl": "US" } })
    }

    /// One request as the account. The answer is `{ ok: true, json }` or `{ ok: false, reason, status? }`.
    pub async fn ask(&self, call: &Value) -> Value {
        if call.get("type").and_then(Value::as_str) == Some("playReport") {
            return self.report_play(call.get("videoId")).await;
        }
        let Some(endpoint) = calls::endpoint_for(call) else { return refused() };
        let Some(auth) = self.authorization() else { return signed_out(None) };

        let mut body = json!({ "context": self.context().await });
        if let (Some(into), Some(from)) = (body.as_object_mut(), endpoint.body.as_object()) {
            into.extend(from.clone());
        }
        let url = format!("{MUSIC}/youtubei/v1/{}?prettyPrint=false{}", endpoint.path, endpoint.query);

        let response = match self.post(url, &auth).json(&body).send().await {
            Ok(response) => response,
            Err(error) => {
                log::warn!("The account request failed: {error}");
                return failed(None);
            }
        };
        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            log::warn!("YouTube Music turned the account's request away with {status}");
            return signed_out(Some(status));
        }
        if !response.status().is_success() {
            log::warn!("YouTube Music answered the account's request with {status}");
            return failed(Some(status));
        }
        let json: Value = match response.json().await {
            Ok(json) => json,
            Err(error) => {
                log::warn!("The account request failed: {error}");
                return failed(None);
            }
        };

        // What the answer says about who asked.
        let logged_in = json["responseContext"]["serviceTrackingParams"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|group| group["params"].as_array().into_iter().flatten())
            .find(|param| param["key"] == "logged_in")
            .and_then(|param| param["value"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "not said".to_owned());
        let kind = call["type"].as_str().unwrap_or_default();
        let browse = call["browseId"].as_str().map(|id| format!(" {id}")).unwrap_or_default();
        log::info!("Account request {kind}{browse}: {status}, logged_in={logged_in}");
        self.persist(false);
        json!({ "ok": true, "json": json })
    }

    /// Adds a song to the account's YouTube history the way YouTube Music's player does: the account's player answer for
    /// the song carries a stats address, which is then requested with the session. Nothing else of the answer is used.
    async fn report_play(&self, video_id: Option<&Value>) -> Value {
        let Some(video_id) = video_id.and_then(Value::as_str).filter(|id| calls::is_video_id(id)) else {
            return refused();
        };
        let Some(auth) = self.authorization() else { return signed_out(None) };

        let body = json!({ "context": self.context().await, "videoId": video_id });
        let url = format!("{MUSIC}/youtubei/v1/player?prettyPrint=false");
        let response = match self.post(url, &auth).json(&body).send().await {
            Ok(response) => response,
            Err(error) => {
                log::warn!("Reporting a play failed: {error}");
                return failed(None);
            }
        };
        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            return signed_out(Some(status));
        }
        if !response.status().is_success() {
            return failed(Some(status));
        }
        let Ok(json) = response.json::<Value>().await else { return failed(None) };
        let Some(base) = json["playbackTracking"]["videostatsPlaybackUrl"]["baseUrl"].as_str() else {
            return failed(None);
        };

        let Ok(mut url) = Url::parse(base) else { return failed(None) };
        // The session goes only to YouTube itself.
        if url.scheme() != "https" || !url.host_str().is_some_and(is_youtube) {
            return refused();
        }
        let kept: Vec<(String, String)> =
            url.query_pairs().filter(|(k, _)| !["ver", "c", "cpn"].contains(&k.as_ref())).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        url.query_pairs_mut()
            .clear()
            .extend_pairs(kept)
            .append_pair("ver", "2")
            .append_pair("c", "WEB_REMIX")
            .append_pair("cpn", &play_nonce());

        let ping = self
            .client
            .get(url)
            .timeout(Duration::from_secs(15))
            .header("user-agent", API_USER_AGENT)
            .header("origin", MUSIC)
            .header("referer", format!("{MUSIC}/"))
            .send()
            .await;
        match ping {
            Ok(ping) if ping.status().is_success() => json!({ "ok": true, "json": { "reported": true } }),
            Ok(ping) => {
                log::warn!("YouTube's stats address answered a play with {}", ping.status());
                failed(Some(ping.status().as_u16()))
            }
            Err(error) => {
                log::warn!("Reporting a play failed: {error}");
                failed(None)
            }
        }
    }

    /// Google swaps the short-lived part of a session now and then, which an open YouTube page asks for itself. Nothing
    /// here is a page, so this asks the same way, and the session carries on.
    pub async fn renew(&self) {
        if !self.is_signed_in() {
            return;
        }
        let result = self
            .client
            .post("https://accounts.youtube.com/RotateCookies")
            .timeout(Duration::from_secs(15))
            .header("content-type", "application/json")
            .header("origin", "https://accounts.youtube.com")
            .body(r#"[000,"-0000000000000000000"]"#)
            .send()
            .await;
        match result {
            Ok(response) if response.status().is_success() => self.persist(true),
            Ok(response) => log::warn!("Renewing the Google session returned {}", response.status()),
            Err(error) => log::warn!("Renewing the Google session failed: {error}"),
        }
    }

    /// Renews now, and again every half hour. Call once, when the app starts.
    pub async fn keep_alive(&self) {
        loop {
            self.renew().await;
            tokio::time::sleep(RENEW_EVERY).await;
        }
    }
}

/// A random nonce naming one play, as YouTube's player makes (16 characters of the URL-safe alphabet).
fn play_nonce() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut rng = rand::thread_rng();
    (0..16).map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str) -> (String, String) {
        (name.to_owned(), value.to_owned())
    }

    #[test]
    fn authorization_matches_the_electron_build() {
        // Computed with the TypeScript version's own code (Node's crypto) for the same inputs.
        let cookies = [cookie("SAPISID", "abc123"), cookie("__Secure-1PAPISID", "first"), cookie("__Secure-3PAPISID", "third")];
        assert_eq!(authorization(&cookies, 1_700_000_000).as_deref(), Some(EXPECTED_ALL));
        assert_eq!(authorization(&[cookie("__Secure-3PAPISID", "third")], 1_700_000_000).as_deref(), Some(EXPECTED_THIRD_ONLY));
        assert_eq!(authorization(&[cookie("SID", "x")], 1_700_000_000), None);
    }

    #[test]
    fn only_youtube_cookies_are_wanted() {
        assert!(is_youtube(".youtube.com"));
        assert!(is_youtube("music.youtube.com"));
        assert!(!is_youtube(".google.com"));
        assert!(!is_youtube("notyoutube.com"));
        assert!(!is_youtube("youtube.com.evil.example"));
    }

    #[test]
    fn nonces_look_like_youtubes() {
        let nonce = play_nonce();
        assert_eq!(nonce.len(), 16);
        assert!(nonce.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    }

    fn browser(name: &str, domain: &str, expires: i64) -> BrowserCookie {
        BrowserCookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            path: "/".into(),
            expires,
            http_only: true,
            secure: true,
            same_site: None,
        }
    }

    #[tokio::test]
    async fn a_session_from_the_helper_signs_in_and_out_and_gives_nothing_to_others() {
        let account = Account::with(None, CookieStore::default());
        assert!(!account.is_signed_in());
        // Not signed in: asking says so without going anywhere.
        assert_eq!(account.ask(&json!({ "type": "accountMenu" })).await, json!({ "ok": false, "reason": "signed-out" }));
        assert_eq!(account.ask(&json!({ "type": "nope" })).await, json!({ "ok": false, "reason": "refused" }));

        let in_a_year = now_seconds() as i64 + 365 * 24 * 3600;
        account.import_cookies(&[
            browser("SAPISID", ".youtube.com", in_a_year),
            browser("__Secure-3PAPISID", ".youtube.com", -1),
            browser("__Host-GAPS", "accounts.youtube.com", in_a_year),
            browser("NID", ".google.com", in_a_year),
        ]);
        assert!(account.is_signed_in());
        let names: Vec<_> = account.jar.for_url(&music_url()).into_iter().map(|(n, _)| n).collect();
        assert!(names.contains(&"SAPISID".to_owned()) && names.contains(&"__Secure-3PAPISID".to_owned()));
        // Not YouTube's, so not taken; and a __Host- cookie of another host does not go to this one.
        assert!(!names.contains(&"NID".to_owned()) && !names.contains(&"__Host-GAPS".to_owned()));

        account.sign_out();
        assert!(!account.is_signed_in());
    }

    #[tokio::test]
    async fn cookies_that_are_not_a_session_are_turned_down_and_the_old_session_stays() {
        let account = Account::with(None, CookieStore::default());
        account.import_cookies(&[browser("SAPISID", ".youtube.com", -1)]);
        assert!(account.is_signed_in());

        // No session cookie among them: refused without asking anyone, and what was signed in stays so.
        assert_eq!(account.sign_in_with_cookies(&[browser("HSID", ".youtube.com", -1)]).await, "invalid");
        assert!(account.is_signed_in());
        assert_eq!(account.sign_in_with_cookies(&[]).await, "invalid");
        let mut odd = browser("SAPISID", ".youtube.com", -1);
        odd.value = "a\nb".into();
        assert_eq!(account.sign_in_with_cookies(&[odd]).await, "invalid");
        assert!(account.is_signed_in());
    }

    const EXPECTED_ALL: &str = include_str!("../../tests/auth_all.txt");
    const EXPECTED_THIRD_ONLY: &str = include_str!("../../tests/auth_third.txt");
}
