import { hostname } from 'os';
import { notifyUrl } from './config.js';

/**
 * Login-session state shared by the auth module, the API client and the tools:
 * whether the saved session last worked, the error raised when it has expired, and
 * the file format `d2l-mcp-auth --export` / `--import` use.
 */

export const SESSION_EXPIRED_MESSAGE =
  'D2L session expired or missing. Log in again by running `d2l-mcp-auth` on this machine, ' +
  'or on your laptop run `d2l-mcp-auth --push <server URL>` to send it a fresh login.';

/** Thrown when the saved session can no longer produce an API token and no one can log in interactively. */
export class SessionExpiredError extends Error {
  constructor(message: string = SESSION_EXPIRED_MESSAGE) {
    super(message);
    this.name = 'SessionExpiredError';
  }
}

export const GOOGLE_SIGN_IN_MESSAGE =
  'Not signed in to the school Google account, and automatic sign-in could not run. Set D2L_USERNAME and ' +
  'D2L_PASSWORD (the school login) so the server signs in by itself, or run `d2l-mcp-auth --google` once.';

/**
 * Thrown when Google Drive needs a sign-in that can't happen now. A SessionExpiredError,
 * so batch reads stop on it the same way, but reported with its own prefix.
 */
export class GoogleSignInNeededError extends SessionExpiredError {
  /** Google turned the browser away ("may not be secure"): a visible window may still work. */
  readonly browserRefused: boolean;
  constructor(message: string = GOOGLE_SIGN_IN_MESSAGE, options: { browserRefused?: boolean } = {}) {
    super(message);
    this.name = 'GoogleSignInNeededError';
    this.browserRefused = options.browserRefused ?? false;
  }
}

let googleState: SessionState = 'unknown';
let googleLastSuccessAt: number | null = null;

export function markGoogleSignedIn(): void {
  googleState = 'valid';
  googleLastSuccessAt = Date.now();
}

export function markGoogleSignedOut(): void {
  googleState = 'expired';
}

export function getGoogleStatus(): { state: SessionState; lastSuccessAt: string | null } {
  return { state: googleState, lastSuccessAt: googleLastSuccessAt === null ? null : new Date(googleLastSuccessAt).toISOString() };
}

export type SessionState = 'unknown' | 'valid' | 'expired';

export interface SessionStatus {
  state: SessionState;
  /** ISO time of the last successful token capture or API call. */
  lastSuccessAt: string | null;
  /** ISO time the session was last found to be expired. */
  lastFailureAt: string | null;
  /** ISO time the cached API token stops being reused (tokens are refreshed from the session after this). */
  tokenExpiresAt: string | null;
  message: string;
}

let state: SessionState = 'unknown';
let lastSuccessAt: number | null = null;
let lastFailureAt: number | null = null;
let tokenExpiresAt: number | null = null;

export function markSessionValid(tokenExpiry?: number): void {
  state = 'valid';
  lastSuccessAt = Date.now();
  if (tokenExpiry !== undefined) tokenExpiresAt = tokenExpiry;
}

export function markSessionExpired(): void {
  if (state !== 'expired') notifyExpired();
  state = 'expired';
  lastFailureAt = Date.now();
  tokenExpiresAt = null;
}

/**
 * Tell the owner the login ran out (once per expiry), if D2L_NOTIFY_URL is set. Works with
 * ntfy.sh topics and other webhooks that accept a plain-text POST. Never throws.
 */
function notifyExpired(): void {
  const url = notifyUrl();
  if (!url) return;
  const body =
    `D2L login on ${hostname()} has expired. On your laptop run: d2l-mcp-auth --push <server URL>`;
  fetch(url, { method: 'POST', body, headers: { Title: 'D2L MCP: log in again', Tags: 'warning' } }).catch(
    (error) => console.error('Could not send expiry notification:', error instanceof Error ? error.message : error)
  );
}

export function getSessionStatus(): SessionStatus {
  const iso = (t: number | null) => (t === null ? null : new Date(t).toISOString());
  const message =
    state === 'valid'
      ? 'Session is valid.'
      : state === 'expired'
        ? SESSION_EXPIRED_MESSAGE
        : 'Session has not been checked yet since the server started.';
  return {
    state,
    lastSuccessAt: iso(lastSuccessAt),
    lastFailureAt: iso(lastFailureAt),
    tokenExpiresAt: iso(tokenExpiresAt),
    message,
  };
}

/** Test helper. */
export function resetSessionStatus(): void {
  googleState = 'unknown';
  googleLastSuccessAt = null;
  state = 'unknown';
  lastSuccessAt = null;
  lastFailureAt = null;
  tokenExpiresAt = null;
}

/** A cookie as the browser reports it, and as session export files store it. */
export interface ExportedCookie {
  name: string;
  value: string;
  domain: string;
  path: string;
  expires: number;
  httpOnly: boolean;
  secure: boolean;
  sameSite: 'Strict' | 'Lax' | 'None';
}

/** The file `d2l-mcp-auth --export` writes and `--import` reads. */
export interface ExportFile {
  format: 'd2l-mcp-session';
  version: 1;
  host: string;
  exportedAt: string;
  cookies: ExportedCookie[];
}

export function parseExportFile(text: string): ExportFile {
  const data = JSON.parse(text);
  if (data?.format !== 'd2l-mcp-session' || data.version !== 1 || !Array.isArray(data.cookies)) {
    throw new Error('Not a d2l-mcp-auth --export file.');
  }
  return data as ExportFile;
}

/** "https://pi.example.com/mcp/abc" → "https://pi.example.com/session". */
export function sessionEndpoint(serverUrl: string): string {
  const url = new URL(serverUrl);
  url.pathname = url.pathname.replace(/\/mcp(\/[^/]*)?\/?$/, '').replace(/\/+$/, '') + '/session';
  url.search = '';
  url.hash = '';
  return url.toString();
}
