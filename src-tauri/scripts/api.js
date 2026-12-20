// The `window.api` the web app talks to. Same shape as src/preload/preload.ts in the Electron build.
(function () {
  if (window.top !== window) return;

  const invoke = (command, args) => {
    const internals = window.__TAURI_INTERNALS__;
    if (!internals) return Promise.reject(new Error('The app bridge is not available on this page.'));
    return internals.invoke(command, args);
  };
  // `ipcRenderer.send` in Electron: nothing is waited for, and nothing is thrown.
  const send = (command, args) => {
    invoke(command, args).catch((error) => console.error(`${command} failed:`, error));
  };

  // Tells the app a real page (not the browser's own error page) is up; pages that failed to load never run this.
  const ready = () => send('page_ready');
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', ready, { once: true });
  else ready();

  Object.defineProperty(window, 'api', {
    configurable: false,
    enumerable: true,
    writable: false,
    value: Object.freeze({
      // Tells the web app this version lets it read the audio; asking in an older one would stop playback.
      readableAudio: true,
      // Where songs are asked for: the app answers there, from YouTube directly, with the streaming server as backup.
      audioBase: '__AUDIO_BASE__',
      minimizeWindow: () => send('minimize_window'),
      maximizeWindow: () => send('maximize_window'),
      closeWindow: () => send('close_window'),
      forceCloseApp: () => send('force_close_app'),
      reload: () => send('reload'),
      setActivity: (activity) => send('set_activity', { activity: activity ?? null }),
      // The miniplayer: a small window on top of the others. The page opens it and sends it what to show; its buttons come back
      // as events on the page ('harmony-command', 'harmony-seek'), and 'harmony-mini-closed' says it was closed.
      miniPlayer: Object.freeze({
        open: () => invoke('mini_open'),
        close: () => send('mini_close'),
        isOpen: () => invoke('mini_is_open'),
        update: (state) => send('mini_update', { state })
      }),
      // Audio files the app was asked to open (a double click on one, "Open with"): `take()` answers the ones waiting as
      // { token, name, size, modified }, `read(token)` their bytes, and the page gets 'harmony-open-files' when more arrive.
      openedFiles: Object.freeze({
        take: () => invoke('opened_files_take'),
        // The system's own dialog for files (or, with `true`, a folder and the audio in it); answers like `take`.
        // A file chosen before, by the `path` it came with; null if it was never chosen here or is gone.
        reopen: (path) => invoke('opened_file_reopen', { path }),
        pick: (folder) => invoke('opened_files_pick', { folder: !!folder }),
        read: (token) => invoke('opened_file_read', { token })
      }),
      // Only the titlebar uses this one.
      startDragging: () => send('start_dragging'),
      // The Google account. The session stays in the app: the page can sign in, sign out and make a few requests as it.
      account: Object.freeze({
        status: () => invoke('account_status'),
        signIn: () => invoke('account_sign_in'),
        // Signs in with cookies the person pasted; answers { signedIn, reason? }.
        signInWithCookies: (cookies) => invoke('account_sign_in_cookies', { cookies }),
        signOut: () => invoke('account_sign_out'),
        ask: (call) => invoke('account_ask', { call }),
        // What this version can be asked besides the feeds, so a page can tell it from an older one.
        features: Object.freeze(['rate', 'library', 'subscribe', 'playlists', 'history', 'cookies'])
      })
    })
  });
})();
