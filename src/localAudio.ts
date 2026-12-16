// Plays audio straight from YouTube, from the user's own connection, with the Harmony streaming server as backup.
// The web app keeps asking the server as usual: those requests are redirected to a scheme handled here.
// The YouTube part mirrors StreamingService/src/util/resolveStream.ts, so keep the two in step.

import { createWriteStream } from 'node:fs';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import type { ReadableStream } from 'node:stream/web';
import { protocol, type Session } from 'electron';
import log from 'electron-log';

const SCHEME = 'harmony-audio';
const SERVER = 'https://harmony-streaming.tnfangel.com';
const STREAM_PATH = /^\/stream\/([\w-]{11})\.(?:m4a|mp4|webm)$/;

type Client = { name: string; id: string; origin: string; userAgent: string; context: Record<string, string> };

// Clients that are handed plain URLs. YouTube tends to break one at a time, so they are tried in order.
const CLIENTS: Client[] = [
	{
		name: 'IOS_PRODUCER',
		id: '92',
		origin: 'https://www.youtube.com',
		userAgent: 'com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)',
		context: {
			clientVersion: '0.147.945',
			deviceMake: 'Apple',
			deviceModel: 'iPhone16,2',
			osName: 'iPhone',
			osVersion: '18.3.2.22D82'
		}
	},
	{
		name: 'VISIONOS',
		id: '101',
		origin: 'https://music.youtube.com',
		userAgent:
			'Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15',
		context: {
			clientVersion: '1.02',
			deviceMake: 'Apple',
			deviceModel: 'RealityDevice17,1',
			osName: 'visionOS',
			osVersion: '26.5.23O471'
		}
	}
];

type Stream = { url: string; client: Client; expiresAt: number };

const API = 'https://music.youtube.com/youtubei/v1';
// AAC (140) first, Opus only as a last resort.
const PREFERRED_ITAGS = [140, 251, 250, 249, 139];
// A slow answer from YouTube must not hold playback back for longer than the server would take.
const RESOLVE_TIMEOUT_MS = 8000;
const MAX_CACHED = 200;

const cache = new Map<string, Stream>();
let visitorData: Promise<string> | null = null;

async function postJson(url: string, headers: Record<string, string>, body: unknown): Promise<any> {
	const res = await fetch(url, {
		method: 'POST',
		headers: { 'content-type': 'application/json', ...headers },
		body: JSON.stringify(body),
		signal: AbortSignal.timeout(RESOLVE_TIMEOUT_MS)
	});
	if (!res.ok) throw new Error(`${url} returned ${res.status}`);
	return res.json();
}

function getVisitorData(): Promise<string> {
	visitorData ??= postJson(
		`${API}/browse?prettyPrint=false`,
		{},
		{ context: { client: { clientName: 'WEB_REMIX', clientVersion: '1.20251201.01.00' } }, browseId: 'FEmusic_home' }
	)
		.then((json) => String(json.responseContext?.visitorData ?? ''))
		.catch((error) => {
			visitorData = null;
			throw error;
		});

	return visitorData;
}

async function ask(client: Client, videoId: string): Promise<Stream> {
	const visitor = await getVisitorData();
	const json = await postJson(
		`${API}/player?prettyPrint=false`,
		{
			'user-agent': client.userAgent,
			origin: client.origin,
			'x-goog-visitor-id': visitor,
			'x-youtube-client-name': client.id,
			'x-youtube-client-version': client.context['clientVersion'] ?? ''
		},
		{
			context: {
				client: {
					clientName: client.name,
					userAgent: client.userAgent,
					hl: 'en',
					visitorData: visitor,
					...client.context
				}
			},
			videoId,
			contentCheckOk: true,
			racyCheckOk: true
		}
	);

	const status = json.playabilityStatus?.status;
	if (status !== 'OK') throw new Error(`${client.name}: ${status} ${json.playabilityStatus?.reason ?? ''}`.trim());

	const audio: any[] = (json.streamingData?.adaptiveFormats ?? []).filter(
		(f: any) => f.url && f.mimeType?.startsWith('audio/')
	);
	const format = PREFERRED_ITAGS.map((itag) => audio.find((f) => f.itag === itag)).find(Boolean) ?? audio[0];
	if (!format) throw new Error(`${client.name}: no audio stream`);

	const lifetime = Number(json.streamingData?.expiresInSeconds) * 1000;
	return {
		url: format.url,
		client,
		expiresAt: Date.now() + (Number.isFinite(lifetime) ? lifetime * 0.8 : 60 * 60 * 1000)
	};
}

