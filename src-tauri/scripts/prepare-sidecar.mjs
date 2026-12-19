// Builds the Google sign-in helper (native/signin) and puts it where Tauri looks for sidecars:
// src-tauri/binaries/harmony-signin-<target triple>[.exe]. Run before `cargo build` / `tauri build`.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const triple = /^host: (.+)$/m.exec(execFileSync('rustc', ['-vV'], { encoding: 'utf8' }))?.[1];
if (!triple) throw new Error('Could not tell the target triple from rustc -vV');

const manifest = path.join(root, 'native', 'signin', 'Cargo.toml');
execFileSync('cargo', ['build', '--release', '--manifest-path', manifest], { stdio: 'inherit' });

const exe = triple.includes('windows') ? '.exe' : '';
const from = path.join(root, 'native', 'signin', 'target', 'release', `harmony-signin${exe}`);
const to = path.join(root, 'src-tauri', 'binaries', `harmony-signin-${triple}${exe}`);
mkdirSync(path.dirname(to), { recursive: true });
copyFileSync(from, to);
console.log(`Sidecar ready: ${to}`);
