/**
 * Google Drive through the school Google account, with the same saved browser profile as D2L.
 *
 * Nothing here uses the Google Drive API (that needs a Google Cloud project and, for school
 * accounts, an administrator's approval). Instead the profile is signed into Google like a
 * person would be, and files are fetched from the same export/download addresses Drive's own
 * "Download" menu uses, with the profile's cookies.
 *
 * Sign-in is automatic: when Google asks for it, the school email is typed on Google's page,
 * Google hands over to the school's Microsoft sign-in, and that is filled in with
 * D2L_USERNAME / D2L_PASSWORD (see login-page.ts). The Microsoft session D2L already uses is
 * often still valid, in which case no password is typed at all.
 */
import type { Browser as BrowserContext } from './browser.js';
import { launchProfile, withProfile } from './auth.js';
import type { DownloadedFile } from './client.js';
import { fileTooLargeError, googleEmail, isHeadlessOnly, loginCredentials, maxFileBytes, sessionPath } from './config.js';
import { DriveEntry, DriveRef, exportUrl, FetchPurpose, parseDriveUrl, parseFolderView, parseSearchResponse, viewUrl } from './drive-url.js';
import { googleSignInUrl, isGoogleLogin, isMicrosoftLogin, isSignedInGooglePage, tryGoogleLogin } from './login-page.js';
import { restoreCookies, saveCookies } from './saved-cookies.js';
import { GoogleSignInNeededError, markGoogleSignedIn, markGoogleSignedOut } from './session.js';
import { filenameFromHeaders } from './tools/files.js';

const AUTO_SIGN_IN_MS = 90_000;
const MANUAL_SIGN_IN_MS = 180_000;
const SEARCH_WAIT_MS = 15_000;

/** Returned by a step that found Google asking for a sign-in. */
export const SIGNED_OUT = Symbol('signed out');
export type Step<T> = (context: BrowserContext) => Promise<T | typeof SIGNED_OUT>;

async function openProfile(headless: boolean): Promise<BrowserContext> {
  const context = await launchProfile(sessionPath(), { headless, width: 1280, height: 800 });
  try {
    await restoreCookies(context);
  } catch (error) {
    console.error('Could not restore saved cookies:', error instanceof Error ? error.message : error);
  }
  return context;
}

export const onSignInPage = (url: string) => isGoogleLogin(url) || isMicrosoftLogin(url);

/**
 * Sign the profile into Google. With the school login configured this needs no person and
 * no window. Without it, a window opens for a person if there is a screen. Returns the
 * context to carry on with (a new, visible one in that last case).
 */
async function signIn(context: BrowserContext, options: { visible?: boolean } = {}): Promise<BrowserContext> {
  const credentials = loginCredentials();
  const email = googleEmail();
  if (credentials && email) {
    const autoSignIn = async (ctx: BrowserContext) => {
      const page = await ctx.newPage();
      try {
        await tryGoogleLogin(page, credentials, email, AUTO_SIGN_IN_MS);
        console.error(`Signed in to Google Drive as ${email}.`);
      } finally {
        await page.close().catch(() => undefined);
      }
    };
    if (!options.visible) {
      try {
        await autoSignIn(context);
        return context;
      } catch (error) {
        // Google turns some background browsers away at sign-in. With a screen, do the same
        // automatic sign-in in a normal window instead; nobody has to type anything.
        if (!(error instanceof GoogleSignInNeededError && error.browserRefused) || isHeadlessOnly()) throw error;
        console.error('Google refused the background browser; signing in again in a window...');
      }
    }
    await context.close().catch(() => undefined);
    const windowed = await openProfile(false);
    const page = await windowed.newPage();
    try {
      await tryGoogleLogin(page, credentials, email, AUTO_SIGN_IN_MS);
      console.error(`Signed in to Google Drive as ${email}.`);
    } catch (error) {
      // There is a window and maybe a person: rather than closing it, let them finish.
      console.error(
        `Automatic Google sign-in got stuck: ${error instanceof Error ? error.message : error}\n` +
          `Finish signing in in the browser window; waiting up to ${MANUAL_SIGN_IN_MS / 60_000} minutes...`
      );
      try {
        await page.waitForURL((url) => isSignedInGooglePage(url), MANUAL_SIGN_IN_MS);
      } catch {
        await windowed.close().catch(() => undefined);
        throw error;
      }
    }
    await page.close().catch(() => undefined);
    return windowed;
  }
  if (isHeadlessOnly()) {
    markGoogleSignedOut();
    throw new GoogleSignInNeededError();
  }
  console.error('Not signed in to Google: opening a window to sign in...');
  await context.close().catch(() => undefined);
  const visible = await openProfile(false);
  const page = await visible.newPage();
  await page.goto(googleSignInUrl(email));
  try {
    await page.waitForURL((url) => isSignedInGooglePage(url), MANUAL_SIGN_IN_MS);
  } catch {
    await visible.close();
    markGoogleSignedOut();
    throw new GoogleSignInNeededError('Google sign-in was not finished in the window in time.');
  }
  await page.close();
  return visible;
}

