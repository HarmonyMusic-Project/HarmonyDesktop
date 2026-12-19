# Harmony Desktop

The desktop app for [Harmony](https://harmony.tnfangel.com), written in Rust with [Tauri 2](https://tauri.app). It is a
thin native shell around the Harmony website: window and tray, Discord presence, downloads, audio straight from YouTube
(with the Harmony streaming server as backup), and Google sign-in.

- `src-tauri/` the app
- `native/signin/` the Google sign-in helper (shipped next to the app as a sidecar)
- `ui/` the pages bundled in the app (error page, updater)
- [RELEASING.md](RELEASING.md) how builds, channels and updates work

## Building

You need Rust, [Bun](https://bun.sh), and on Linux `libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev patchelf`.

```sh
bun install
bun run build     # builds the sign-in helper, then the app and its installers
```

`bun run dev` runs the app against the local website (`http://localhost:3000`).
