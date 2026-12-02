/**
 * Reading interactive content (SCORM packages: Articulate Rise/Storyline, H5P and the like).
 *
 * These have no file to download: Brightspace's content service plays them in nested
 * iframes, often on another host (*.content-service.brightspace.com). So the logged-in
 * browser opens the topic the way a student would, and the text of every frame is read.
 * Multi-screen packages can be stepped through by clicking their own Next/Continue button.
 */
import { z } from 'zod';
import type { WebDriver, WebElement } from 'selenium-webdriver';
import { withAuthenticatedContext } from '../auth.js';
import type { BrowserPage } from '../browser.js';
import { sel } from '../browser.js';
import { d2lBaseUrl, d2lHost } from '../config.js';
import { courseIdParam, resolveCourseId } from './common.js';
import type { ToolContent } from './read.js';

const MAX_DEPTH = 6;
const MAX_SCREENSHOTS = 10;
const DEFAULT_MAX_CHARS = 40_000;

/** The package's own Next/Continue control. Only searched inside frames, never the D2L page around it. */
const NEXT = [
  sel('button, [role="button"], a', /^\s*(next|continue|next slide|start|start course)\s*[›»→>]?\s*$/i),
  sel('[aria-label^="next" i], [aria-label^="continue" i]'),
];

/** Runs in a frame: every iframe/frame element, shadow roots included. */
const DEEP_FRAMES = `
const out = [];
const walk = (root) => {
  for (const el of root.querySelectorAll('*')) {
    if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') out.push(el);
    if (el.shadowRoot) walk(el.shadowRoot);
  }
};
walk(document);
return out;
`;

/** Runs in a frame: its visible text, shadow roots included, a line per block. */
const DEEP_TEXT = `
const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'IFRAME', 'FRAME', 'SVG']);
const parts = [];
const visible = (el) => {
  if (!el.getClientRects().length) return false;
  const st = getComputedStyle(el);
  return st.visibility !== 'hidden' && st.display !== 'none';
};
const walk = (node) => {
  for (const child of node.childNodes) {
    if (child.nodeType === 3) {
      const t = child.textContent.replace(/\\s+/g, ' ');
      if (t.trim()) parts.push(t);
    } else if (child.nodeType === 1) {
      if (SKIP.has(child.tagName.toUpperCase()) || !visible(child)) continue;
      const block = !getComputedStyle(child).display.startsWith('inline');
      if (block) parts.push('\\n');
      if (child.shadowRoot) walk(child.shadowRoot);
      walk(child);
      if (block) parts.push('\\n');
    }
  }
};
if (document.body) walk(document.body);
return parts.join('').split('\\n').map((l) => l.trim()).filter(Boolean).join('\\n');
`;

/**
 * Runs in a frame: where a "Go to Activity" / "Open in new window" control would open the
 * content (an onclick window.open(...) or a target=_blank link to a launch page), or ''.
 */
const LAUNCH_URL = `
let found = '';
const walk = (root) => {
  for (const el of root.querySelectorAll('[onclick*="window.open"], a[target="_blank"][href*="/launch"]')) {
    const m = (el.getAttribute('onclick') || '').match(/window\\.open\\(\\s*['"]([^'"]+)['"]/);
    const url = m ? m[1] : el.getAttribute('href');
    if (url && /launch|scorm|contentservice/i.test(url)) { found = new URL(url, location.href).href; return; }
  }
  for (const el of root.querySelectorAll('*')) if (!found && el.shadowRoot) walk(el.shadowRoot);
};
walk(document);
return found;
`;

/** Only the school's host and Brightspace's own content hosts, as with downloads. */
export function resolveInteractiveUrl(url: string, host: string = d2lHost()): URL {
  const full = new URL(url.startsWith('http') ? url : `https://${host}${url.startsWith('/') ? '' : '/'}${url}`);
  const h = full.hostname.toLowerCase();
  const ok = (d: string) => h === d || h.endsWith(`.${d}`);
  if (full.protocol !== 'https:' || !(ok(host.toLowerCase()) || ok('brightspace.com'))) {
    throw new Error(`Refusing to open ${full.origin}: only https://${host} and *.brightspace.com URLs are allowed.`);
  }
  return full;
}

/** Visit the top document and every frame inside it (depth-first), calling `fn` in each; `depth` 0 is the top. */
async function eachFrame(driver: WebDriver, fn: (depth: number) => Promise<boolean | void>, depth = 0): Promise<boolean> {
  if ((await fn(depth)) === true) return true;
  if (depth >= MAX_DEPTH) return false;
  // Brightspace's own pages are web components, so look inside shadow roots too.
  const frames = (await driver.executeScript<WebElement[]>(DEEP_FRAMES).catch(() => [])) ?? [];
  for (const frame of frames) {
    try {
      await driver.switchTo().frame(frame);
    } catch {
      continue;
    }
    try {
      if (await eachFrame(driver, fn, depth + 1)) return true;
    } finally {
      await driver.switchTo().parentFrame().catch(() => undefined);
    }
  }
  return false;
}

