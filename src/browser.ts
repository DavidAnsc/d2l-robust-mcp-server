/**
 * The browser, driven with Selenium WebDriver (Chrome or Chromium through chromedriver).
 *
 * Everything else talks to the browser through this file, so the rest of the server never
 * imports Selenium:
 *  - Browser: one Chrome on the saved profile folder. Its cookies (all domains, through the
 *    Chrome DevTools Protocol), the network requests its pages made (from Chrome's
 *    performance log), and GET requests sent with its cookies.
 *  - BrowserPage: the page showing in it. Finding, clicking and typing into elements by
 *    Selector: a CSS selector, optionally narrowed by the element's text. Only visible
 *    elements count.
 *
 * chromedriver: D2L_CHROMEDRIVER_PATH if set; on a Raspberry Pi the system one
 * (/usr/bin/chromedriver); otherwise Selenium Manager (part of selenium-webdriver) fetches
 * the one that matches the installed Chrome, and Chrome itself if none is installed.
 */
import { Builder, By, Key, logging, WebDriver, WebElement } from 'selenium-webdriver';
import chrome from 'selenium-webdriver/chrome.js';
import { browserArgs, browserPath, chromedriverPath } from './config.js';
import type { ExportedCookie } from './session.js';

export type Cookie = ExportedCookie;

/** One part of a selector: elements matching `css`, and, with `text`, whose text matches it. */
export interface SelectorPart {
  css: string;
  text?: RegExp;
}
/** Elements matching any of the parts. */
export type Selector = SelectorPart | SelectorPart[];

/** A selector part. */
export const sel = (css: string, text?: RegExp): SelectorPart => ({ css, text });
/** Any element (deepest one) whose text matches. */
export const textSel = (text: RegExp): SelectorPart => ({ css: '*', text });

const parts = (s: Selector): SelectorPart[] => (Array.isArray(s) ? s : [s]);

/**
 * Runs in the page: the visible elements matching any part. A text part keeps only the
 * innermost elements whose text matches (not every element around them).
 */
const FIND_SCRIPT = `
const parts = arguments[0];
const visible = (el) => {
  if (el instanceof HTMLInputElement && el.type === 'hidden') return false;
  const style = getComputedStyle(el);
  if (style.visibility === 'hidden' || style.display === 'none') return false;
  return el.getClientRects().length > 0;
};
const text = (el) => ((el instanceof HTMLInputElement ? el.value : el.innerText) || '').replace(/\\s+/g, ' ').trim();
const found = [];
for (const p of parts) {
  let els;
  try { els = [...document.querySelectorAll(p.css)]; } catch { continue; }
  if (p.text !== null) {
    const re = new RegExp(p.text, p.flags);
    els = els.filter((el) => re.test(text(el)));
    els = els.filter((el) => !els.some((other) => other !== el && el.contains(other)));
  }
  for (const el of els) if (visible(el) && !found.includes(el)) found.push(el);
}
return found;
`;

function scriptParts(s: Selector) {
  return parts(s).map((p) => ({ css: p.css, text: p.text ? p.text.source : null, flags: p.text ? p.text.flags : '' }));
}

/** The page showing in the browser. */
export class BrowserPage {
  constructor(readonly driver: WebDriver) {}

  async url(): Promise<string> {
    return this.driver.getCurrentUrl();
  }

  /** Open a URL and wait for the page to finish loading. */
  async goto(url: string): Promise<void> {
    await this.driver.get(url);
    await this.waitForLoad();
  }

  async content(): Promise<string> {
    return this.driver.getPageSource();
  }

  async wait(ms: number): Promise<void> {
    await new Promise((r) => setTimeout(r, ms));
  }

