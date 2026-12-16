// Remembers the main window's size, position and whether it was maximised, from one launch to the next.

import fs from 'node:fs';
import path from 'node:path';
import { type BrowserWindow, app, screen } from 'electron';
import log from 'electron-log';

type State = { width: number; height: number; x?: number; y?: number; maximized: boolean };

const DEFAULT: State = { width: 1600, height: 800, maximized: false };
// How much of the window has to be on a screen for its old position to be worth keeping.
const MIN_VISIBLE = 100;

const file = () => path.join(app.getPath('userData'), 'window-state.json');

/** What to open the window with. Only call once the app is ready. */
export function loadWindowState(): State {
	try {
		const saved = JSON.parse(fs.readFileSync(file(), 'utf8')) as State;
		if (!(saved.width > 0 && saved.height > 0)) return DEFAULT;
		if (saved.x === undefined || saved.y === undefined) return saved;

		// A screen that has since been unplugged would leave the window out of reach: let the system place it then.
		const area = screen.getDisplayMatching(saved as Required<State>).workArea;
		const across = Math.min(saved.x + saved.width, area.x + area.width) - Math.max(saved.x, area.x);
		const down = Math.min(saved.y + saved.height, area.y + area.height) - Math.max(saved.y, area.y);
		if (across >= MIN_VISIBLE && down >= MIN_VISIBLE) return saved;

		const { width, height, maximized } = saved;
		return { width, height, maximized };
	} catch {
		// First launch, or a file that can't be read.
		return DEFAULT;
	}
}

// On a scaled screen a window opens a few pixels off what was asked. Saving that would make it creep each launch.
const ROUNDING = 12;

/** Saves the window's state as it changes; `opened` is what it was opened with. */
export function keepWindowState(window: BrowserWindow, opened: State) {
	let timer: NodeJS.Timeout | undefined;

	const save = () => {
		clearTimeout(timer);
		if (window.isDestroyed()) return;
		try {
			// The size it returns to when it is neither maximised nor minimised.
			const bounds = window.getNormalBounds();
			const untouched = (['x', 'y', 'width', 'height'] as const).every(
				(key) => Math.abs(bounds[key] - (opened[key] ?? Number.NaN)) <= ROUNDING
			);
			const state: State = { ...(untouched ? opened : bounds), maximized: window.isMaximized() };
			fs.writeFileSync(file(), JSON.stringify(state));
		} catch (error) {
			log.warn('Could not save the window state:', error);
		}
	};

	const saveSoon = () => {
		clearTimeout(timer);
		timer = setTimeout(save, 500);
	};

	window.on('resize', saveSoon);
	window.on('move', saveSoon);
	window.on('maximize', saveSoon);
	window.on('unmaximize', saveSoon);
	window.on('close', save);
}
