import { existsSync, readFileSync } from 'fs';
import { homedir } from 'os';
import { join } from 'path';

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
 * Where the browser profile (cookies, SSO state) lives.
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

/**
 * The school Google account to sign Google Drive into: D2L_GOOGLE_EMAIL, else D2L_USERNAME
 * (school emails are usually the same for Microsoft and Google). Undefined when neither is set.
 */
export function googleEmail(env: NodeJS.ProcessEnv = process.env): string | undefined {
  return env.D2L_GOOGLE_EMAIL?.trim() || env.D2L_USERNAME?.trim() || undefined;
}

/** An on/off setting: "true"/"1" is true, "false"/"0" is false, anything else (or unset) undefined. */
function envFlag(name: string, env: NodeJS.ProcessEnv = process.env): boolean | undefined {
  const v = env[name]?.toLowerCase();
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
  return {
    host: env.D2L_HTTP_HOST || '127.0.0.1',
    port,
    token: env.D2L_HTTP_TOKEN || undefined,
    allowNoAuth: env.D2L_HTTP_ALLOW_NO_AUTH === 'true',
    enableDownload: envFlag('D2L_HTTP_ENABLE_DOWNLOAD', env) === true,
    allowSessionPush: envFlag('D2L_HTTP_ALLOW_SESSION_PUSH', env) !== false,
    oauth: envFlag('D2L_OAUTH', env) === true,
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

/** Where Google Chrome is installed by default, per platform. Used when it exists. */
export const SYSTEM_CHROME: Partial<Record<NodeJS.Platform, string>> = {
  darwin: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
};

/**
 * Which browser binary to launch, or undefined to let Selenium Manager find Chrome (and
 * download Chrome for Testing if there is none):
 *  1. D2L_BROWSER_PATH, if set;
 *  2. else Google Chrome at its default location, if it is installed there (macOS);
 *  3. else whatever Selenium Manager finds.
 */
export function browserPath(
  platform: NodeJS.Platform = process.platform,
  exists: (path: string) => boolean = existsSync
): string | undefined {
  const configured = process.env.D2L_BROWSER_PATH;
  // "playwright" meant Playwright's own Chromium, which is gone: treat it as unset.
  if (configured && configured.toLowerCase() !== 'playwright') return configured;
  const chrome = SYSTEM_CHROME[platform];
  return chrome && exists(chrome) ? chrome : undefined;
}

/**
 * Extra Chrome command-line flags from D2L_BROWSER_ARGS, separated by spaces; a value with
 * spaces goes in double quotes, e.g. --proxy-server=http://proxy:3128 --host-rules="MAP a b".
 */
export function browserArgs(value: string | undefined = process.env.D2L_BROWSER_ARGS): string[] {
  return ((value ?? '').match(/(?:[^\s"]+|"[^"]*")+/g) ?? []).map((arg) => arg.replace(/"/g, ''));
}

/**
 * Which chromedriver to use, or undefined for Selenium Manager to fetch the matching one:
 *  1. D2L_CHROMEDRIVER_PATH, if set;
 *  2. on Linux on ARM (Raspberry Pi), where Selenium Manager has no downloads, the system
 *     one (/usr/bin/chromedriver, from the chromium-driver package), if it is there.
 */
export function chromedriverPath(
  platform: NodeJS.Platform = process.platform,
  arch: string = process.arch,
  exists: (path: string) => boolean = existsSync
): string | undefined {
  if (process.env.D2L_CHROMEDRIVER_PATH) return process.env.D2L_CHROMEDRIVER_PATH;
  if (platform === 'linux' && arch.startsWith('arm') && exists('/usr/bin/chromedriver')) return '/usr/bin/chromedriver';
  return undefined;
}

const MB = 1024 * 1024;

/** A size setting in megabytes, as bytes; `fallbackMb` when unset or not a positive number. */
function envMegabytes(name: string, fallbackMb: number): number {
  const mb = Number(process.env[name] || fallbackMb);
  return (Number.isFinite(mb) && mb > 0 ? mb : fallbackMb) * MB;
}

/** Largest file read_file will fetch, in bytes (D2L_MAX_FILE_MB, default 50). */
export function maxFileBytes(): number {
  return envMegabytes('D2L_MAX_FILE_MB', 50);
}

/** The error for a file over D2L_MAX_FILE_MB. `name` says which file, when there are several. */
export function fileTooLargeError(name = 'File'): Error {
  return new Error(`${name} is over the ${maxFileBytes() / MB} MB limit (D2L_MAX_FILE_MB).`);
}

/** Key used by Gmail's contacts autocomplete endpoint. */
export function gmailApiKey(): string {
  const key = process.env.D2L_GMAIL_API_KEY?.trim();
  if (!key) {
    throw new Error('Set D2L_GMAIL_API_KEY to look up contacts, or provide the full email address.');
  }
  return key;
}

/** Whether draft_email and send_email are offered (D2L_EMAIL=off leaves them out). */
export function emailEnabled(): boolean {
  return envFlag('D2L_EMAIL') !== false && process.env.D2L_EMAIL?.toLowerCase() !== 'off';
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
  return envMegabytes('D2L_CACHE_MAX_MB', 200);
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
