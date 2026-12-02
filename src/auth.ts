/**
 * Getting from the saved browser session to a Brightspace API token.
 *
 * Brightspace's own web pages call its API with a short-lived bearer token. We open the
 * home page in the saved browser profile, watch its outgoing API requests and keep the
 * token they carry. The profile's cookies are what keep you logged in between runs.
 *
 * When the profile is no longer logged in:
 *  - with a display: a visible browser window opens so you can log in;
 *  - headless-only (no display, or HTTP mode): SessionExpiredError, so the caller can tell you.
 */
import { Browser, type Cookie } from './browser.js';
import { appendFileSync, chmodSync, existsSync, mkdirSync } from 'fs';
import { homedir } from 'os';
import { join } from 'path';
import { d2lBaseUrl, isHeadlessOnly, loginCredentials, sessionPath } from './config.js';
import { isLoginPage, tryAutoLogin } from './login-page.js';
import { markSessionExpired, markSessionValid, SessionExpiredError } from './session.js';
import { restoreCookies, saveCookies, writeSavedCookies } from './saved-cookies.js';

const TOKEN_TTL_MS = 60 * 60 * 1000; // Brightspace tokens last about an hour
const TOKEN_REFRESH_MARGIN_MS = 5 * 60 * 1000;

/** How long to wait for each step, depending on whether a person may be logging in. */
const TIMEOUTS = {
  ssoRedirect: { unattended: 15_000, interactive: 60_000 },
  passwordLogin: 90_000,
  tokenCapture: { unattended: 10_000, interactive: 120_000 },
  tokenAfterSignIn: 30_000,
  manualLogin: 120_000,
};

let tokenCache = { token: '', expiresAt: 0 };
let inFlight: Promise<string> | null = null;

/**
 * Chrome can only have the saved profile open once at a time. Every use of it (token
 * refresh, cookie-based download, session import) runs through this queue.
 */
let profileQueue: Promise<unknown> = Promise.resolve();
export function withProfile<T>(fn: () => Promise<T>): Promise<T> {
  const run = profileQueue.then(fn, fn);
  profileQueue = run.catch(() => undefined);
  return run;
}

/** Where each Chrome launch and close is written, to find what keeps the profile busy. */
const LAUNCH_LOG: string = process.env.D2L_LAUNCH_LOG || join(homedir(), '.d2l-mcp-launches.log');

function logLaunch(line: string): void {
  try {
    appendFileSync(LAUNCH_LOG, `${new Date().toISOString()} pid=${process.pid} ${line}\n`);
  } catch {
    // logging must never break a launch
  }
}