/** The audio straight from YouTube, or a throw when no client gets a URL that YouTube is willing to serve. */
async function fromYouTube(videoId: string, range: string, signal: AbortSignal): Promise<Response> {
	const errors: string[] = [];
	const cached = cache.get(videoId);
	const usable = cached && cached.expiresAt > Date.now() ? cached : undefined;
	// The one that worked last time goes first, then each client with a fresh URL.
	const attempts = [...(usable ? [async () => usable] : []), ...CLIENTS.map((c) => () => ask(c, videoId))];

	for (const attempt of attempts) {
		try {
			const stream = await attempt();
			const upstream = await fetch(stream.url, {
				headers: { 'user-agent': stream.client.userAgent, range },
				signal
			});

			if (upstream.ok) {
				cache.delete(videoId);
				cache.set(videoId, stream);
				if (cache.size > MAX_CACHED) cache.delete(cache.keys().next().value as string);
				return upstream;
			}

			await upstream.body?.cancel();
			cache.delete(videoId);
			errors.push(`${stream.client.name}: stream refused with ${upstream.status}`);
		} catch (error) {
			if (signal.aborted) throw error;
			errors.push(error instanceof Error ? error.message : String(error));
		}
	}

	throw new Error(errors.join('; '));
}

async function handle(request: Request): Promise<Response> {
	const { pathname, search } = new URL(request.url);
	const videoId = STREAM_PATH.exec(pathname)?.[1];
	if (!videoId) return new Response('Not found', { status: 404 });

	const range = request.headers.get('range');
	let upstream: Response;

	try {
		upstream = await fromYouTube(videoId, range ?? 'bytes=0-', request.signal);
	} catch (error) {
		log.warn(`Local audio failed for ${videoId}, using the server:`, error instanceof Error ? error.message : error);
		// Node's fetch, which does not go through the redirect below, so this reaches the real server.
		upstream = await fetch(`${SERVER}${pathname}${search}`, {
			headers: range ? { range } : {},
			signal: request.signal
		});
		if (!upstream.ok) return new Response(upstream.body, { status: upstream.status });
	}

	// The page may read the audio it plays, which its sound wave does.
	const headers = new Headers({ 'accept-ranges': 'bytes', 'access-control-allow-origin': '*' });
	for (const name of ['content-type', 'content-length', 'content-range']) {
		const value = upstream.headers.get(name);
		if (value) headers.set(name, value);
	}

	// The server's partial answers arrive without a length, and seeking needs one.
	const span = /^bytes (\d+)-(\d+)\//.exec(headers.get('content-range') ?? '');
	if (span) headers.set('content-length', String(Number(span[2]) - Number(span[1]) + 1));

	// Asked for the whole file, so answer it as one.
	const status = !range && upstream.status === 206 ? 200 : upstream.status;
	if (status === 200) headers.delete('content-range');

	return new Response(upstream.body, { status, headers });
}

/** A file name for a download link: the name it carries, or the video id. */
export function songFileName(url: string) {
	const { pathname, searchParams } = new URL(url);
	const name = searchParams.get('name') ?? STREAM_PATH.exec(pathname)?.[1] ?? 'song';
	return `${name.replace(/[\\/:*?"<>|\u0000-\u001f]/g, '_').slice(0, 150)}.m4a`;
}

/** Downloads a song to a file, from YouTube or from the server like playback does. */
export async function saveSong(url: string, filePath: string) {
	const response = await handle(new Request(url));
	if (!response.ok || !response.body) throw new Error(`Download returned ${response.status}`);
	await pipeline(Readable.fromWeb(response.body as ReadableStream), createWriteStream(filePath));
}

/** Must run before the app is ready. */
export function registerLocalAudioScheme() {
	protocol.registerSchemesAsPrivileged([
		{ scheme: SCHEME, privileges: { standard: true, secure: true, stream: true, supportFetchAPI: true, corsEnabled: true } }
	]);
}

export function isServerStreamURL(url: string) {
	return url.startsWith(`${SERVER}/stream/`);
}

/** Sends the session's requests for server audio through this module. */
export function useLocalAudio(session: Session) {
	if (session.protocol.isProtocolHandled(SCHEME)) return;

	session.protocol.handle(SCHEME, handle);
	session.webRequest.onBeforeRequest({ urls: [`${SERVER}/stream/*`] }, (details, callback) => {
		const { pathname, search } = new URL(details.url);
		callback(STREAM_PATH.test(pathname) ? { redirectURL: `${SCHEME}://app${pathname}${search}` } : {});
	});
}
