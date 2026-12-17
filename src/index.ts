import path from 'node:path';
import { BrowserWindow, Menu, Tray, app, dialog, ipcMain, nativeImage, shell } from 'electron';
import log from 'electron-log';
import electronUpdater from 'electron-updater';
import { type AccountCall, ask, canSignIn, isSignedIn, keepSessionAlive, signIn, signOut } from './account.js';
import { isServerStreamURL, registerLocalAudioScheme, saveSong, songFileName, useLocalAudio } from './localAudio.js';
import { ERROR_LOADING } from './pages/error/errorLoading.js';
import { TITLEBAR } from './pages/partials/titlebar.js';
import { UPDATER } from './pages/updater/updater.js';
import { RPC } from './rpc.js';
import { keepWindowState, loadWindowState } from './windowState.js';

function getAutoUpdater() {
	try {
		const { autoUpdater } = electronUpdater;
		return autoUpdater;
	} catch (error) {
		log.error('Error initializing autoUpdater:', error);
		return null;
	}
}

// Newer Linux desktops make Electron pick GTK 4, which aborts the app as soon as anything loads GTK 3 (the tray icon
// does). Asked for before anything else, GTK 3 works everywhere.
if (process.platform === 'linux') app.commandLine.appendSwitch('gtk-version', '3');

const WINDOW_ICON = nativeImage.createFromPath(path.resolve(app.getAppPath(), 'assets', 'icon.png'));
const IS_DEV = process.env['NODE_ENV'] === 'development';

const rpc = new RPC();
registerLocalAudioScheme();

try {
	app.setAsDefaultProtocolClient('harmony');
	rpc.connect();
	log.initialize();
	log.eventLogger.startLogging();
	console.log = log.log;
	log.transports.file.level = 'debug';
} catch (error) {
	log.error('Initialization error:', error);
}

const gotTheLock = app.requestSingleInstanceLock();