  /** Wait for the page's document to finish loading, then a moment for its scripts to settle. */
  async waitForLoad(timeoutMs = 10_000): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const state = await this.driver.executeScript<string>('return document.readyState').catch(() => '');
      if (state === 'complete') break;
      await this.wait(200);
    }
    await this.wait(500);
  }

  /** Wait until the page's URL passes `test`; throws after `timeoutMs`. */
  async waitForURL(test: (url: string) => boolean, timeoutMs: number): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (test(await this.url().catch(() => ''))) return;
      await this.wait(500);
    }
    throw new Error(`Timed out after ${Math.round(timeoutMs / 1000)}s waiting for the page to move on.`);
  }

  async evaluate<T>(script: string, ...args: unknown[]): Promise<T> {
    return this.driver.executeScript<T>(script, ...args);
  }

  /** The visible elements matching `selector`, in document order per part. */
  async find(selector: Selector): Promise<WebElement[]> {
    return (await this.driver.executeScript<WebElement[]>(FIND_SCRIPT, scriptParts(selector)).catch(() => [])) ?? [];
  }

  async isVisible(selector: Selector): Promise<boolean> {
    return (await this.find(selector)).length > 0;
  }

  /** Click the first visible match. Throws when there is none. */
  async click(selector: Selector): Promise<void> {
    const [el] = await this.find(selector);
    if (!el) throw new Error('Nothing to click on the page.');
    try {
      await el.click();
    } catch {
      // Covered by another element (an overlay that is fading out): click it from the page.
      await this.driver.executeScript('arguments[0].click()', el);
    }
  }

  /** Replace the text in the first visible match by typing `value`. */
  async fill(selector: Selector, value: string): Promise<void> {
    const [el] = await this.find(selector);
    if (!el) throw new Error('No field to type into on the page.');
    await el.clear();
    await el.sendKeys(value);
  }

  /** The current value of the first visible match, or ''. */
  async value(selector: Selector): Promise<string> {
    const [el] = await this.find(selector);
    return el ? ((await el.getAttribute('value')) ?? '') : '';
  }

  /** The text of each visible match. */
  async texts(selector: Selector): Promise<string[]> {
    const out: string[] = [];
    for (const el of await this.find(selector)) out.push(await el.getText().catch(() => ''));
    return out;
  }

  /**
   * Put files into a file input (the first one matching `css`, visible or not: sites
   * usually hide theirs behind a button).
   */
  async setFiles(css: string, paths: string[]): Promise<void> {
    const inputs = await this.driver.findElements(By.css(css));
    if (!inputs.length) throw new Error('No file upload field on the page.');
    await inputs[0].sendKeys(paths.join('\n'));
  }

  /** Press keys together (e.g. Control+Enter) with the focus in the first visible match. */
  async press(selector: Selector, keys: Array<'Control' | 'Meta' | 'Enter' | 'Escape'>): Promise<void> {
    const [el] = await this.find(selector);
    if (!el) throw new Error('Nothing on the page to press keys in.');
    const map = { Control: Key.CONTROL, Meta: Key.META, Enter: Key.ENTER, Escape: Key.ESCAPE };
    await el.sendKeys(Key.chord(...keys.map((k) => map[k])));
  }

  /** The browser has one page; closing it is left to Browser.close(). */
  async close(): Promise<void> {}
}

/** A network event from Chrome's performance log, e.g. Network.requestWillBeSent. */
export interface NetworkEvent {
  method: string;
  params: Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any
}

export interface Fetched {
  status: number;
  url: string;
  headers: Record<string, string>;
  body: Buffer;
}

function cookieMatches(c: Cookie, url: URL, now: number): boolean {
  if (c.expires > 0 && c.expires * 1000 < now) return false;
  if (c.secure && url.protocol !== 'https:') return false;
  const host = url.hostname;
  const domain = c.domain.startsWith('.') ? c.domain.slice(1) : c.domain;
  const domainOk = c.domain.startsWith('.') ? host === domain || host.endsWith(`.${domain}`) : host === domain;
  if (!domainOk) return false;
  const path = c.path || '/';
  return url.pathname === path || url.pathname.startsWith(path.endsWith('/') ? path : `${path}/`);
}

/** The Cookie header for `url` from `cookies` (most specific path first, as browsers send them). */
export function cookieHeader(cookies: Cookie[], url: string, now: number = Date.now()): string {
  const u = new URL(url);
  return cookies
    .filter((c) => cookieMatches(c, u, now))
    .sort((a, b) => (b.path || '/').length - (a.path || '/').length)
    .map((c) => `${c.name}=${c.value}`)
    .join('; ');
}

/** A Set-Cookie header as a cookie, for the response's URL. */
export function parseSetCookie(header: string, url: string, now: number = Date.now()): Cookie | null {
  const [pair, ...attrs] = header.split(';').map((s) => s.trim());
  const eq = pair.indexOf('=');
  if (eq <= 0) return null;
  const u = new URL(url);
  const cookie: Cookie = {
    name: pair.slice(0, eq),
    value: pair.slice(eq + 1),
    domain: u.hostname,
    path: '/',
    expires: -1,
    httpOnly: false,
    secure: false,
    sameSite: 'Lax',
  };
  for (const attr of attrs) {
    const [k, ...rest] = attr.split('=');
    const v = rest.join('=');
    switch (k.toLowerCase()) {
      case 'domain':
        cookie.domain = `.${v.replace(/^\./, '')}`;
        break;
      case 'path':
        cookie.path = v || '/';
        break;
      case 'max-age':
        cookie.expires = Math.floor(now / 1000) + Number(v);
        break;
      case 'expires':
        if (cookie.expires === -1 && !Number.isNaN(Date.parse(v))) cookie.expires = Math.floor(Date.parse(v) / 1000);
        break;
      case 'httponly':
        cookie.httpOnly = true;
        break;
      case 'secure':
        cookie.secure = true;
        break;
      case 'samesite':
        cookie.sameSite = /^strict$/i.test(v) ? 'Strict' : /^none$/i.test(v) ? 'None' : 'Lax';
        break;
    }
  }
  return cookie;
}

