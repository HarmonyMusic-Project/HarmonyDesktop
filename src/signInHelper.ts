// Signing in to Google is done by a small helper program of our own that is WebView2, the browser engine Windows
// itself provides. Google turns away sign-ins inside an app's embedded Chromium, and inside a browser an app drives,
// but accepts that. The helper shows Google's page, and once YouTube Music is open and signed in it prints the
// session's cookies and exits.

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { app } from 'electron';
import log from 'electron-log';

export type BrowserCookie = {
	name: string;
	value: string;
	domain: string;
	path: string;
	expires: number;
	httpOnly: boolean;
	secure: boolean;
	sameSite?: string | null;
};

const HELPER = process.platform === 'win32' ? 'harmony-signin.exe' : 'harmony-signin';

/** Where the helper is: next to the app when installed, in its build folder when developing. Null where there is none. */
export function helperPath(): string | null {
	// Built for 64-bit Windows (WebView2) and 64-bit Linux (WebKitGTK).
	if ((process.platform !== 'win32' && process.platform !== 'linux') || process.arch !== 'x64') return null;
	const file = app.isPackaged
		? path.join(process.resourcesPath, HELPER)
		: path.join(import.meta.dirname, '..', 'native', 'signin', 'target', 'release', HELPER);
	return existsSync(file) ? file : null;
}

const GIVE_UP_MS = 15 * 60 * 1000;

/** Opens the sign-in and returns the session's cookies, or null when it was closed first, or can't run here. */
export function signInWithHelper(): Promise<BrowserCookie[] | null> {
	const file = helperPath();
	if (!file) return Promise.resolve(null);

	return new Promise((resolve) => {
		const helper = spawn(file, [], { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: false });
		let output = '';
		helper.stdout.setEncoding('utf8');
		helper.stdout.on('data', (chunk: string) => {
			output += chunk;
		});

		const giveUp = setTimeout(() => helper.kill(), GIVE_UP_MS);
		helper.on('error', (error) => {
			clearTimeout(giveUp);
			log.warn('The sign-in helper could not start:', error.message);
			resolve(null);
		});
		helper.on('exit', (code) => {
			clearTimeout(giveUp);
			if (code !== 0) {
				// 1 is the window being closed. Anything else is the helper failing, most likely for want of WebView2 or, on Linux, WebKitGTK.
				if (code !== 1) log.warn(`The sign-in helper stopped with code ${code}`);
				return resolve(null);
			}
			try {
				resolve(JSON.parse(output) as BrowserCookie[]);
			} catch {
				log.warn('The sign-in helper gave an answer that could not be read');
				resolve(null);
			}
		});
	});
}
