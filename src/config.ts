import { existsSync, readFileSync } from 'fs';
import { homedir } from 'os';
import { join, win32 } from 'path';

/**
 * All environment-driven settings in one place.
 *
 * Read lazily (functions, not constants) so a value set after import, by a test or by
 * the CLI entry point, is still picked up.
 */

/** Kept for compatibility with the original project's default. Set D2L_HOST for your school. */
export const DEFAULT_HOST = 'learn.ul.ie';

/**
 * The Brightspace host: D2L_HOST, else the host the saved login was made for, else the default.
 * The middle step means `D2L_HOST=x d2l-mcp-auth` followed by a plain `d2l-mcp-auth --status`
 * checks x, not the default.
 */
export function d2lHost(): string {
  return (process.env.D2L_HOST || savedLoginHost() || DEFAULT_HOST).replace(/^https?:\/\//, '').replace(/\/+$/, '');
}

export function d2lBaseUrl(): string {
  return `https://${d2lHost()}`;
}

/** Brightspace API versions used for the two API families. */
export const API_VERSION = {
  le: '1.57', // Learning Environment: content, grades, dropbox, calendar, news
  lp: '1.43', // Learning Platform: users, enrollments
} as const;

export function defaultCourseId(): number | undefined {
  const raw = process.env.D2L_COURSE_ID;
  if (!raw) return undefined;
  const id = Number(raw);
  if (!Number.isInteger(id) || id <= 0) {
    throw new Error(`D2L_COURSE_ID must be a positive whole number, got "${raw}".`);
  }
  return id;
}

/** The course to query: the one the caller gave, else D2L_COURSE_ID. */
export function resolveCourseId(provided?: number): number {
  const id = provided ?? defaultCourseId();
  if (!id) {
    throw new Error(
      'orgUnitId is required. Pass it (get_my_courses lists them) or set the D2L_COURSE_ID environment variable.'
    );
  }
  return id;
}

/**
 * IANA time zone for dates in tool output, e.g. "America/Toronto".
 * Undefined means the machine's own zone, which on a server is often UTC.
 */
export function displayTimeZone(): string | undefined {
  return process.env.D2L_TIMEZONE || undefined;
}

/**
 * Where the Playwright browser profile (cookies, SSO state) lives.
 * Override with D2L_SESSION_PATH, e.g. when running as a dedicated service user.
 */
export function sessionPath(): string {
  return process.env.D2L_SESSION_PATH || join(homedir(), '.d2l-session');
}

/** The copy of the login cookies kept beside the profile (see saved-cookies.ts). */
export function savedCookiesPath(): string {
  return join(sessionPath(), 'd2l-mcp-cookies.json');
}

/** The host recorded with the saved login, if there is one. */
export function savedLoginHost(): string | undefined {
  const file = savedCookiesPath();
  if (!existsSync(file)) return undefined;
  try {
    const host = (JSON.parse(readFileSync(file, 'utf-8')) as { host?: unknown }).host;
    return typeof host === 'string' && host ? host : undefined;
  } catch {
    return undefined;
  }
}

export interface LoginCredentials {
  username: string;
  password: string;
}

/**
 * The school account to sign in with automatically when the D2L session ends:
 * D2L_USERNAME plus D2L_PASSWORD, or D2L_PASSWORD_FILE (a file holding just the password,
 * which keeps it out of the process environment). Undefined when not configured.
 */
export function loginCredentials(env: NodeJS.ProcessEnv = process.env): LoginCredentials | undefined {
  const username = env.D2L_USERNAME?.trim();
  let password = env.D2L_PASSWORD;
  if (!password && env.D2L_PASSWORD_FILE) {
    try {
      password = readFileSync(env.D2L_PASSWORD_FILE, 'utf-8').replace(/\r?\n$/, '');
    } catch (error) {
      throw new Error(`Cannot read D2L_PASSWORD_FILE (${env.D2L_PASSWORD_FILE}): ${error instanceof Error ? error.message : error}`);
    }
  }
  if (!username && !password) return undefined;
  if (!username || !password) {
    throw new Error('Automatic login needs both D2L_USERNAME and D2L_PASSWORD (or D2L_PASSWORD_FILE); only one is set.');
  }
  return { username, password };
}

function envFlag(name: string): boolean | undefined {
  const v = process.env[name]?.toLowerCase();
  if (v === 'true' || v === '1') return true;
  if (v === 'false' || v === '0') return false;
  return undefined;
}

/**
 * True when the server must never open a visible browser window: either it was
 * asked to (D2L_HEADLESS=true, or HTTP mode), or there is no display to show
 * one on (a Linux box without X/Wayland, such as a headless Raspberry Pi).
 */
export function isHeadlessOnly(): boolean {
  const flag = envFlag('D2L_HEADLESS');
  if (flag !== undefined) return flag;
  return process.platform === 'linux' && !process.env.DISPLAY && !process.env.WAYLAND_DISPLAY;
}

export interface HttpConfig {
  host: string;
  port: number;
  /** Shared secret clients must send. */
  token?: string;
  /** Run without a token, for when something in front (e.g. Cloudflare Access) already authenticates. */
  allowNoAuth: boolean;
  /** Expose download_file, which writes to this machine's disk. */
  enableDownload: boolean;
  /** Accept a fresh login at POST /session (from `d2l-mcp-auth --push`). Default true. */
  allowSessionPush: boolean;
  /**
   * Offer OAuth 2.1 sign-in (for clients such as claude.ai connectors that expect it).
   * The sign-in page asks for D2L_HTTP_TOKEN, so it needs a token. Default false.
   */
  oauth: boolean;
  /** The address clients reach this server at, e.g. https://pi.tailnet.ts.net. Needed for OAuth. */
  publicUrl?: string;
  /** Where OAuth clients and tokens are kept. Default: oauth.json in the session folder. */
  oauthStatePath?: string;
}

export function httpConfig(env: NodeJS.ProcessEnv = process.env): HttpConfig {
  const port = Number(env.D2L_HTTP_PORT || '3000');
  if (!Number.isInteger(port) || port < 0 || port > 65535) {
    throw new Error(`Invalid D2L_HTTP_PORT: ${env.D2L_HTTP_PORT}`);
  }
  const download = env.D2L_HTTP_ENABLE_DOWNLOAD?.toLowerCase();
  return {
    host: env.D2L_HTTP_HOST || '127.0.0.1',
    port,
    token: env.D2L_HTTP_TOKEN || undefined,
    allowNoAuth: env.D2L_HTTP_ALLOW_NO_AUTH === 'true',
    enableDownload: download === 'true' || download === '1',
    allowSessionPush: !['false', '0'].includes(env.D2L_HTTP_ALLOW_SESSION_PUSH?.toLowerCase() ?? ''),
    oauth: ['true', '1'].includes(env.D2L_OAUTH?.toLowerCase() ?? ''),
    publicUrl: env.D2L_PUBLIC_URL?.replace(/\/+$/, '') || undefined,
    oauthStatePath: env.D2L_OAUTH_STATE || undefined,
  };
}

/**
 * Where to send a message when the login session expires, e.g. https://ntfy.sh/<your-topic>.
 * The message is POSTed as plain text.
 */
export function notifyUrl(): string | undefined {
  return process.env.D2L_NOTIFY_URL || undefined;
}

/**
 * Installed browsers this tool can use, most preferred first.
 * Keep in step with browserCandidates in scripts/browser.mjs (a test checks they agree).
 */
export function browserCandidates(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env
): string[] {
  if (platform === 'darwin') {
    return [
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
    ];
  }
  if (platform === 'win32') {
    const roots = [env.PROGRAMFILES, env['PROGRAMFILES(X86)'], env.LOCALAPPDATA].filter((r): r is string => !!r);
    const under = (...parts: string[]) => roots.map((root) => win32.join(root, ...parts));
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
function isSnap(path: string): boolean {
  if (path.startsWith('/snap/')) return true;
  try {
    const head = readFileSync(path).subarray(0, 4096).toString('latin1');
    return head.startsWith('#!') && head.includes('/snap/');
  } catch {
    return false;
  }
}

/** Where `npm run install-browser` puts a downloaded Chrome (D2L_BROWSER_DIR, default ~/.d2l-mcp-browser). */
export function browserDownloadDir(): string {
  return process.env.D2L_BROWSER_DIR || join(homedir(), '.d2l-mcp-browser');
}

/** The Chrome that scripts/browser.mjs downloaded, if it is still there. */
function downloadedBrowser(exists: (path: string) => boolean): string | undefined {
  try {
    const file = join(browserDownloadDir(), 'browser.json');
    const { executablePath } = JSON.parse(readFileSync(file, 'utf8')) as { executablePath?: string };
    return executablePath && exists(executablePath) ? executablePath : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Which browser binary to launch, or undefined for the Chromium Playwright downloaded:
 *  1. D2L_BROWSER_PATH, if set (D2L_BROWSER_PATH=playwright forces Playwright's own);
 *  2. else an installed Chrome, Edge or Chromium (browserCandidates);
 *  3. else the Chrome `npm run install-browser` downloaded;
 *  4. else Playwright's Chromium, if one was installed with `npx playwright install chromium`.
 */
export function browserPath(
  platform: NodeJS.Platform = process.platform,
  exists: (path: string) => boolean = existsSync,
  snap: (path: string) => boolean = isSnap
): string | undefined {
  const configured = process.env.D2L_BROWSER_PATH;
  if (configured) return configured.toLowerCase() === 'playwright' ? undefined : configured;
  const installed = browserCandidates(platform).find((p) => exists(p) && !(platform === 'linux' && snap(p)));
  return installed ?? downloadedBrowser(exists);
}

/** Options for launching the browser (see browserPath). */
export function browserLaunchOptions(): { executablePath?: string } {
  const path = browserPath();
  return path ? { executablePath: path } : {};
}

/** Largest file read_file will fetch, in bytes (D2L_MAX_FILE_MB, default 50). */
export function maxFileBytes(): number {
  const mb = Number(process.env.D2L_MAX_FILE_MB || '50');
  return (Number.isFinite(mb) && mb > 0 ? mb : 50) * 1024 * 1024;
}

/** When set, download_file only writes inside this folder. */
export function downloadRoot(): string | undefined {
  return process.env.D2L_DOWNLOAD_DIR || undefined;
}

/**
 * Where extracted file text is kept between runs (D2L_CACHE_DIR, default ~/.d2l-mcp-cache).
 * Undefined when the cache is off (D2L_CACHE=off).
 */
export function cacheDir(): string | undefined {
  const flag = process.env.D2L_CACHE?.toLowerCase();
  if (flag === 'off' || flag === 'false' || flag === '0') return undefined;
  return process.env.D2L_CACHE_DIR || join(homedir(), '.d2l-mcp-cache');
}

/** Most disk the text cache may use (D2L_CACHE_MAX_MB, default 200). */
export function cacheMaxBytes(): number {
  const mb = Number(process.env.D2L_CACHE_MAX_MB || '200');
  return (Number.isFinite(mb) && mb > 0 ? mb : 200) * 1024 * 1024;
}

/**
 * OCR for scanned PDFs: "auto" (default) runs it when `tesseract` and `pdftoppm` are installed,
 * "off" never does.
 */
export function ocrMode(): 'auto' | 'off' {
  return ['off', 'false', '0'].includes(process.env.D2L_OCR?.toLowerCase() ?? '') ? 'off' : 'auto';
}

/** Most pages OCR reads from one PDF (D2L_OCR_MAX_PAGES, default 40). */
export function ocrMaxPages(): number {
  const n = Number(process.env.D2L_OCR_MAX_PAGES || '40');
  return Number.isInteger(n) && n > 0 ? n : 40;
}

/**
 * The courses that count as "active" when D2L's own dates can't be trusted:
 * D2L_ACTIVE_COURSES, a comma-separated list of orgUnitIds. Undefined when unset.
 */
export function activeCourseOverride(): number[] | undefined {
  const raw = process.env.D2L_ACTIVE_COURSES?.trim();
  if (!raw) return undefined;
  const ids = raw.split(',').map((s) => Number(s.trim()));
  if (ids.some((id) => !Number.isInteger(id) || id <= 0)) {
    throw new Error(`D2L_ACTIVE_COURSES must be comma-separated course IDs, got "${raw}".`);
  }
  return ids;
}

/** Where `d2l-mcp-sync` writes its Markdown copy of each course (D2L_SYNC_DIR, default ~/d2l-courses). */
export function syncDir(): string {
  return process.env.D2L_SYNC_DIR || join(homedir(), 'd2l-courses');
}