/** Chrome on the saved profile. Close it when done: only one can use a profile at a time. */
export class Browser {
  readonly page: BrowserPage;
  private userAgent: string | null = null;

  private constructor(readonly driver: WebDriver) {
    this.page = new BrowserPage(driver);
  }

  static async launch(profile: string, options: { headless: boolean; width?: number; height?: number }): Promise<Browser> {
    const chromeOptions = new chrome.Options();
    chromeOptions.addArguments(
      `--user-data-dir=${profile}`,
      `--window-size=${options.width ?? 1280},${options.height ?? 800}`,
      '--no-first-run',
      '--no-default-browser-check',
      // Without these, sites can tell the browser is automated (Google refuses some sign-ins).
      '--disable-blink-features=AutomationControlled'
    );
    chromeOptions.excludeSwitches('enable-automation');
    chromeOptions.addArguments(...browserArgs());
    if (options.headless) chromeOptions.addArguments('--headless=new');
    // Chrome's sandbox can't start as root (containers, some Pi setups).
    if (process.platform === 'linux' && process.getuid?.() === 0) chromeOptions.addArguments('--no-sandbox');
    const binary = browserPath();
    if (binary) chromeOptions.setChromeBinaryPath(binary);
    const prefs = new logging.Preferences();
    prefs.setLevel(logging.Type.PERFORMANCE, logging.Level.ALL);
    chromeOptions.setLoggingPrefs(prefs);

    const driverPath = chromedriverPath();
    // Without one given, let Selenium Manager pick the chromedriver that matches this Chrome,
    // not an older one that happens to be on the PATH.
    if (!driverPath) process.env.SE_SKIP_DRIVER_IN_PATH ??= 'true';
    const builder = new Builder().forBrowser('chrome').setChromeOptions(chromeOptions);
    if (driverPath) builder.setChromeService(new chrome.ServiceBuilder(driverPath));

    try {
      const browser = new Browser(await builder.build());
      await browser.driver.manage().setTimeouts({ pageLoad: 60_000, script: 30_000 });
      return browser;
    } catch (error) {
      throw new Error(launchFailure(error, binary, driverPath));
    }
  }

  /** The single page (Selenium drives one tab here). */
  async newPage(): Promise<BrowserPage> {
    return this.page;
  }

  private async cdp<T>(command: string, params: object = {}): Promise<T> {
    // sendAndGetDevToolsCommand is on Chrome's driver class.
    return (this.driver as unknown as { sendAndGetDevToolsCommand(c: string, p: object): Promise<T> }).sendAndGetDevToolsCommand(command, params);
  }

  /**
   * A background (headless) Chrome says "HeadlessChrome" in its user agent, and some sites
   * (Gmail among them) then serve a different page or none. Say "Chrome" instead.
   */
  async useNormalUserAgent(): Promise<void> {
    const agent = await this.driver.executeScript<string>('return navigator.userAgent').catch(() => '');
    if (!agent.includes('HeadlessChrome')) return;
    this.userAgent = agent.replace('HeadlessChrome', 'Chrome');
    await this.cdp('Network.setUserAgentOverride', { userAgent: this.userAgent }).catch(() => undefined);
  }

  /** Every cookie in the profile, on every domain. */
  async cookies(): Promise<Cookie[]> {
    const { cookies } = await this.cdp<{ cookies: Array<Cookie & { session?: boolean }> }>('Network.getAllCookies');
    return cookies.map((c) => ({
      name: c.name,
      value: c.value,
      domain: c.domain,
      path: c.path,
      expires: c.session ? -1 : c.expires,
      httpOnly: c.httpOnly,
      secure: c.secure,
      sameSite: c.sameSite ?? 'Lax',
    }));
  }

