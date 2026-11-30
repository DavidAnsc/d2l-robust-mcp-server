/**
 * Find a Chrome-family browser for logging in to Brightspace, or download one.
 *
 * Used by the postinstall script (scripts/install-browser.mjs) and `npm run install-browser`.
 * This file runs before the TypeScript build, so src/config.ts keeps its own copy of
 * browserCandidates(); tests/unit/config.test.ts checks the two lists agree.
 *
 * The download is Google's "Chrome for Testing" build (the same browser Playwright's own
 * Chromium download is made from). It is fetched with the system `curl` and unpacked with
 * `unzip` (or `tar` on Windows, `python3` as a last resort) instead of Playwright's
 * installer, whose in-process unpacking can sit at "100%" for hours.
 */
import { spawnSync } from 'child_process';
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'fs';
import { createRequire } from 'module';
import { homedir } from 'os';
import { dirname, join, win32 } from 'path';

/** Browsers this tool can use, most preferred first, per platform. Keep in step with src/config.ts. */
export function browserCandidates(platform = process.platform, env = process.env) {
  if (platform === 'darwin') {
    return [
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
    ];
  }
  if (platform === 'win32') {
    const roots = [env.PROGRAMFILES, env['PROGRAMFILES(X86)'], env.LOCALAPPDATA].filter(Boolean);
    const under = (...parts) => roots.map((root) => win32.join(root, ...parts));
    return [
      ...under('Google', 'Chrome', 'Application', 'chrome.exe'),
      // Edge comes with every Windows 10 and 11.
      ...under('Microsoft', 'Edge', 'Application', 'msedge.exe'),
    ];
  }
  if (platform === 'linux') {
    return [
      '/usr/bin/google-chrome-stable',
      '/usr/bin/google-chrome',
      '/usr/bin/microsoft-edge-stable',
      '/usr/bin/microsoft-edge',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser',
    ];
  }
  return [];
}

/**
 * Snap packages (Ubuntu's chromium) cannot open the hidden ~/.d2l-session folder, so skip them.
 * /usr/bin/chromium-browser on Ubuntu is a small script that starts the snap.
 */
export function isSnap(path) {
  if (path.startsWith('/snap/')) return true;
  try {
    const head = readFileSync(path).subarray(0, 4096).toString('latin1');
    return head.startsWith('#!') && head.includes('/snap/');
  } catch {
    return false;
  }
}

/** Where a downloaded browser goes (D2L_BROWSER_DIR, default ~/.d2l-mcp-browser). */
export function downloadDir(env = process.env) {
  return env.D2L_BROWSER_DIR || join(homedir(), '.d2l-mcp-browser');
}

/** The browser a previous download recorded, if it is still there. */
export function downloadedBrowser(env = process.env) {
  try {
    const { executablePath } = JSON.parse(readFileSync(join(downloadDir(env), 'browser.json'), 'utf8'));
    return executablePath && existsSync(executablePath) ? executablePath : undefined;
  } catch {
    return undefined;
  }
}

/** An installed browser from browserCandidates(), or a downloaded one, or undefined. */
export function findBrowser(platform = process.platform, env = process.env) {
  const found = browserCandidates(platform, env).find((p) => existsSync(p) && !(platform === 'linux' && isSnap(p)));
  return found || downloadedBrowser(env);
}

/** Chrome for Testing's name for this machine, or undefined where it has no build (e.g. ARM Linux). */
export function cftPlatform(platform = process.platform, arch = process.arch) {
  if (platform === 'linux' && arch === 'x64') return 'linux64';
  if (platform === 'win32') return arch === 'ia32' ? 'win32' : 'win64';
  if (platform === 'darwin') return arch === 'arm64' ? 'mac-arm64' : 'mac-x64';
  return undefined;
}

/** Path of the browser inside the unpacked zip. */
function executableIn(folder, platform) {
  if (platform.startsWith('win')) return join(folder, `chrome-${platform}`, 'chrome.exe');
  if (platform.startsWith('mac')) {
    return join(
      folder,
      `chrome-${platform}`,
      'Google Chrome for Testing.app',
      'Contents',
      'MacOS',
      'Google Chrome for Testing'
    );
  }
  return join(folder, `chrome-${platform}`, 'chrome');
}

/** The Chromium version this Playwright release was tested with, if it can be read. */
function playwrightChromiumVersion() {
  try {
    const require = createRequire(import.meta.url);
    const dir = dirname(require.resolve('playwright-core/package.json'));
    const { browsers } = JSON.parse(readFileSync(join(dir, 'browsers.json'), 'utf8'));
    return browsers.find((b) => b.name === 'chromium')?.browserVersion;
  } catch {
    return undefined;
  }
}

function run(cmd, args, timeoutMs) {
  const result = spawnSync(cmd, args, { stdio: 'inherit', timeout: timeoutMs, windowsHide: true });
  if (result.error?.code === 'ENOENT') return { ok: false, missing: true };
  return { ok: result.status === 0, timedOut: result.error?.code === 'ETIMEDOUT' };
}

function has(cmd) {
  const probe = spawnSync(cmd, ['--version'], { stdio: 'ignore', windowsHide: true });
  return !probe.error;
}

