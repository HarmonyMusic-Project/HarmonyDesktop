// Harmony 2 (the Electron build) looks for its updates in `latest.yml` (Windows) and `latest-linux.yml` (Linux) on the
// latest GitHub release, and installs whatever installer they point to. The first Tauri release publishes those two files
// as well, pointing at the new installers, so that people on Harmony 2 are carried over by the updater they already have.
// From then on the Tauri updater (latest.json) takes over, and these files are no longer needed.
//
// Usage: node electron-feed.mjs <windows|linux> <bundle dir> <out dir>
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const [platform, bundleDir, outDir = '.'] = process.argv.slice(2);
if (!['windows', 'linux'].includes(platform) || !bundleDir) {
	console.error('Usage: node electron-feed.mjs <windows|linux> <bundle dir> <out dir>');
	process.exit(2);
}

const version = JSON.parse(readFileSync(new URL('../tauri.conf.json', import.meta.url), 'utf8')).version;

/** The installers to offer, in the order electron-updater should prefer them. */
const wanted =
	platform === 'windows'
		? [{ dir: 'nsis', ext: '-setup.exe' }]
		: [
				{ dir: 'appimage', ext: '.AppImage' },
				{ dir: 'deb', ext: '.deb' },
				{ dir: 'rpm', ext: '.rpm' }
			];

const files = wanted.map(({ dir, ext }) => {
	const folder = path.join(bundleDir, dir);
	const name = readdirSync(folder).find((f) => f.includes(`_${version}_`) && f.endsWith(ext));
	if (!name) throw new Error(`No ${ext} for ${version} in ${folder}`);
	const bytes = readFileSync(path.join(folder, name));
	return {
		url: name,
		sha512: createHash('sha512').update(bytes).digest('base64'),
		size: statSync(path.join(folder, name)).size
	};
});

const yaml = [
	`version: ${version}`,
	'files:',
	...files.flatMap((f) => [`  - url: ${f.url}`, `    sha512: ${f.sha512}`, `    size: ${f.size}`]),
	`path: ${files[0].url}`,
	`sha512: ${files[0].sha512}`,
	`releaseDate: '${new Date().toISOString()}'`,
	''
].join('\n');

const out = path.join(outDir, platform === 'windows' ? 'latest.yml' : 'latest-linux.yml');
writeFileSync(out, yaml);
console.log(`Wrote ${out}`);
