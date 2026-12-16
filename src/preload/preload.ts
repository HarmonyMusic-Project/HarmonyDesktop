import { contextBridge, ipcRenderer } from 'electron';

contextBridge.exposeInMainWorld('api', {
	// Tells the web app this version lets it read the audio; asking in an older one would stop playback.
	readableAudio: true,
	minimizeWindow: () => ipcRenderer.send('minimize-window'),
	maximizeWindow: () => ipcRenderer.send('maximize-window'),
	closeWindow: () => ipcRenderer.send('close-window'),
	forceCloseApp: () => ipcRenderer.send('force-close-app'),
	setActivity: (activity?: any) => ipcRenderer.send('set-activity', activity)
});
