//! The account's cookies: kept in memory while the app runs and, between runs, in a file that is encrypted (AES-256-GCM)
//! with a key that lives in the operating system's own secret store (Windows Credential Manager, the macOS Keychain, the
//! Secret Service on Linux). Where there is no secret store, the session lasts until the app closes and nothing is written.

use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
    sync::Mutex,
};

use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng},
    Aes256Gcm, Key, Nonce,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use cookie_store::CookieStore;
use reqwest::{cookie::CookieStore as ReqwestCookieStore, header::HeaderValue, Url};

/// What the account's requests send and receive cookies through, as a browser's own jar would.
#[derive(Default)]
pub struct Jar {
    inner: Mutex<CookieStore>,
}

impl Jar {
    pub fn with(store: CookieStore) -> Self {
        Self { inner: Mutex::new(store) }
    }

    pub fn lock<T>(&self, f: impl FnOnce(&mut CookieStore) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The cookies a request to this address would carry, as (name, value).
    pub fn for_url(&self, url: &Url) -> Vec<(String, String)> {
        self.lock(|store| store.get_request_values(url).map(|(n, v)| (n.to_owned(), v.to_owned())).collect())
    }
}

impl ReqwestCookieStore for Jar {
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        let cookies: Vec<_> = headers
            .filter_map(|value| value.to_str().ok())
            .filter_map(|value| cookie_store::RawCookie::parse(value.to_owned()).ok())
            .collect();
        self.lock(|store| store.store_response_cookies(cookies.into_iter(), url));
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        let header = self.for_url(url).iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; ");
        if header.is_empty() {
            None
        } else {
            HeaderValue::from_str(&header).ok()
        }
    }
}

const MAGIC: &[u8; 4] = b"HMY1";
const KEYRING_SERVICE: &str = "com.tnfangel.harmony";
const KEYRING_USER: &str = "account-session-key";

/// Where the session is kept between runs.
pub struct Vault {
    path: PathBuf,
    key: Key<Aes256Gcm>,
}

impl Vault {
    /// With the key from the operating system's secret store (made the first time), or None when it has none.
    pub fn os(path: PathBuf) -> Option<Self> {
        match os_key(KEYRING_SERVICE) {
            Ok(key) => Some(Self { path, key }),
            Err(error) => {
                log::warn!("No secret store for the account's session key, so it is not kept between runs: {error}");
                None
            }
        }
    }

    #[cfg(test)]
    fn with_key(path: PathBuf, key: [u8; 32]) -> Self {
        Self { path, key: key.into() }
    }

    /// The saved session, or None when there is none or it can't be read (a different key, a damaged file).
    pub fn load(&self) -> Option<CookieStore> {
        let bytes = fs::read(&self.path).ok()?;
        let body = bytes.strip_prefix(MAGIC.as_slice())?;
        if body.len() < 12 {
            return None;
        }
        let (nonce, ciphertext) = body.split_at(12);
        let plain = Aes256Gcm::new(&self.key).decrypt(Nonce::from_slice(nonce), ciphertext).ok()?;
        cookie_store::serde::json::load(plain.as_slice()).ok()
    }

    pub fn save(&self, store: &CookieStore) -> io::Result<()> {
        let mut plain = Vec::new();
        cookie_store::serde::json::save(store, &mut plain).map_err(|e| io::Error::other(e.to_string()))?;
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext =
            Aes256Gcm::new(&self.key).encrypt(&nonce, plain.as_slice()).map_err(|_| io::Error::other("encryption failed"))?;

        let mut out = Vec::with_capacity(4 + 12 + ciphertext.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);

        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        // Written aside and moved into place, so a crash can't leave half a file.
        let temp = self.path.with_extension("tmp");
        let mut file = fs::File::create(&temp)?;
        file.write_all(&out)?;
        file.sync_all()?;
        fs::rename(&temp, &self.path)
    }

    pub fn erase(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn os_key(service: &str) -> Result<Key<Aes256Gcm>, String> {
    let entry = keyring::Entry::new(service, KEYRING_USER).map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(stored) => {
            let bytes = STANDARD.decode(stored).map_err(|e| e.to_string())?;
            <[u8; 32]>::try_from(bytes.as_slice()).map(Key::<Aes256Gcm>::from).map_err(|_| "the stored key is damaged".to_owned())
        }
        Err(keyring::Error::NoEntry) => {
            let key = Aes256Gcm::generate_key(&mut OsRng);
            entry.set_password(&STANDARD.encode(key)).map_err(|e| e.to_string())?;
            Ok(key)
        }
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cookie_store::RawCookie;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn sample() -> CookieStore {
        let mut store = CookieStore::default();
        let cookie = RawCookie::build(("SAPISID", "secret-value"))
            .domain("youtube.com")
            .path("/")
            .secure(true)
            .max_age(cookie::time::Duration::days(30))
            .build();
        store.insert_raw(&cookie, &url("https://music.youtube.com/")).unwrap();
        store
    }

    #[test]
    fn the_jar_sends_cookies_to_subdomains_only_over_https() {
        let jar = Jar::with(sample());
        assert_eq!(jar.for_url(&url("https://music.youtube.com/")), vec![("SAPISID".to_owned(), "secret-value".to_owned())]);
        assert!(jar.for_url(&url("http://music.youtube.com/")).is_empty());
        assert!(jar.for_url(&url("https://example.com/")).is_empty());
        assert_eq!(jar.cookies(&url("https://www.youtube.com/")).unwrap(), "SAPISID=secret-value");
    }

    #[test]
    fn the_jar_takes_cookies_from_responses() {
        let jar = Jar::default();
        let headers = [HeaderValue::from_static("__Secure-1PSIDTS=abc; Domain=youtube.com; Path=/; Secure; Max-Age=3600")];
        jar.set_cookies(&mut headers.iter(), &url("https://accounts.youtube.com/RotateCookies"));
        assert_eq!(jar.for_url(&url("https://music.youtube.com/")).len(), 1);
    }

    #[test]
    fn a_saved_session_comes_back_and_is_not_readable_on_disk() {
        let dir = std::env::temp_dir().join(format!("harmony-vault-{}", std::process::id()));
        let vault = Vault::with_key(dir.join("account.session"), [7; 32]);
        vault.save(&sample()).unwrap();

        let raw = fs::read(dir.join("account.session")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("secret-value"));
        assert!(!String::from_utf8_lossy(&raw).contains("SAPISID"));

        let loaded = vault.load().expect("loads");
        assert_eq!(Jar::with(loaded).for_url(&url("https://music.youtube.com/")).len(), 1);

        // Another key, or a damaged file, gives nothing rather than something wrong.
        assert!(Vault::with_key(dir.join("account.session"), [8; 32]).load().is_none());
        let mut damaged = raw.clone();
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(dir.join("account.session"), damaged).unwrap();
        assert!(vault.load().is_none());

        vault.erase();
        assert!(vault.load().is_none());
        let _ = fs::remove_dir_all(dir);
    }
}
