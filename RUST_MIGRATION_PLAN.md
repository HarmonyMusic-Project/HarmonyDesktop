# Harmony Desktop: Electron → Rust migration plan

## 1. What Harmony Desktop actually is

About 1,700 lines of TypeScript. It is a thin native shell around the hosted web app (`https://harmony.tnfangel.com`, Next.js). All UI lives on the website, so **"looks the same" is nearly free**: the Rust app loads the same site in a webview.

| Electron piece (file) | Job | Rust equivalent |
|---|---|---|
| `index.ts` BrowserWindow, frameless, `backgroundThrottling:false` | Main window, dark `#000000` | `tauri::WebviewWindow` (`decorations(false)`) |
| `pages/partials/titlebar.ts` | Injected JS custom titlebar (win/linux) | `initialization_script` (reuse the JS verbatim) |
| `preload/preload.ts` (`window.api`) | contextBridge: min/max/close, setActivity, `account.*` | `initialization_script` defining `window.api` over `invoke` |
| `ipcMain` handlers + `fromApp()` origin check | IPC, restricted to the app origin | Tauri commands plus a remote-URL capability scoped to the Harmony origins |
| `Tray` + context menu | Tray, play/pause/next/prev | `tauri::tray::TrayIconBuilder` |
| `requestSingleInstanceLock`, `second-instance`, `activate` | Single instance | `tauri-plugin-single-instance` |
| `setAsDefaultProtocolClient('harmony')` | `harmony://` | `tauri-plugin-deep-link` |
| `windowState.ts` | Persist size/pos/maximized | `tauri-plugin-window-state` (or port the ~70 lines) |
| `electron-updater` + `updater.ts` window | Auto-update with a progress window | `tauri-plugin-updater` + small progress window |
| `rpc.ts` (Discord RPC) | Rich presence | `discord-rich-presence` crate |
| `localAudio.ts` (`harmony-audio://` scheme, YouTube client fallback chain, range requests, `saveSong`) | Plays audio from the user's own connection, falls back to the server | `register_asynchronous_uri_scheme_protocol` + `reqwest` (streaming, Range) |
| `webRequest.onBeforeSendHeaders` adding `Origin: *` | Header tweak | Handle inside the audio protocol handler; may need a proxy for other requests (see risks) |
| `account.ts` (cookie jar in `persist:google-account`, SAPISIDHASH, innertube calls) | Signed-in YouTube Music requests | `reqwest` + `cookie_store`; session persisted in an OS-encrypted store (DPAPI / Keychain / Secret Service via `keyring`) |
| `signInHelper.ts` + `native/signin` | **Already Rust**, wry + tao, WebView2 | Becomes a second window in the same binary (or stays a sidecar at first) |

Notable: `native/signin` already uses `wry` and `tao`, the exact stack Tauri is built on. The team already has Rust webview experience.

## 2. How people migrate, and which path fits