/**
 * Run `step` with the signed-in profile. If Google asks for a sign-in, sign in (automatically
 * when the school login is set) and run it once more. Queued with every other use of the profile.
 * Used by Drive here and by Gmail (gmail.ts).
 */
export function withGoogle<T>(step: Step<T>): Promise<T> {
  return withProfile(async () => {
    let context = await openProfile(true);
    try {
      let result = await step(context);
      if (result === SIGNED_OUT) {
        context = await signIn(context);
        result = await step(context);
        if (result === SIGNED_OUT) {
          markGoogleSignedOut();
          throw new GoogleSignInNeededError('Signed in to Google, but Google still asks for a sign-in. Run `d2l-mcp-auth --google` and check the account.');
        }
      }
      markGoogleSignedIn();
      await saveCookies(context).catch(() => undefined);
      return result;
    } finally {
      await context.close().catch(() => undefined);
    }
  });
}

interface Got {
  status: number;
  url: string;
  headers: Record<string, string>;
  body: Buffer;
}

/** GET with the profile's cookies. Google answers a signed-out request with a redirect to its sign-in page. */
async function get(context: BrowserContext, url: string): Promise<Got | typeof SIGNED_OUT> {
  const response = await context.get(url, { maxRedirects: 10 });
  if (onSignInPage(response.url)) return SIGNED_OUT;
  const limit = maxFileBytes();
  if (Number(response.headers['content-length'] || 0) > limit) throw fileTooLargeError();
  if (response.body.length > limit) throw fileTooLargeError();
  return response;
}

function checkStatus(got: Got, what: string): void {
  if (got.status === 401 || got.status === 403) {
    throw new Error(`The school Google account cannot open this ${what}: no access, or its owner turned off downloading.`);
  }
  if (got.status === 404) throw new Error(`This ${what} was not found on Google Drive (deleted, or the link is wrong).`);
  if (got.status >= 400) throw new Error(`Google Drive answered ${got.status} for this ${what}.`);
}

/** What a bare id or an open?id= link is, by following Drive's redirect to the real page. */
async function resolve(context: BrowserContext, ref: DriveRef): Promise<DriveRef | typeof SIGNED_OUT> {
  if (ref.kind !== 'unknown') return ref;
  const got = await get(context, `https://drive.google.com/open?id=${ref.id}`);
  if (got === SIGNED_OUT) return SIGNED_OUT;
  checkStatus(got, 'file');
  try {
    const found = parseDriveUrl(got.url);
    if (found.kind !== 'unknown') return { ...found, id: found.id || ref.id };
  } catch {
    // fall through
  }
  return { kind: 'file', id: ref.id };
}

/** Big files get a "can't scan for viruses" page first; its form leads to the real download. */
function confirmUrl(html: string): string | null {
  const form = /<form[^>]+id="download-form"[^>]+action="([^"]+)"[\s\S]*?<\/form>/.exec(html);
  if (!form) return null;
  const url = new URL(form[1].replace(/&amp;/g, '&'));
  for (const m of form[0].matchAll(/<input[^>]+name="([^"]+)"[^>]+value="([^"]*)"/g)) url.searchParams.set(m[1], m[2]);
  return url.toString();
}

export async function resolveDriveLink(link: string): Promise<DriveRef> {
  const ref = parseDriveUrl(link);
  return ref.kind === 'unknown' ? withGoogle<DriveRef>((context) => resolve(context, ref)) : ref;
}

/**
 * Download a Google Drive file's contents: Docs as Word, Sheets as Excel, Slides as
 * PowerPoint (or each as PDF for pictures of pages), other files as they are. A folder
 * comes back as a text listing of what's in it.
 */