/**
 * curl, with a progress bar, retries, and a stall guard: if fewer than 10 KB/s arrive for
 * 60 seconds it gives up instead of waiting forever. Honours HTTPS_PROXY like curl always does.
 */
function curl(url, out) {
  const curlCmd = process.platform === 'win32' ? 'curl.exe' : 'curl';
  return run(
    curlCmd,
    ['-fL', '--progress-bar', '--retry', '3', '--connect-timeout', '30',
      '--speed-limit', '10240', '--speed-time', '60', '-o', out, url],
    30 * 60 * 1000
  );
}

/** Unpack a zip with whatever the system has. Each tool gets 10 minutes at most. */
function unzip(zip, folder) {
  const tries =
    process.platform === 'win32'
      ? [['tar.exe', ['-xf', zip, '-C', folder]]]
      : [
          ['unzip', ['-q', '-o', zip, '-d', folder]],
          ['bsdtar', ['-xf', zip, '-C', folder]],
          ['python3', ['-I', '-m', 'zipfile', '-e', zip, folder]],
        ];
  for (const [cmd, args] of tries) {
    if (!has(cmd)) continue;
    console.log(`d2l-mcp: unpacking with ${cmd}...`);
    const result = run(cmd, args, 10 * 60 * 1000);
    if (result.ok) return true;
    if (result.timedOut) console.warn(`d2l-mcp: ${cmd} took over 10 minutes; giving up on it.`);
  }
  return false;
}

/** python3's zipfile drops the executable bit, so set it on the programs Chrome starts. */
function markExecutable(executable) {
  if (process.platform === 'win32') return;
  const folder = dirname(executable);
  for (const name of [executable, 'chrome_crashpad_handler', 'chrome_sandbox', 'chrome-wrapper']) {
    const path = name.startsWith('/') ? name : join(folder, name);
    try {
      if (existsSync(path)) chmodSync(path, 0o755);
    } catch {
      // Not ours to fix; the launch error will say so.
    }
  }
}

/**
 * Download Chrome for Testing into downloadDir() and record where it is.
 * Returns the executable path, or undefined (with the reason printed) if it could not.
 */
export function downloadChrome(env = process.env) {
  const platform = cftPlatform();
  if (!platform) {
    console.warn(`d2l-mcp: Google publishes no Chrome download for ${process.platform}-${process.arch}.`);
    if (process.platform === 'linux') {
      console.warn('d2l-mcp: install your distribution\'s Chromium instead, e.g. `sudo apt-get install -y chromium`.');
    }
    return undefined;
  }
  const curlCmd = process.platform === 'win32' ? 'curl.exe' : 'curl';
  if (!has(curlCmd)) {
    console.warn('d2l-mcp: `curl` is not installed, so no browser can be downloaded. Install curl, or Chrome.');
    return undefined;
  }

  const base = (env.D2L_BROWSER_MIRROR || 'https://storage.googleapis.com/chrome-for-testing-public').replace(/\/+$/, '');
  const root = downloadDir(env);
  const versions = [playwrightChromiumVersion(), stableVersion()].filter((v, i, all) => v && all.indexOf(v) === i);
  if (versions.length === 0) {
    console.warn('d2l-mcp: could not work out which Chrome version to download.');
    return undefined;
  }

  for (const version of versions) {
    const folder = join(root, version);
    const executable = executableIn(folder, platform);
    if (existsSync(executable)) return record(root, executable);

    const url = `${base}/${version}/${platform}/chrome-${platform}.zip`;
    const zip = join(root, `chrome-${platform}-${version}.zip`);
    mkdirSync(root, { recursive: true });
    console.log(`d2l-mcp: downloading Chrome ${version} (about 150 MB) from ${url}`);
    const got = curl(url, zip);
    if (!got.ok) {
      console.warn(`d2l-mcp: download of Chrome ${version} failed${got.timedOut ? ' (took over 30 minutes)' : ''}.`);
      rmSync(zip, { force: true });
      continue;
    }
    rmSync(folder, { recursive: true, force: true });
    mkdirSync(folder, { recursive: true });
    const unpacked = unzip(zip, folder);
    rmSync(zip, { force: true });
    if (unpacked && existsSync(executable)) {
      markExecutable(executable);
      return record(root, executable);
    }
    console.warn(
      unpacked
        ? `d2l-mcp: the download did not contain ${executable}.`
        : 'd2l-mcp: could not unpack the download. Install `unzip` (e.g. `sudo apt-get install -y unzip`) and try again.'
    );
    rmSync(folder, { recursive: true, force: true });
  }
  return undefined;
}

/** The current Stable version from Google's list, used if Playwright's version can't be fetched. */
function stableVersion() {
  const curlCmd = process.platform === 'win32' ? 'curl.exe' : 'curl';
  const result = spawnSync(
    curlCmd,
    ['-fsSL', '--max-time', '30', 'https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions.json'],
    { encoding: 'utf8', windowsHide: true }
  );
  try {
    return JSON.parse(result.stdout).channels.Stable.version;
  } catch {
    return undefined;
  }
}

function record(root, executablePath) {
  writeFileSync(join(root, 'browser.json'), JSON.stringify({ executablePath }, null, 2) + '\n');
  console.log(`d2l-mcp: browser ready at ${executablePath}`);
  return executablePath;
}