/** The visible text of every frame, joined (the D2L page around the package included). */
async function screenText(page: BrowserPage): Promise<string> {
  const texts: string[] = [];
  await page.driver.switchTo().defaultContent();
  await eachFrame(page.driver, async () => {
    const t = await page.evaluate<string>(DEEP_TEXT).catch(() => '');
    const clean = (t || '').replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
    if (clean && !texts.includes(clean)) texts.push(clean);
  });
  await page.driver.switchTo().defaultContent();
  return texts.join('\n\n');
}

/** Wait until the text stops changing (players load in stages), up to `timeoutMs`. */
async function settledText(page: BrowserPage, timeoutMs: number): Promise<string> {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  let stable = 0;
  while (Date.now() < deadline) {
    await page.wait(1500);
    const now = await screenText(page);
    stable = now === last && now ? stable + 1 : 0;
    if (stable >= 1) return now;
    last = now;
  }
  return last;
}

/** Click the package's Next/Continue control, in whichever frame it is. False when there is none. */
async function clickNext(page: BrowserPage): Promise<boolean> {
  await page.driver.switchTo().defaultContent();
  const clicked = await eachFrame(page.driver, async (depth) => {
    if (depth === 0) return false;
    if (!(await page.isVisible(NEXT))) return false;
    await page.click(NEXT);
    return true;
  });
  await page.driver.switchTo().defaultContent();
  return clicked;
}

/** Runs in a frame (async): the text of each URL, relative to the frame's page; null for any that fails. */
const FETCH_TEXTS = `
const done = arguments[arguments.length - 1];
const urls = arguments[0];
Promise.all(urls.map((u) => fetch(new URL(u, location.href)).then((r) => (r.ok ? r.text() : null)).catch(() => null))).then(done);
`;

const JS_ESCAPES: Record<string, string> = { n: '\n', t: '\t', r: '\r', b: '\b', f: '\f', v: '\v', '0': '\0' };

/**
 * The JSON inside a Storyline data file: `window.globalProvideData('slide', '<JSON as a JS string>')`.
 * Parsed as text; the file is never run.
 */
export function parseProvideData(js: string): unknown {
  const m = js.match(/globalProvideData\(\s*'\w+'\s*,\s*'([\s\S]*)'\s*\)\s*;?\s*$/);
  if (!m) return null;
  const json = m[1].replace(/\\(u[0-9a-fA-F]{4}|x[0-9a-fA-F]{2}|[\s\S])/g, (_, e: string) =>
    e[0] === 'u' || e[0] === 'x' ? String.fromCharCode(parseInt(e.slice(1), 16)) : (JS_ESCAPES[e] ?? e)
  );
  return JSON.parse(json);
}

interface StorylineData {
  scenes?: Array<{ slides?: Array<{ title?: string; html5url?: string }> }>;
}

/** Every slide in a Storyline course, in order, with the file holding its content. */
export function storylineSlides(data: StorylineData): Array<{ title: string; url: string }> {
  return (data.scenes ?? []).flatMap((sc) =>
    (sc.slides ?? []).filter((sl) => sl.html5url).map((sl) => ({ title: (sl.title ?? '').replace(/\s+/g, ' ').trim(), url: sl.html5url! }))
  );
}

/** The text on a slide (its layers included): one line per paragraph of every text box, in order, without repeats. */
export function storylineSlideText(slide: unknown): string[] {
  const lines: string[] = [];
  const walk = (o: unknown): void => {
    if (Array.isArray(o)) return o.forEach(walk);
    if (!o || typeof o !== 'object') return;
    const blocks = (o as { blocks?: unknown }).blocks;
    if (Array.isArray(blocks)) {
      for (const b of blocks as Array<{ spans?: Array<{ text?: string }> }>) {
        const line = (b.spans ?? []).map((sp) => sp.text ?? '').join('').replace(/\s+/g, ' ').trim();
        if (line && !lines.includes(line)) lines.push(line);
      }
      return;
    }
    Object.values(o).forEach(walk);
  };
  walk(slide);
  return lines;
}

/**
 * A Storyline course's full text, read from its data files rather than by playing it (so
 * nothing is clicked and the user's place in it is untouched). Null when the current frame
 * isn't a Storyline player.
 */
async function storylineText(page: BrowserPage): Promise<string | null> {
  const [dataJs] = await page.driver.executeAsyncScript<Array<string | null>>(FETCH_TEXTS, ['html5/data/js/data.js']).catch(() => [null]);
  if (!dataJs || !dataJs.includes('globalProvideData')) return null;
  const slides = storylineSlides(parseProvideData(dataJs) as StorylineData);
  if (!slides.length) return null;
  const files: Array<string | null> = [];
  for (let i = 0; i < slides.length; i += 20) {
    const batch = slides.slice(i, i + 20).map((s) => s.url);
    files.push(...((await page.driver.executeAsyncScript<Array<string | null>>(FETCH_TEXTS, batch).catch(() => null)) ?? batch.map(() => null)));
  }
  return slides
    .map((s, i) => {
      let lines: string[] = [];
      try {
        lines = files[i] ? storylineSlideText(parseProvideData(files[i]!)) : [];
      } catch {
        // unreadable slide: title only
      }
      return [`## ${s.title || `Slide ${i + 1}`}`, ...lines.filter((l) => l !== s.title)].join('\n');
    })
    .join('\n\n');
}