  async addCookies(cookies: Cookie[]): Promise<void> {
    if (!cookies.length) return;
    await this.cdp('Network.setCookies', {
      cookies: cookies.map((c) => ({
        name: c.name,
        value: c.value,
        domain: c.domain,
        path: c.path || '/',
        httpOnly: c.httpOnly,
        secure: c.secure || c.sameSite === 'None',
        sameSite: c.sameSite,
        ...(c.expires > 0 ? { expires: c.expires } : {}),
      })),
    });
  }

  async clearCookies(): Promise<void> {
    await this.cdp('Network.clearBrowserCookies');
  }

  /** Network events since the last call (Chrome's performance log, which this empties). */
  async networkEvents(): Promise<NetworkEvent[]> {
    const entries = await this.driver.manage().logs().get(logging.Type.PERFORMANCE).catch(() => []);
    const out: NetworkEvent[] = [];
    for (const entry of entries) {
      try {
        const { message } = JSON.parse(entry.message);
        if (typeof message?.method === 'string' && message.method.startsWith('Network.')) out.push(message);
      } catch {
        // not JSON: skip
      }
    }
    return out;
  }

  /** The body of a response the page received (from a Network.responseReceived event). */
  async responseBody(requestId: string): Promise<string> {
    const { body, base64Encoded } = await this.cdp<{ body: string; base64Encoded: boolean }>('Network.getResponseBody', { requestId });
    return base64Encoded ? Buffer.from(body, 'base64').toString('utf-8') : body;
  }

  /** The POST body of a request the page sent, or ''. */
  async requestPostData(requestId: string): Promise<string> {
    return (await this.cdp<{ postData: string }>('Network.getRequestPostData', { requestId }).catch(() => ({ postData: '' }))).postData;
  }

  /**
   * GET `url` with the profile's cookies, following redirects (cookies set on the way are
   * used for the next step and saved into the profile). Never throws for an HTTP status.
   */
  async get(url: string, options: { maxRedirects?: number } = {}): Promise<Fetched> {
    this.userAgent ??= await this.driver.executeScript<string>('return navigator.userAgent').catch(() => null);
    const jar = await this.cookies();
    const learned: Cookie[] = [];
    let current = url;
    for (let hop = 0; ; hop++) {
      const headers: Record<string, string> = { accept: '*/*' };
      const cookie = cookieHeader(jar, current);
      if (cookie) headers.cookie = cookie;
      if (this.userAgent) headers['user-agent'] = this.userAgent;
      const response = await fetch(current, { headers, redirect: 'manual' });
      for (const header of response.headers.getSetCookie()) {
        const c = parseSetCookie(header, current);
        if (!c) continue;
        const same = (x: Cookie) => x.name === c.name && x.domain === c.domain && x.path === c.path;
        jar.splice(0, jar.length, ...jar.filter((x) => !same(x)), c);
        learned.splice(0, learned.length, ...learned.filter((x) => !same(x)), c);
      }
      const location = response.headers.get('location');
      if (response.status >= 300 && response.status < 400 && location && hop < (options.maxRedirects ?? 10)) {
        await response.body?.cancel().catch(() => undefined);
        current = new URL(location, current).toString();
        continue;
      }
      await this.addCookies(learned).catch(() => undefined);
      const out: Record<string, string> = {};
      response.headers.forEach((v, k) => (out[k] = v));
      return { status: response.status, url: current, headers: out, body: Buffer.from(await response.arrayBuffer()) };
    }
  }

  async close(): Promise<void> {
    await this.driver.quit().catch(() => undefined);
  }
}

/** A short explanation for a browser that would not start. */
function launchFailure(error: unknown, binary: string | undefined, driverPath: string | undefined): string {
  const message = error instanceof Error ? error.message : String(error);
  if (/user data directory is already in use|SingletonLock/i.test(message)) {
    return 'The saved browser profile is open in another Chrome (another copy of the server, or d2l-mcp-auth). Close it and try again.';
  }
  if (/only supports Chrome version|version of ChromeDriver/i.test(message)) {
    return `chromedriver does not match the browser's version: ${message.split('\n')[0]}. ` +
      (driverPath ? 'Update D2L_CHROMEDRIVER_PATH to one for this browser version.' : 'Update Chrome, or set D2L_CHROMEDRIVER_PATH.');
  }
  if (binary && /cannot find|no such file|ENOENT|not found/i.test(message)) {
    return `No browser at ${binary}. Set D2L_BROWSER_PATH to a Chrome or Chromium that exists.`;
  }
  return `Could not start the browser: ${message.split('\n')[0]}`;
}
