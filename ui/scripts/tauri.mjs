// The Tauri CLI only looks for src-tauri below the current folder, and the
// project root for it is one level up from here. Point it there, then hand
// every argument to the real CLI.
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const appPath = fileURLToPath(new URL('../../src-tauri', import.meta.url));
const cli = createRequire(import.meta.url).resolve('@tauri-apps/cli/tauri.js');
const result = spawnSync(process.execPath, [cli, ...process.argv.slice(2)], {
  stdio: 'inherit',
  env: { TAURI_APP_PATH: appPath, ...process.env },
});
process.exit(result.status ?? 1);
