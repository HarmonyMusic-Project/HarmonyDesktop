import { contextBridge, ipcRenderer } from 'electron';

contextBridge.exposeInMainWorld('api', {
	// Tells the web app this version lets it read the audio; asking in an older one would stop playback.
	readableAudio: true,
	minimizeWindow: () => ipcRenderer.send('minimize-window'),
	maximizeWindow: () => ipcRenderer.send('maximize-window'),
	closeWindow: () => ipcRenderer.send('close-window'),
	forceCloseApp: () => ipcRenderer.send('force-close-app'),
	setActivity: (activity?: any) => ipcRenderer.send('set-activity', activity),
	// The Google account. The session stays in the app: the page can sign in, sign out and make a few requests as it.
	account: {
		status: () => ipcRenderer.invoke('account:status'),
		signIn: () => ipcRenderer.invoke('account:sign-in'),
		signOut: () => ipcRenderer.invoke('account:sign-out'),
		ask: (call: unknown) => ipcRenderer.invoke('account:ask', call),
		// What this version can be asked besides the feeds, so a page can tell it from an older one.
		features: ['rate', 'library', 'subscribe', 'playlists', 'history']
	}
});