/** The first Storyline player in any frame, read as a whole. */
async function findStoryline(page: BrowserPage): Promise<string | null> {
  let found: string | null = null;
  await page.driver.switchTo().defaultContent();
  await eachFrame(page.driver, async (depth) => {
    if (depth === 0) return false;
    const isStoryline = await page.evaluate<boolean>('return !!(window.DS || document.querySelector(\'script[src*="html5/data/js"]\'))').catch(() => false);
    if (!isStoryline) return false;
    found = await storylineText(page);
    return found !== null;
  });
  await page.driver.switchTo().defaultContent();
  return found;
}

export interface InteractiveArgs {
  orgUnitId?: number;
  topicId?: number;
  url?: string;
  steps?: number;
  screenshots?: boolean;
  maxChars?: number;
}

export async function readInteractive(args: InteractiveArgs): Promise<ToolContent[]> {
  let target: string;
  if (args.url) target = resolveInteractiveUrl(args.url).toString();
  else if (args.topicId) target = `${d2lBaseUrl()}/d2l/le/content/${resolveCourseId(args.orgUnitId)}/viewContent/${args.topicId}/View`;
  else throw new Error('Give a topicId (with orgUnitId) or a url.');
  const steps = args.steps ?? 0;
  const maxChars = args.maxChars ?? DEFAULT_MAX_CHARS;

  return withAuthenticatedContext(async (context) => {
    const page = context.page;
    await page.goto(target);
    // Content set to open in a new window shows only a launch button: open that in this tab.
    await page.wait(3000);
    const launch = await page.evaluate<string>(LAUNCH_URL).catch(() => '');
    if (launch) await page.goto(resolveInteractiveUrl(launch).toString());
    const screens: string[] = [];
    const images: ToolContent[] = [];
    const capture = async () => {
      const text = await settledText(page, 30_000);
      if (text && text !== screens[screens.length - 1]) screens.push(text);
      if (args.screenshots && images.length < MAX_SCREENSHOTS) {
        const data = await page.driver.takeScreenshot().catch(() => '');
        if (data) images.push({ type: 'image', data, mimeType: 'image/png' });
      }
    };

    await capture();
    const storyline = await findStoryline(page);
    if (storyline) {
      let text = `Articulate Storyline course, read from its slide data (every slide, without playing it):\n\n${storyline}`;
      if (text.length > maxChars) text = `${text.slice(0, maxChars)}\n\n[Cut at ${maxChars} characters; raise maxChars to see more.]`;
      return [{ type: 'text', text }, ...images];
    }
    let stoppedEarly = false;
    for (let i = 0; i < steps; i++) {
      if (!(await clickNext(page))) {
        stoppedEarly = true;
        break;
      }
      await capture();
    }

    let text = screens.map((s, i) => (screens.length > 1 ? `--- Screen ${i + 1} ---\n${s}` : s)).join('\n\n');
    if (!text) text = 'No text found. The content may be drawn as pictures; try screenshots=true.';
    if (stoppedEarly) text += '\n\n(No Next/Continue button found; that may be the end of the content.)';
    if (text.length > maxChars) text = `${text.slice(0, maxChars)}\n\n[Cut at ${maxChars} characters; raise maxChars to see more.]`;
    return [{ type: 'text', text }, ...images];
  });
}

export const interactiveTools = {
  read_interactive: {
    description: `Read an interactive content item (SCORM package such as Articulate Rise or Storyline, H5P, or other content played in the browser) that read_file can't open as a file. Opens it in the logged-in browser as you would and returns the text on screen across all its frames. Articulate Storyline courses are read whole from their slide data (every slide and layer, without clicking through). For other multi-screen content, steps=N clicks its own Next/Continue button N times and returns each screen. screenshots=true adds pictures, for content drawn as images. Give a content topic (orgUnitId + topicId, kind "scorm") or a Brightspace URL (the topic's page, or a content-service player URL; player links expire within minutes, so prefer the topic). Opening it may count as viewing the content in Brightspace.`,
    schema: {
      orgUnitId: courseIdParam,
      topicId: z.number().int().positive().optional().describe('The content topic id (from get_course_content or list_unit_items).'),
      url: z.string().optional().describe('Instead of a topic: a URL on the school host or *.brightspace.com.'),
      steps: z.number().int().min(0).max(50).optional().describe('How many times to click Next/Continue, reading each screen. Default 0 (first screen only).'),
      screenshots: z.boolean().optional().describe('Also return a picture of each screen (at most 10).'),
      maxChars: z.number().int().positive().optional().describe('Most characters of text to return. Default 40000.'),
    },
    handler: (args: InteractiveArgs) => readInteractive(args),
  },
};