Sources reviewed (web search; several are personal blog posts, so treat their numbers as anecdotal):
- [Electron→Tauri migration write-up (DEV)](https://dev.to/demonazgh/i-rewrote-my-electron-app-in-tauri-and-cut-the-installer-from-120mb-to-8mb-heres-what-actually-40lh)
- [Tauri vs Electron comparison and migration guide (LogRocket)](https://blog.logrocket.com/tauri-electron-comparison-migration-guide)
- [Lessons from migrating 10 apps, Tauri v1→v2 (DEV)](https://dev.to/hiyoyok/tauri-v1-to-v2-lessons-from-migrating-10-production-apps-2n58)
- [Five months after switching from Electron to Tauri (Fluxzy)](https://fooqux.com/article/5059)
- [Tauri's CEF bindings (tauri-apps/cef-rs)](https://docsearch.algolia.com/mcp/docs/repo/tauri-apps/cef-rs)
- [Tauri WebRTC/media on WebKitGTK discussion](https://github.com/tauri-apps/tauri/discussions/8426)

Common patterns:
1. **Keep the frontend, replace the Node main process with Rust.** This is the dominant approach, and Tauri is the standard vehicle. It is exactly our situation, since the frontend is a hosted site.
2. **Strangler / incremental:** start with the app that has the smallest IPC surface, prove the pattern, then wrap shared APIs. Ours is small (about 8 IPC channels).
3. **Map `ipcMain.handle` → `#[tauri::command]`, and `webContents.send` → events.**
4. **Known downsides:** system webview differences (WebView2 on Windows is Chromium, so fine; WKWebView on macOS and WebKitGTK on Linux are not), lost Chromium DevTools parity, GStreamer/codec issues on WebKitGTK, and sidecar binaries needing target-triple filenames.

Options considered:

| Option | Looks identical? | Size/RAM | Verdict |
|---|---|---|---|
| **Tauri 2 + system webview (wry)** | Windows: yes (WebView2 is Chromium). macOS/Linux: very close, but WebKit | Smallest | **Recommended**, see the Linux caveat below |
| Tauri 2 + CEF runtime (`cef-rs`) | Pixel-identical everywhere | Big again (about Electron-size) | Fallback for Linux or macOS only if WebKit is unacceptable; the CEF runtime is newer and less proven, so verify its maturity before committing |
| Raw `wry` + `tao` (no Tauri) | Same as Tauri | Smallest | More hand-written plumbing (updater, bundler, tray); the existing helper already shows it works. Only if we want zero Tauri framework code |
| Native Rust UI (egui/Slint/Dioxus-native) | **No**: would require rebuilding the entire Next.js UI | Small | Rejected: contradicts "look the same" and would be a full rewrite of the web app |
| Servo | Not production-ready for a media app | n/a | Rejected |

**Decision: Tauri 2, Windows first.** The player UI is the website, so no UI is rewritten.

## 3. Key risks (verify early, in the spike)

1. **Audio path (highest risk).** The site reads audio for its "sound wave" (`readableAudio`, CORS `*` on the custom scheme). Custom schemes have per-platform URLs in Tauri (`http://harmony-audio.localhost` on Windows/Android, `harmony-audio://` elsewhere); the site's redirect logic must tolerate that. Needs Range support and correct `Content-Length` on 206s (already handled in the TS; port the logic).
2. **Header rewriting.** Electron's `onBeforeSendHeaders` has no direct wry equivalent. Check whether the `Origin: *` hack is still needed once audio is routed through our own handler; if other site requests need it, route them through a proxy command or a local scheme.
3. **Remote-origin IPC security.** Tauri commands must be exposed to the remote origin through capabilities (`remote.urls`) limited to `https://harmony.tnfangel.com` (plus `localhost:3000` in dev). Keep the equivalent of `fromApp()`. Audit that account cookies never reach the page (current design rule).
4. **Linux/macOS rendering and media.** WebKitGTK and WKWebView differ from Chromium (codecs, Web Audio, CSS edge cases). Mitigate with a CI visual comparison. The CEF runtime is the escape hatch.
5. **Backgrounding.** `backgroundThrottling:false` matters because music plays from the tray. WebView2 can suspend hidden webviews: test with the window hidden (set `ICoreWebView2Controller` visibility handling / avoid `TrySuspend`; verify audio keeps playing from the tray).
6. **Auto-update continuity.** Existing users are on `electron-updater` feeds (`latest.yml`, NSIS). The first Rust build must be delivered through that feed as an NSIS installer that replaces the Electron install (same `appId`/install dir/protocol), after which the Tauri updater takes over.
7. **Sign-in helper.** Currently a separate `.exe` with WebView2 so Google accepts it. Keep it as a sidecar in phase 1 (zero risk), then fold it into the main binary as a second webview window with an isolated data directory.

## 4. Target architecture

```
harmony-desktop/            (Cargo workspace)
  src-tauri/
    src/main.rs              app setup, single-instance, deep-link, tray, updater
    src/window.rs            main window, state, close-to-tray, titlebar/api scripts
    src/commands.rs          window controls, set_activity, account_* commands
    src/audio.rs             harmony-audio scheme: YouTube client chain, cache, Range, download
    src/account.rs           cookie store, SAPISIDHASH, innertube calls, allowed-call enum
    src/rpc.rs               Discord RPC with reconnect
    capabilities/default.json  remote-URL scoped permissions
    scripts/titlebar.js, api.js   injected scripts (ported from TS strings)
  crates/signin/             existing harmony-signin (sidecar → later module)
```

Crates: `tauri` 2, `tauri-plugin-{single-instance,deep-link,updater,window-state,dialog,opener,log}`, `reqwest` (rustls, streaming), `tokio`, `serde`, `sha1`, `keyring`, `discord-rich-presence`.

## 5. Phases

**Phase 0: Baseline (½ day).** Record today's numbers: installer size, idle RAM, cold-start time, and screenshots of the main, error and updater windows. Define the parity checklist from the table in section 1.

**Phase 1: Skeleton + visual parity (1–2 days).**
Tauri project, frameless dark window loading the site, injected titlebar and `window.api` shim (min/max/close, `reload`), window-state, single-instance, tray with the full menu, close-to-tray, dev URL switch. Port the error and updater pages as bundled HTML.
*Exit:* screenshot diff versus baseline is clean on Windows.

**Phase 2: Integrations (2–3 days).**
Discord RPC (`set-activity`), deep link `harmony://`, downloads (`saveSong`: save dialog + stream to file + reveal in folder), `playerCommand` via `window.eval`, open-external handling for `http/https/mailto`.

**Phase 3: Audio scheme (3–5 days). The riskiest step.**
Port `localAudio.ts`: client chain, visitor data, itag preference, URL cache with expiry, fallback to `harmony-streaming.tnfangel.com`, Range/206/Content-Length fixes. Coordinate any needed URL change in the web app (`Harmony/` repo). Test seeking, long tracks, hidden-window playback, and the sound-wave visualizer.

**Phase 4: Account (3–4 days).**
Port `account.ts`: encrypted session storage, `SAPISIDHASH` auth, allow-listed `ask(call)` enum, live client-version scrape, keep-alive. Sidecar `harmony-signin` retained, with the target-triple naming Tauri requires. Keep the origin allow-list on every command.

**Phase 5: Packaging + updates (2–3 days).**
NSIS installer (same `appId`, product name, icon, protocol), updater signing keys, a release channel that bridges Electron users (publish `latest.yml` pointing at the new NSIS installer one final time), then switch to the Tauri updater manifest. Linux AppImage/deb/rpm (bundle media framework for AppImage), macOS only if desired.

**Phase 6: Hardening + rollout (ongoing).**
Soak test (8+ hours playback, tray use), crash logging, beta channel, then stable. Keep the Electron build in releases for one cycle as a rollback.

Rough total: **2–3 weeks** for one developer, Windows first, with Linux following after the WebKitGTK media check.

## 5b. Linux support (required)

Linux is where the system-webview approach is weakest, so it gets its own early gate instead of coming last.

**The problem.** Tauri on Linux uses WebKitGTK, not Chromium. The site's audio (AAC/m4a from YouTube, Web Audio for the sound wave, Range seeking) and CSS must be proven on it. The web-search results showed recurring WebKitGTK media problems (codecs, GStreamer plugins, autoplay settings, version-specific regressions), so don't assume it works.

**Gate: Linux spike in Phase 1 (1–2 days).** Run the skeleton on Ubuntu 24.04 (GNOME, Wayland and X11), Fedora, and one Arch/KDE machine. Test:
1. The site renders the same (screenshot diff against Windows).
2. A m4a track plays, seeks, and the visualizer reads the audio (needs `gst-plugins-good` and `gst-libav`; check what a stock install has).
3. Audio keeps playing with the window hidden to the tray.
4. Frameless window: drag, resize edges, and snapping work with the injected titlebar.

**Decision rule.** If 1–4 pass on the common distros, ship WebKitGTK (small, same as Windows). If playback or the visualizer fail and can't be fixed by dependencies or settings, use the CEF runtime (`cef-rs`) **for Linux only** (about Electron-sized, but identical to today's Chromium). Windows stays on WebView2. Confirm CEF's maturity at that point; I did not verify it.

**Linux-specific work:**
- **Packaging:** AppImage, deb, rpm as today. deb/rpm must declare `webkit2gtk-4.1`, GTK3, `libayatana-appindicator`, and the GStreamer plugins as dependencies. For the AppImage, bundle the media framework (Tauri's AppImage option for this) so it doesn't depend on the host.
- **Tray:** needs libayatana-appindicator; GNOME needs the AppIndicator extension for tray icons to show at all. Keep the current rule "no tray, closing quits" (`createTray` failure path) so users aren't stranded. Today's Electron build forces GTK 3 for the same reason; Tauri/wry is GTK 3 already.
- **Sign-in helper:** already supports Linux via WebKitGTK (`wry` `WebViewBuilderExtUnix`). Ship it as a sidecar with the target-triple name `harmony-signin-x86_64-unknown-linux-gnu`. Google acceptance of WebKitGTK sign-in must be re-tested.
- **Deep links and single instance:** `harmony://` is registered through the `.desktop` file (the AppImage needs registering on first run); single-instance uses D-Bus.
- **Wayland:** test window-state restore and positioning (Wayland doesn't let apps set their own position), and the custom titlebar drag.
- **Updates:** the Tauri updater supports AppImage; deb and rpm users would need to update through a package source or by downloading a new package. `electron-updater` handles those today, so this is a regression to decide on (e.g. an APT/RPM repo, or "update available" notice that links to the download). Verify against the current Tauri updater docs.
- **CI:** build and run the parity checks on Linux runners (xvfb), not only Windows.
- **Architecture:** today's helper is x64 only; keep Linux x64 first, add arm64 later if wanted.

**Timeline impact:** about +1 week. If the CEF fallback is needed for Linux, add about +1–2 weeks for runtime integration and packaging.

## 6. Acceptance criteria

- Visually identical on Windows (pixel diff of main, error and updater windows within tolerance).
- Every IPC channel from the table in section 1 works from the site, and refuses other origins.
- Audio: gapless seeking, visualizer works, fallback to the server works.
- Sign-in, sign-out and account requests work; cookies never exposed to the page.
- Installer much smaller than Electron's; idle RAM measurably lower (measure, don't assume).
- Existing Electron installs auto-update into the Rust build.

## 7. Open questions for the owner

1. ~~Which platforms must ship in v1?~~ Answered: Windows and Linux (x64). macOS is not in scope.
2. If WebKitGTK fails the Linux gate, accept the larger CEF-based build for Linux?
3. OK to make a small change in the web app (`Harmony/`) for the audio scheme URL differences?
