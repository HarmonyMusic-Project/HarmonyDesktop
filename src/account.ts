// Signing in with Google, the way Lily does: in WebView2, which Google accepts (it turns away sign-ins inside an app's
// own Chromium window), through a small helper program. The YouTube session it hands back is taken into a storage of
// this app's own that the operating system encrypts, and is used to ask YouTube Music for what belongs to the account
// (the home feed, the library). It never leaves this process: the page can only make the few requests listed below, and
// is given YouTube's answers, never the cookies.

import { createHash } from 'node:crypto';
import { type Session, session } from 'electron';
import log from 'electron-log';
import { type BrowserCookie, helperPath, signInWithHelper } from './signInHelper.js';

const PARTITION = 'persist:google-account';
const MUSIC = 'https://music.youtube.com';
/// A signed-in session has one of these.
const SESSION_COOKIES = ['SAPISID', '__Secure-3PAPISID'];
/// What the app says it is when it asks YouTube Music for the account's things.
const API_USER_AGENT = `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${process.versions.chrome} Safari/537.36`;

// ─── The session ───────────────────────────────────────────────────────────────────────────────

let storage: Session | undefined;

function accountSession(): Session {
	storage ??= session.fromPartition(PARTITION);
	return storage;
}

async function sessionCookies() {
	return accountSession().cookies.get({ url: `${MUSIC}/` });
}

export async function isSignedIn(): Promise<boolean> {
	return (await sessionCookies()).some((cookie) => SESSION_COOKIES.includes(cookie.name));
}

let signingIn: Promise<boolean> | undefined;

const isYouTube = (domain: string) => /(^|\.)youtube\.com$/.test(domain.replace(/^\./, ''));

/** Takes the YouTube cookies of a browser's sign-in into the app's own session. Only YouTube's: nothing else is needed. */
export async function importCookies(cookies: BrowserCookie[]) {
	const jar = accountSession().cookies;
	let taken = 0;
	const sameSite = { Strict: 'strict', Lax: 'lax', None: 'no_restriction' } as const;

	for (const cookie of cookies.filter((c) => isYouTube(c.domain))) {
		const host = cookie.domain.replace(/^\./, '');
		try {
			await jar.set({
				url: `https://${host}${cookie.path}`,
				name: cookie.name,
				value: cookie.value,
				// The helper can't say whether a cookie is for the host alone or for every subdomain (its cookie reader drops
				// the dot that tells them apart), so each is taken for the whole site, which covers both. A __Host- cookie
				// may not name a domain at all.
				...(cookie.name.startsWith('__Host-') ? {} : { domain: `.${host}` }),
				path: cookie.path,
				secure: cookie.secure,
				httpOnly: cookie.httpOnly,
				...(cookie.expires > 0 ? { expirationDate: cookie.expires } : {}),
				sameSite: (cookie.sameSite && sameSite[cookie.sameSite as keyof typeof sameSite]) || 'unspecified'
			});
			taken++;
		} catch (error) {
			log.warn(
				`A cookie of the sign-in was not taken (${cookie.name}):`,
				error instanceof Error ? error.message : error
			);
		}
	}
	// Names only, never values: enough to see what arrived.
	log.info(
		`Sign-in: ${cookies.length} cookies from the helper, ${taken} YouTube ones taken: ${cookies
			.filter((c) => isYouTube(c.domain))
			.map((c) => c.name)
			.join(', ')}`
	);
}
/** Whether signing in is possible here: only where the helper is, which is 64-bit Windows. */
export const canSignIn = () => helperPath() !== null;

/** Opens Google's sign-in and says whether the person ended up signed in. */
export function signIn(): Promise<boolean> {
	signingIn ??= (async () => {
		const cookies = await signInWithHelper();
		if (!cookies) return false;
		await importCookies(cookies);
		return isSignedIn();
	})().finally(() => {
		signingIn = undefined;
	});

	return signingIn;
}

/** Forgets the session here. Google's own sign-in elsewhere is left alone. */
export async function signOut() {
	const ses = accountSession();
	await ses.clearStorageData();
	await ses.clearCache();
}

// ─── Asking YouTube Music as the account ───────────────────────────────────────────────────────

const BUILT_IN_VERSION = '1.20251201.01.00';
let clientVersion: Promise<string> | undefined;

/** YouTube turns away versions that fall far behind, so the live one is read from the site once per run. */
function currentVersion(): Promise<string> {
	clientVersion ??= accountSession()
		.fetch(`${MUSIC}/`, { signal: AbortSignal.timeout(10_000) })
		.then(
			async (response) =>
				/"INNERTUBE_CLIENT_VERSION":"(\d\.\d{8}\.\d{2}\.\d{2})"/.exec(
					(await response.text()).slice(0, 2 << 20)
				)?.[1] ?? BUILT_IN_VERSION
		)
		.catch(() => BUILT_IN_VERSION);
	return clientVersion;
}

/** The `Authorization` header a signed-in YouTube page sends: a hash of its session cookie, the time and the site. */
export function authorization(cookies: { name: string; value: string }[], now = Date.now()): string | null {
	const value = (name: string) => cookies.find((cookie) => cookie.name === name)?.value;
	const seconds = Math.floor(now / 1000);
	const hash = (id: string) => `${seconds}_${createHash('sha1').update(`${seconds} ${id} ${MUSIC}`).digest('hex')}`;

	const parts: string[] = [];
	const main = value('SAPISID') ?? value('__Secure-3PAPISID');
	if (main) parts.push(`SAPISIDHASH ${hash(main)}`);
	const first = value('__Secure-1PAPISID');
	if (first) parts.push(`SAPISID1PHASH ${hash(first)}`);
	const third = value('__Secure-3PAPISID');
	if (third) parts.push(`SAPISID3PHASH ${hash(third)}`);
	return parts.length > 0 ? parts.join(' ') : null;
}

