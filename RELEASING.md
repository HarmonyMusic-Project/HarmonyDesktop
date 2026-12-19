# Releasing Harmony Desktop (Tauri)

The app is in `src-tauri/`. The Electron build (Harmony 2) was removed from the repository once Harmony 3 shipped; its last
state is in the git history (the commit "feat(electron): account features") and its last release is `v2.2.0`.

## One-time setup

1. **Updater signing key.** Made with `bunx tauri signer generate -w ~/.tauri/harmony-updater.key`. The public half is in
   `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`). Add the private key to GitHub as the secret
   `TAURI_SIGNING_PRIVATE_KEY` and its password (empty if none) as `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
   **Back the key up.** If it is lost, installed apps can never be updated again.
2. **Linux build machine / CI:** `libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev patchelf rpm`.
3. Locally, build the sign-in sidecar before any build: `bun src-tauri/scripts/prepare-sidecar.mjs`.

## Channels

| Channel | Branch | GitHub release | Who gets it |
|---|---|---|---|
| Stable | `stable` | `v<version>` (the latest release) | everyone |
| Beta | `beta` | one pre-release tagged `beta-channel`, replaced by each beta | people who tick **Get beta updates** in the tray menu |

Beta users are offered the beta first and then stable, so a stable release newer than the last beta still reaches them.
Use versions like `3.1.0-beta.1` on the `beta` branch.

## Releasing

1. Bump the version in `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` (they must match).
2. Merge to `beta`, wait for the CI run, install it on a Windows and a Linux machine and go through the checklist below.
3. Merge to `stable`. CI builds Windows (NSIS) and Linux (AppImage, deb, rpm), signs them, and publishes the release with
   `latest.json` (the Tauri updater's feed).

## The bridge from Harmony 2 (Electron)

Harmony 2 reads `latest.yml` / `latest-linux.yml` from the latest release. The release workflow publishes those too
(`src-tauri/scripts/electron-feed.mjs`), pointing at the new installers, so Harmony 2 updates itself into this build:

- **Windows:** the new installer runs silently, first uninstalls Harmony 2 (`src-tauri/windows/hooks.nsh`), then starts the app.
- **Linux:** an AppImage replaces itself with the new AppImage; deb/rpm users get the new package.
- People sign in to Google again once: Electron's session can't be moved.
- The bridge files can stop being published once nearly everyone is on the Tauri build.

## Rollback

Old releases stay on GitHub. The Tauri build only updates to versions newer than itself, so rolling back means
publishing a *newer* version number built from the last good commit. Harmony 2's last release is `v2.2.0`; people can also reinstall it by hand from that release page.

## Checklist before stable

- [ ] Sign in with Google, quit from the tray, start again: still signed in. Sign out works.
- [ ] Play, seek, skip; the sound wave moves; background playback continues with the window hidden to the tray.
- [ ] Download a song (save dialog, file plays, folder opens).
- [ ] Discord presence shows the song and progress.
- [ ] Tray: open, play/pause, next, previous, reload, restart, quit; closing the window hides it.
- [ ] Second launch brings the window back; `harmony://` links bring it back.
- [ ] No network: the error page appears and Retry works.
- [ ] Update from the previous version installs and restarts (use the beta channel to rehearse).
- [ ] Over a Harmony 2 install on Windows: the old app is gone, shortcuts and `harmony://` point at the new one.
- [ ] Linux (Ubuntu GNOME Wayland + X11, Fedora, KDE): all of the above, plus audio codecs and the tray icon.
- [ ] 8-hour playback soak: run `src-tauri/scripts/soak.ps1 -Exe <path to harmony-desktop.exe> -Hours 8`, start music in the window
      first. It samples memory and handles every minute, hides/shows the window every 10 minutes, and prints the growth per
      hour and the last error lines. Memory should stay flat and there should be no `The app crashed` line in the log.

## Where things are on a machine

- Logs: `%LOCALAPPDATA%\com.tnfangel.harmony\logs\` (Windows), `~/.local/share/com.tnfangel.harmony/logs/` (Linux). Crashes
  are logged with a backtrace. Files rotate at 2 MB, five kept.
- Session: `account.session` in the app's data folder, encrypted; its key is in Windows Credential Manager / the Secret Service.
- Channel: a file called `channel` containing `beta` in the app's data folder (or `HARMONY_CHANNEL=beta`).