export async function fetchDriveFile(link: string, purpose: FetchPurpose = 'text'): Promise<DownloadedFile | string> {
  const start = parseDriveUrl(link);
  if (start.kind === 'folder') return folderText(await listDriveFolder(link));

  return withGoogle<DownloadedFile | string>(async (context) => {
    const ref = await resolve(context, start);
    if (ref === SIGNED_OUT) return SIGNED_OUT;
    if (ref.kind === 'folder') {
      const folder = await loadDriveFolder(context, ref.id);
      return folder === SIGNED_OUT ? SIGNED_OUT : folderText(folder);
    }
    const target = exportUrl(ref, purpose)!;
    let got = await get(context, target.url);
    if (got === SIGNED_OUT) return SIGNED_OUT;
    checkStatus(got, ref.kind === 'file' ? 'file' : ref.kind);
    const type = got.headers['content-type'] || 'application/octet-stream';
    if (ref.kind === 'file' && type.includes('text/html')) {
      const next = confirmUrl(got.body.toString('utf-8'));
      if (next) {
        got = await get(context, next);
        if (got === SIGNED_OUT) return SIGNED_OUT;
        checkStatus(got, 'file');
      }
    }
    let filename = filenameFromHeaders(got.headers['content-disposition'] || '', `${ref.id}${target.ext}`);
    if (target.ext && !filename.toLowerCase().endsWith(target.ext)) filename += target.ext;
    return { data: got.body, contentType: got.headers['content-type'] || 'application/octet-stream', filename };
  });
}

export interface FolderListing {
  title: string;
  url: string;
  entries: DriveEntry[];
  warnings?: string[];
}

/** Walk Drive folders breadth first, opening one level unless requested. */
export async function listDriveFolder(link: string, depth = 1): Promise<FolderListing> {
  const ref = parseDriveUrl(link);
  if (ref.kind !== 'folder' && ref.kind !== 'unknown') throw new Error('That link is a file, not a folder: read it with read_file (source "google_drive").');
  return withGoogle<FolderListing>(async (context) => {
    const root = await loadDriveFolder(context, ref.id);
    if (root === SIGNED_OUT || depth <= 1) return root;
    const seen = new Set([ref.id]);
    const entries: DriveEntry[] = [];
    const warnings: string[] = [];
    const queue = [{ listing: root, level: 1 }];
    let attempted = 1;
    for (const { listing, level } of queue) {
      for (const entry of listing.entries) {
        if (seen.has(entry.id)) continue;
        seen.add(entry.id);
        entries.push({ ...entry, parent: listing.url });
        if (entry.kind !== 'folder' || level >= depth) continue;
        if (attempted >= 20) {
          if (!warnings.includes('Stopped at 20 folders.')) warnings.push('Stopped at 20 folders.');
          continue;
        }
        try {
          attempted++;
          const child = await loadDriveFolder(context, entry.id);
          if (child === SIGNED_OUT) return SIGNED_OUT;
          queue.push({ listing: child, level: level + 1 });
        } catch (error) {
          warnings.push(entry.title + ': ' + (error instanceof Error ? error.message : String(error)));
        }
      }
    }
    return { ...root, entries, warnings };
  });
}

async function loadDriveFolder(context: BrowserContext, id: string): Promise<FolderListing | typeof SIGNED_OUT> {
  const got = await get(context, `https://drive.google.com/embeddedfolderview?id=${id}`);
  if (got === SIGNED_OUT) return SIGNED_OUT;
  checkStatus(got, 'folder');
  const { title, entries } = parseFolderView(got.body.toString('utf-8'));
  return { title: title || id, url: viewUrl({ kind: 'folder', id }), entries };
}

function folderText(folder: FolderListing): string {
  const lines = [`Google Drive folder "${folder.title}" (${folder.entries.length} items): ${folder.url}`];
  for (const e of folder.entries) lines.push(`- [${e.kind}] ${e.title}${e.modified ? ` (modified ${e.modified})` : ''}: ${e.url}`);
  lines.push('', 'Read a file with read_file {"source":"google_drive","url":"<its url>"}.');
  return lines.join('\n');
}

/**
 * Search the school Drive the way a person would: open Drive's search page and collect the
 * file lists the page itself downloads, falling back to the rows it shows. This leans on
 * how Drive's web page works today, so it is the part most likely to need fixing later.
 */