if (!gotTheLock) {
	app.quit();
} else {
	const autoUpdater = getAutoUpdater();
	if (autoUpdater) autoUpdater.logger = log;

	let mainWindow: BrowserWindow | undefined = undefined;
	let updaterWindow: BrowserWindow | undefined = undefined;
	// Kept here, or the icon is garbage collected and disappears from the tray.
	let tray: Tray | undefined = undefined;
	// Closing the window only hides it; this says the app is really on its way out.
	let isQuitting = false;

	/** Brings the window back from the tray, or makes one if there is none. */
	function showMainWindow() {
		// While an update installs, its own window is the app.
		if (updaterWindow) return updaterWindow.focus();
		if (!mainWindow || mainWindow.isDestroyed()) return createMainWindow();
		if (mainWindow.isMinimized()) mainWindow.restore();
		mainWindow.show();
		mainWindow.focus();
	}

	/** Asks the page to play, pause or change song; the player there knows what comes next. */
	function playerCommand(command: 'play-pause' | 'next' | 'previous') {
		mainWindow?.webContents
			.executeJavaScript(
				`window.dispatchEvent(new CustomEvent('harmony-command', { detail: '${command}' }))`,
				true
			)
			.catch((error) => log.warn('Player command failed:', error));
	}

	function createTray() {
		try {
			const size = process.platform === 'darwin' ? 18 : 16;
			tray = new Tray(WINDOW_ICON.resize({ width: size, height: size }));
			tray.setToolTip('Harmony');
			tray.setContextMenu(
				Menu.buildFromTemplate([
					{ label: 'Open Harmony', click: showMainWindow },
					{ type: 'separator' },
					{ label: 'Play / Pause', click: () => playerCommand('play-pause') },
					{ label: 'Next', click: () => playerCommand('next') },
					{ label: 'Previous', click: () => playerCommand('previous') },
					{ type: 'separator' },
					{
						label: 'Reload',
						click: () => {
							showMainWindow();
							mainWindow?.loadURL(IS_DEV ? 'http://localhost:3000' : 'https://harmony.tnfangel.com');
						}
					},
					{ type: 'separator' },
					{
						label: 'Restart',
						click: () => {
							app.relaunch();
							app.quit();
						}
					},
					{ label: 'Quit', click: () => app.quit() }
				])
			);
			tray.on('click', showMainWindow);
		} catch (error) {
			log.error('Error creating tray icon:', error);
		}
	}

	async function downloadSong(url: string) {
		try {
			const defaultPath = path.join(app.getPath('downloads'), songFileName(url));
			const options = { defaultPath, filters: [{ name: 'Audio', extensions: ['m4a'] }] };
			const { filePath } = mainWindow
				? await dialog.showSaveDialog(mainWindow, options)
				: await dialog.showSaveDialog(options);
			if (!filePath) return;

			await saveSong(url, filePath);
			shell.showItemInFolder(filePath);
		} catch (error) {
			log.error('Error downloading song:', error);
			dialog.showErrorBox('Download failed', 'The song could not be downloaded. Please try again.');
		}
	}

	function createUpdaterWindow() {
		try {
			updaterWindow = new BrowserWindow({
				icon: WINDOW_ICON,
				width: 300,
				height: 300,
				frame: false,
				titleBarStyle: 'hidden',
				alwaysOnTop: true,
				resizable: false,
				movable: true,
				backgroundColor: '#641436',
				webPreferences: {
					webSecurity: !IS_DEV,
					contextIsolation: true,
					nodeIntegration: false,
					preload: path.join(import.meta.dirname, 'preload', 'updaterPreload.js')
				}
			});
			updaterWindow.loadURL(`data:text/html;charset=UTF-8,${encodeURIComponent(UPDATER)}`);
		} catch (error) {
			log.error('Error creating updater window:', error);
		}
	}

	function createMainWindow() {
		try {
			const state = loadWindowState();
			const { maximized, ...bounds } = state;
			mainWindow = new BrowserWindow({
				title: 'Harmony Desktop App',
				icon: WINDOW_ICON,
				...bounds,
				minWidth: 350,
				minHeight: 450,
				frame: false,
				titleBarStyle: 'hidden',
				webPreferences: {
					webSecurity: !IS_DEV,
					contextIsolation: true,
					nodeIntegration: false,
					preload: path.join(import.meta.dirname, 'preload', 'preload.js'),
					// Music keeps playing from the tray, so a hidden window must not be slowed down.
					backgroundThrottling: false
				},
				backgroundColor: '#000000',
				show: false
			});

			try {
				mainWindow.loadURL(IS_DEV ? 'http://localhost:3000' : 'https://harmony.tnfangel.com');
			} catch (error) {
				log.error('Error loading initial URL:', error);
				mainWindow.loadURL(`data:text/html;charset=UTF-8,${encodeURIComponent(ERROR_LOADING)}`);
			}

			setTimeout(() => {
				if (!mainWindow?.webContents || mainWindow.webContents.isLoading()) {
					log.warn('Main window is still loading after timeout. Showing fallback.');

					try {
						mainWindow?.loadURL(`data:text/html;charset=UTF-8,${encodeURIComponent(ERROR_LOADING)}`);
						mainWindow?.show();

						if (process.platform !== 'darwin') mainWindow?.webContents.executeJavaScript(TITLEBAR);
					} catch (error) {
						log.error('Error handling timeout fallback:', error);
					}
				}
			}, 15000);

			const window = mainWindow;
			keepWindowState(window, state);
			window.on('close', (event) => {
				// Without a tray icon there would be no way back, so then closing still quits.
				if (isQuitting || !tray) return;
				event.preventDefault();
				window.hide();
			});
			window.on('closed', () => {
				if (mainWindow === window) mainWindow = undefined;
			});
			// Windows shutting down or signing out.
			window.on('session-end', () => {
				isQuitting = true;
			});

			useLocalAudio(mainWindow.webContents.session);

			mainWindow.webContents.setWindowOpenHandler(({ url }) => {
				// A song download: fetch it here instead of handing it to the browser.
				if (isServerStreamURL(url)) {
					void downloadSong(url);
				} else if (url.startsWith('http:') || url.startsWith('https:') || url.startsWith('mailto:')) {
					setImmediate(() => {
						shell.openExternal(url);
					});
				}

				return { action: 'deny' };
			});

			mainWindow.webContents.session.webRequest.onBeforeSendHeaders((details, callback) => {
				try {
					callback({ requestHeaders: { Origin: '*', ...details.requestHeaders } });
				} catch (error) {
					log.error('Error in webRequest handler:', error);
					callback({ requestHeaders: details.requestHeaders });
				}
			});

			mainWindow.once('ready-to-show', () => {
				// Before showing, so it doesn't appear small and then jump to full size.
				if (maximized) mainWindow?.maximize();
				mainWindow?.show();
				setTimeout(() => mainWindow?.focus(), 200);
				if (process.platform !== 'darwin') {
					setTimeout(() => {
						mainWindow?.webContents.executeJavaScript(TITLEBAR).catch((err) => {
							log.error('Error executing titlebar script on ready-to-show:', err);
						});
					}, 500);
				}
			});

			mainWindow.webContents.on('did-finish-load', () => {
				try {
					if (mainWindow && !mainWindow.isDestroyed()) {
						if (process.platform !== 'darwin') {
							mainWindow.webContents.executeJavaScript(TITLEBAR).catch((err) => {
								log.error('Error executing titlebar script on did-finish-load:', err);
							});
						}
					}
				} catch (error) {
					log.error('Error in did-finish-load handler:', error);
				}
			});

			mainWindow.webContents.on('did-fail-load', async (e: any) => {
				if (!e.isMainFrame) return;

				log.error(`Main frame load failed: ${e.errorCode} - ${e.errorDescription} @ ${e.validatedURL}`);

				try {
					mainWindow?.loadURL(`data:text/html;charset=UTF-8,${encodeURIComponent(ERROR_LOADING)}`);
					mainWindow?.show();
				} catch (error) {
					log.error('Error handling load failure:', error);
				}
			});

			mainWindow.webContents.on(
				'did-fail-provisional-load',
				(_event, errorCode, errorDescription, validatedURL) => {
					log.error(`Provisional load failed: ${errorCode} - ${errorDescription} @ ${validatedURL}`);

					try {
						mainWindow?.loadURL(`data:text/html;charset=UTF-8,${encodeURIComponent(ERROR_LOADING)}`);
						mainWindow?.show();
					} catch (error) {
						log.error('Error handling provisional load failure:', error);
					}
				}
			);
		} catch (error) {
			log.error('Error creating main window:', error);
		}
	}

	/** Only the app's own pages may use the account. Anything a page loads from elsewhere is turned away. */
	const isAppPage = (url: string) => {
		try {
			const { origin } = new URL(url);
			return origin === 'https://harmony.tnfangel.com' || (IS_DEV && origin === 'http://localhost:3000');
		} catch {
			return false;
		}
	};
	const fromApp = (event: Electron.IpcMainInvokeEvent) => isAppPage(event.senderFrame?.url ?? '');

	ipcMain.handle('account:status', async (event) => ({
		signedIn: fromApp(event) && (await isSignedIn()),
		canSignIn: canSignIn()
	}));
	ipcMain.handle('account:sign-in', async (event) => {
		if (!fromApp(event)) return { signedIn: false };
		return { signedIn: await signIn() };
	});
	ipcMain.handle('account:sign-out', async (event) => {
		if (fromApp(event)) await signOut();
		return { signedIn: false };
	});
	ipcMain.handle('account:ask', async (event, call: AccountCall) =>
		fromApp(event) ? ask(call) : { ok: false, reason: 'refused' }
	);
	// The session's storage can only be reached once the app is ready.
	void app.whenReady().then(keepSessionAlive);

	ipcMain.on('minimize-window', () => {
		try {
			mainWindow?.minimize();
		} catch (error) {
			log.error('Error minimizing window:', error);
		}
	});

	ipcMain.on('maximize-window', () => {
		try {
			if (mainWindow?.isMaximized()) {
				mainWindow?.unmaximize();
			} else {
				mainWindow?.maximize();
			}
		} catch (error) {
			log.error('Error maximizing/unmaximizing window:', error);
		}
	});

	ipcMain.on('close-window', () => {
		try {
			mainWindow?.close();
		} catch (error) {
			log.error('Error handling close window:', error);
		}
	});

	ipcMain.on('reload', () => {
		try {
			console.log('Reloading app');
			app.relaunch();
			app.exit(0);
		} catch (error) {
			log.error('Error reloading app:', error);
		}
	});

	ipcMain.on('set-activity', async (_event, activity) => {
		try {
			await rpc.setActivity(activity);
			return { success: true };
		} catch (error) {
			log.error('Error setting RPC activity:', error);
			return { success: false, error: error instanceof Error ? error.message : String(error) };
		}
	});

	app.whenReady().then(async () => {
		createTray();
		createMainWindow();
		if (!autoUpdater) return;

		log.info('Checking for updates...');

		autoUpdater.checkForUpdates();

		autoUpdater.on('update-available', () => {
			// The updater window comes first, so there is never a moment with no window, which would quit.
			createUpdaterWindow();
			mainWindow?.destroy();
			log.info('Update available. Downloading...');
		});

		autoUpdater.on('download-progress', (progressObj) => {
			try {
				let percent = Math.floor(progressObj.percent);
				if (updaterWindow && !updaterWindow.isDestroyed()) {
					updaterWindow.webContents.send('update-progress', percent);
				}
			} catch (error) {
				log.error('Error sending update progress:', error);
			}
		});

		autoUpdater.on('update-downloaded', () => {
			log.info('Update downloaded. Restarting...');
			isQuitting = true;
			autoUpdater.quitAndInstall(true, true);
		});

		autoUpdater.on('update-not-available', () => {
			log.info('Update not available.');
			updaterWindow?.close();
			updaterWindow = undefined;
			if (!mainWindow) createMainWindow();
		});

		autoUpdater.on('update-cancelled', () => {
			log.info('Update cancelled.');
			updaterWindow?.close();
			updaterWindow = undefined;
			if (!mainWindow) createMainWindow();
		});

		autoUpdater.on('error', (error) => {
			log.error('Auto-updater error:', error);
			updaterWindow?.close();
			updaterWindow = undefined;
			if (!mainWindow) createMainWindow();
		});
	});

	// Opening the app again (or clicking it in the macOS dock) brings the hidden window back.
	app.on('second-instance', showMainWindow);
	app.on('activate', showMainWindow);

	app.on('window-all-closed', () => {
		if (process.platform !== 'darwin') app.quit();
	});

	app.on('before-quit', () => {
		isQuitting = true;
		try {
			console.log('Stopping proxy');
		} catch (error) {
			log.error('Error stopping proxy on quit:', error);
		}
	});
}

process.on('uncaughtException', (error) => {
	log.error('Uncaught exception:', error);
});

process.on('unhandledRejection', (reason, promise) => {
	log.error('Unhandled Rejection at:', promise, 'reason:', reason);
});

process.on('exit', () => app.quit());