/** The only requests the page may make. Anything else is refused, so the session can't be used for more. */
export type AccountCall =
	| { type: 'browse'; browseId: string; params?: string }
	| { type: 'continuation'; token: string }
	| { type: 'accountMenu' };

const BROWSE_ID =
	/^(?:FEmusic_[\w]{1,60}|VL[\w-]{1,60}|UC[\w-]{1,60}|MPRE[\w-]{1,60}|MPLA[\w-]{1,60}|MPSP[\w-]{1,60})$/;
const TOKEN = /^[\w%.\-=~]{1,4096}$/;

function endpointFor(call: AccountCall): { path: string; query: string; body: Record<string, unknown> } | null {
	// Whatever the page sent, which may be anything.
	if (!call || typeof call !== 'object') return null;
	switch (call.type) {
		case 'browse':
			if (typeof call.browseId !== 'string' || !BROWSE_ID.test(call.browseId)) return null;
			if (call.params !== undefined && (typeof call.params !== 'string' || !TOKEN.test(call.params))) return null;
			return {
				path: 'browse',
				query: '',
				body: { browseId: call.browseId, ...(call.params ? { params: call.params } : {}) }
			};
		case 'continuation': {
			if (typeof call.token !== 'string' || !TOKEN.test(call.token)) return null;
			const token = encodeURIComponent(call.token);
			return { path: 'browse', query: `&ctoken=${token}&continuation=${token}&type=next`, body: {} };
		}
		case 'accountMenu':
			return { path: 'account/account_menu', query: '', body: {} };
		default:
			return null;
	}
}

export type AccountAnswer =
	| { ok: true; json: unknown }
	| { ok: false; reason: 'signed-out' | 'refused' | 'failed'; status?: number };

export async function ask(call: AccountCall): Promise<AccountAnswer> {
	const endpoint = endpointFor(call);
	if (!endpoint) return { ok: false, reason: 'refused' };

	const cookies = await sessionCookies();
	const auth = authorization(cookies);
	if (!auth) return { ok: false, reason: 'signed-out' };

	try {
		const response = await accountSession().fetch(
			`${MUSIC}/youtubei/v1/${endpoint.path}?prettyPrint=false${endpoint.query}`,
			{
				method: 'POST',
				headers: {
					'content-type': 'application/json',
					'user-agent': API_USER_AGENT,
					authorization: auth,
					'x-goog-authuser': '0',
					'x-origin': MUSIC,
					origin: MUSIC,
					referer: `${MUSIC}/`
				},
				body: JSON.stringify({
					context: {
						client: { clientName: 'WEB_REMIX', clientVersion: await currentVersion(), hl: 'en', gl: 'US' }
					},
					...endpoint.body
				}),
				signal: AbortSignal.timeout(20_000)
			}
		);

		if (response.status === 401 || response.status === 403) {
			log.warn(`YouTube Music turned the account's request away with ${response.status}`);
			return { ok: false, reason: 'signed-out', status: response.status };
		}
		if (!response.ok) {
			log.warn(`YouTube Music answered the account's request with ${response.status}`);
			return { ok: false, reason: 'failed', status: response.status };
		}
		const json = (await response.json()) as {
			responseContext?: { serviceTrackingParams?: { params?: { key: string; value: string }[] }[] };
		};
		// What the answer says about who asked.
		const params: { key: string; value: string }[] = (json?.responseContext?.serviceTrackingParams ?? []).flatMap(
			(group) => group.params ?? []
		);
		log.info(
			`Account request ${call.type}${'browseId' in call ? ` ${call.browseId}` : ''}: ${response.status}, logged_in=${params.find((p) => p.key === 'logged_in')?.value ?? 'not said'}`
		);
		return { ok: true, json };
	} catch (error) {
		log.warn('The account request failed:', error instanceof Error ? error.message : error);
		return { ok: false, reason: 'failed' };
	}
}

// ─── Keeping the session alive ─────────────────────────────────────────────────────────────────

const RENEW_EVERY_MS = 30 * 60 * 1000;
let renewTimer: ReturnType<typeof setInterval> | undefined;

/**
 * Google swaps the short-lived part of a session now and then, which an open YouTube page asks for itself. Nothing
 * here is a page, so this asks the same way, and the session carries on.
 */
async function renew() {
	if (!(await isSignedIn())) return;
	try {
		const response = await accountSession().fetch('https://accounts.youtube.com/RotateCookies', {
			method: 'POST',
			headers: { 'content-type': 'application/json', origin: 'https://accounts.youtube.com' },
			body: '[000,"-0000000000000000000"]',
			signal: AbortSignal.timeout(15_000)
		});
		if (!response.ok) log.warn(`Renewing the Google session returned ${response.status}`);
	} catch (error) {
		log.warn('Renewing the Google session failed:', error instanceof Error ? error.message : error);
	}
}

/** Renews now, and again every half hour. Call once, when the app starts. */
export function keepSessionAlive() {
	if (renewTimer) return;
	void renew();
	renewTimer = setInterval(() => void renew(), RENEW_EVERY_MS);
}