export async function searchDrive(query: string, limit = 25): Promise<DriveEntry[]> {
  const q = query.trim();
  if (!q) throw new Error('query is empty.');
  return withGoogle(async (context) => {
    const page = await context.newPage();
    const found = new Map<string, DriveEntry>();
    // The file lists the page downloads: from the network events Chrome logs. A response's
    // body can be read once it has finished loading.
    const sent = new Map<string, string>(); // requestId -> URL and POST body
    const collect = async () => {
      for (const { method, params } of await context.networkEvents()) {
        if (method === 'Network.requestWillBeSent') {
          const url = String(params.request?.url ?? '');
          if (!/clients6\.google\.com\/(batch\/)?drive|\/drive\/v[23](internal|beta)?\/files/.test(url)) continue;
          let body = String(params.request?.postData ?? '');
          if (!body && params.request?.hasPostData) body = await context.requestPostData(params.requestId);
          sent.set(params.requestId, `${url} ${body}`);
        } else if (method === 'Network.loadingFinished' && sent.has(params.requestId)) {
          const request = decodeURIComponent(sent.get(params.requestId)!).replace(/\+/g, ' ');
          if (!/fullText|title contains|name contains/i.test(request)) continue; // other lists on the page (recent files, sidebar)
          try {
            for (const e of parseSearchResponse(await context.responseBody(params.requestId))) if (!found.has(e.id)) found.set(e.id, e);
          } catch {
            // a response we can't read: ignore it
          }
        }
      }
    };
    try {
      await context.networkEvents(); // start from this search's requests
      await page.goto(`https://drive.google.com/drive/search?q=${encodeURIComponent(q)}`);
      if (onSignInPage(await page.url())) return SIGNED_OUT;
      for (let waited = 0; !found.size && waited < SEARCH_WAIT_MS; waited += 500) {
        await collect();
        if (!found.size) await page.wait(500);
      }
      if (onSignInPage(await page.url())) return SIGNED_OUT;

      if (!found.size) {
        // Fallback: the rows on the page (title only; the kind is worked out when read).
        const rows = await page
          .evaluate<Array<{ id: string; label: string }>>(
            `return [...document.querySelectorAll('[data-id]')].map((e) => ({ id: e.getAttribute('data-id') || '', ` +
              `label: e.getAttribute('aria-label') || (e.textContent || '').trim().split('\\n')[0] }))`
          )
          .catch(() => [] as Array<{ id: string; label: string }>);
        for (const r of rows) {
          if (!/^[A-Za-z0-9_-]{20,}$/.test(r.id) || !r.label || found.has(r.id)) continue;
          found.set(r.id, { title: r.label.slice(0, 200), id: r.id, kind: 'unknown', url: viewUrl({ kind: 'unknown', id: r.id }) });
        }
      }
      return [...found.values()].slice(0, limit);
    } finally {
      await page.close().catch(() => undefined);
    }
  });
}

/**
 * For `d2l-mcp-auth --google`: sign in now in a window (still filled in automatically when
 * the school login is set), even if Google would refuse a background browser.
 */
export async function signInWithWindow(): Promise<void> {
  await withProfile(async () => {
    let context = await openProfile(false);
    try {
      const got = await get(context, 'https://drive.google.com/drive/my-drive');
      if (got === SIGNED_OUT) {
        context = await signIn(context, { visible: true });
        if ((await get(context, 'https://drive.google.com/drive/my-drive')) === SIGNED_OUT) {
          throw new GoogleSignInNeededError('Google sign-in did not finish.');
        }
      }
      markGoogleSignedIn();
      await saveCookies(context);
    } finally {
      await context.close().catch(() => undefined);
    }
  });
}

/** Check (and, if needed, make) the Google sign-in. */
export async function ensureGoogleSignedIn(): Promise<void> {
  await withGoogle(async (context) => {
    const got = await get(context, 'https://drive.google.com/drive/my-drive');
    return got === SIGNED_OUT ? SIGNED_OUT : true;
  });
}

let inFlight: Promise<void> | null = null;

/**
 * Sign in to Google now, but wait at most `waitMs` (MCP clients give up on long tool calls).
 * A sign-in still running carries on in the background; asking again joins it.
 */
export async function googleSignIn(waitMs: number): Promise<'signed_in' | 'in_progress'> {
  inFlight ??= ensureGoogleSignedIn().finally(() => {
    inFlight = null;
  });
  const attempt = inFlight;
  attempt.catch(() => undefined);
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<'in_progress'>((r) => {
    timer = setTimeout(() => r('in_progress'), waitMs);
  });
  try {
    return await Promise.race([attempt.then(() => 'signed_in' as const), timeout]);
  } finally {
    clearTimeout(timer);
  }
}