/** Open a browser on a saved profile. Close it when done. */
export async function launchProfile(profile: string, options: { headless: boolean; width?: number; height?: number }): Promise<Browser> {
  const caller: string = (new Error().stack ?? '')
    .split('\n')
    .slice(2)
    .map((l) => l.trim().replace(/^at /, '').replace(/\(?file:\/\/.*\/(src|dist)\//, '').replace(/\)$/, ''))
    .filter((l) => !l.startsWith('node:') && !l.includes('node:internal'))
    .join(' < ');
  const started: number = Date.now();
  logLaunch(`LAUNCH headless=${options.headless} via ${caller}`);
  let browser: Browser;
  try {
    browser = await Browser.launch(profile, options);
  } catch (error) {
    logLaunch(`LAUNCH FAILED after ${Date.now() - started}ms: ${error instanceof Error ? error.message.split('\n')[0] : error}`);
    throw error;
  }
  const close = browser.close.bind(browser);
  browser.close = async () => {
    logLaunch(`CLOSE after ${((Date.now() - started) / 1000).toFixed(1)}s (launched via ${caller.split(' < ')[0]})`);
    await close();
  };
  return browser;
}

/** Open the saved profile, putting back the login cookies Chromium dropped on the last close. */
async function launch(headless: boolean, restore = true): Promise<Browser> {
  const context = await launchProfile(sessionPath(), { headless, width: 1280, height: 720 });
  if (restore) {
    try {
      await restoreCookies(context);
    } catch (error) {
      console.error('Could not restore saved cookies:', error instanceof Error ? error.message : error);
    }
  }
  return context;
}

function expired(): never {
  markSessionExpired();
  throw new SessionExpiredError();
}

/**
 * Open the home page and capture the bearer token from its API calls.
 * `unattended`: nobody is watching, so give up quickly if a login is needed.
 * Returns null when a login is needed and `unattended` is true.
 */
async function captureToken(context: Browser, unattended: boolean): Promise<string | null> {
  const mode = unattended ? 'unattended' : 'interactive';
  const page = await context.newPage();
  let token = '';
  const apiRequests = new Set<string>();
  /** Look through the requests the page made since last time for one carrying the token. */
  const scan = async () => {
    for (const event of await context.networkEvents()) {
      const { method, params } = event;
      if (method === 'Network.requestWillBeSent' && String(params.request?.url).includes('/d2l/api/')) {
        apiRequests.add(params.requestId);
        const found = bearer(params.request?.headers);
        if (found) token = found;
      } else if (method === 'Network.requestWillBeSentExtraInfo' && apiRequests.has(params.requestId)) {
        const found = bearer(params.headers);
        if (found) token = found;
      }
    }
  };

  try {
    await page.goto(`${d2lBaseUrl()}/d2l/home`);
    await scan();

    let signedInJustNow = false;
    if (isLoginPage(await page.url())) {
      if (await tryAutoLogin(page, loginCredentials(), { sso: TIMEOUTS.ssoRedirect[mode], password: TIMEOUTS.passwordLogin })) {
        signedInJustNow = true;
        // Sign-in can land on a page that makes no API calls; load home again so one carries a token.
        await scan();
        if (!token) {
          await page.goto(`${d2lBaseUrl()}/d2l/home`);
          await scan();
        }
      } else if (unattended) {
        return null;
      }
    }

    // Right after a sign-in the session is known good, so allow longer than a routine refresh.
    const wait = signedInJustNow ? Math.max(TIMEOUTS.tokenCapture[mode], TIMEOUTS.tokenAfterSignIn) : TIMEOUTS.tokenCapture[mode];
    const deadline = Date.now() + wait;
    while (!token && Date.now() < deadline) {
      if (isLoginPage(await page.url())) {
        if (unattended) return null;
        await page.wait(2000); // a person is logging in
        await scan();
        continue;
      }
      // Logged in; nudge the page into making API calls if it hasn't yet.
      await page.wait(2000);
      await page.evaluate('window.scrollBy(0, 100)').catch(() => undefined);
      await page.wait(1000);
      await scan();
    }

    if (!token) {
      if (unattended) return null;
      throw new Error('Failed to capture authentication token. Please try again.');
    }
    return token;
  } finally {
    await page.close();
  }
}

/** The token in a request's Authorization header, or ''. */
function bearer(headers: Record<string, string> | undefined): string {
  for (const [name, value] of Object.entries(headers ?? {})) {
    if (name.toLowerCase() === 'authorization' && /^Bearer /.test(value)) return value.slice(7);
  }
  return '';
}

async function fetchToken(): Promise<string> {
  // With a saved session or automatic-login credentials, try quietly first; only show a
  // window if that fails and there is a screen to show it on.
  const quiet = existsSync(sessionPath()) || loginCredentials() !== undefined;
  const headlessOnly = isHeadlessOnly();
  if (!quiet && headlessOnly) expired();

  let context = await launch(quiet);
  try {
    let token = await captureToken(context, quiet);
    if (token === null) {
      await context.close();
      if (headlessOnly) expired();
      console.error('Session expired, opening browser for login...');
      context = await launch(false);
      token = await captureToken(context, false);
    }
    if (!token) expired();

    await saveCookies(context);
    tokenCache = { token, expiresAt: Date.now() + TOKEN_TTL_MS };
    markSessionValid(tokenCache.expiresAt);
    return token;
  } finally {
    await context.close();
  }
}

/** A valid API token, from cache or from the saved session. */
export async function getToken(): Promise<string> {
  const now = Date.now();
  if (tokenCache.token && now < tokenCache.expiresAt - TOKEN_REFRESH_MARGIN_MS) {
    return tokenCache.token;
  }
  // Several tool calls can arrive at once; launch at most one browser for them.
  inFlight ??= withProfile(fetchToken).finally(() => {
    inFlight = null;
  });
  // Close to expiry but not past it: keep using the current token while a new one is fetched
  // in the background, so this call doesn't wait for a browser. A 401 still forces a refresh.
  if (tokenCache.token && now < tokenCache.expiresAt) {
    inFlight.catch(() => undefined);
    return tokenCache.token;
  }
  return inFlight;
}

/**
 * Get a fresh token now (signing in again if the session has ended), but wait at most
 * `waitMs`. MCP clients give up on a tool call after a while, so a long sign-in carries on
 * in the background and the caller is told to ask again; asking again joins that same
 * attempt rather than starting another browser. Rejects with the sign-in's own error
 * (two-step verification, wrong password...) when it fails within `waitMs`.
 */
export async function signInAgain(waitMs: number): Promise<'signed_in' | 'in_progress'> {
  if (!inFlight) clearTokenCache();
  const attempt = getToken();
  attempt.catch(() => undefined); // if we stop waiting, a later failure must not go unhandled
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<'in_progress'>((resolve) => {
    timer = setTimeout(() => resolve('in_progress'), waitMs);
  });
  try {
    return await Promise.race([attempt.then(() => 'signed_in' as const), timeout]);
  } finally {
    clearTimeout(timer);
  }
}

export function clearTokenCache(): void {
  tokenCache = { token: '', expiresAt: 0 };
}

export function getTokenExpiry(): number {
  return tokenCache.expiresAt;
}

/**
 * Run `fn` with a logged-in browser context, for requests that need the session's cookies
 * rather than the API token (files under /content/). The context is closed afterwards.
 */
export function withAuthenticatedContext<T>(fn: (context: Browser) => Promise<T>): Promise<T> {
  return withProfile(async () => {
    const context = await getAuthenticatedContext();
    try {
      return await fn(context);
    } finally {
      await context.close();
    }
  });
}

/**
 * Replace the saved session's cookies (from `d2l-mcp-auth --export`, or pushed over HTTP),
 * then check that they work. Returns the new token's expiry.
 */
export async function importCookies(cookies: Cookie[]): Promise<number> {
  await withProfile(async () => {
    mkdirSync(sessionPath(), { recursive: true, mode: 0o700 });
    chmodSync(sessionPath(), 0o700);
    const context = await launch(true, false);
    try {
      await context.clearCookies();
      await context.addCookies(cookies);
      // Keep the imported set as the saved copy too, so an older copy can't be restored over it.
      writeSavedCookies(await context.cookies());
    } finally {
      await context.close();
    }
  });
  clearTokenCache();
  await getToken();
  return tokenCache.expiresAt;
}

/** Use withAuthenticatedContext instead: this one is not queued. The caller must close it. */
async function getAuthenticatedContext(): Promise<Browser> {
  const quiet = existsSync(sessionPath()) || loginCredentials() !== undefined;
  const headlessOnly = isHeadlessOnly();
  if (!quiet && headlessOnly) expired();

  let headless = quiet;
  let context = await launch(headless);
  try {
    let page = await context.newPage();
    await page.goto(`${d2lBaseUrl()}/d2l/home`);

    const mode = headless ? 'unattended' : 'interactive';
    const auto = { sso: TIMEOUTS.ssoRedirect[mode], password: TIMEOUTS.passwordLogin };
    if (isLoginPage(await page.url()) && !(await tryAutoLogin(page, loginCredentials(), auto))) {
      if (headless) {
        await context.close();
        if (headlessOnly) expired();
        console.error('Session expired, opening browser for login...');
        headless = false;
        context = await launch(false);
        page = await context.newPage();
        await page.goto(`${d2lBaseUrl()}/d2l/home`);
      }
      // A person is at the window: wait for them to finish logging in.
      await page.waitForURL((url) => !isLoginPage(url), TIMEOUTS.manualLogin);
    }

    await page.close();
    await saveCookies(context);
    markSessionValid();
    return context;
  } catch (error) {
    await context.close();
    throw error;
  }
}
