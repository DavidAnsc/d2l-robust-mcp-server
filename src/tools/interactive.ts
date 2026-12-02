/**
 * Reading interactive content (SCORM packages: Articulate Rise/Storyline, H5P and the like).
 *
 * These have no file to download: Brightspace's content service plays them in nested
 * iframes, often on another host (*.content-service.brightspace.com). So the logged-in
 * browser opens the topic the way a student would, and the text of every frame is read.
 * Multi-screen packages can be stepped through by clicking their own Next/Continue button.
 */
import { z } from 'zod';
import type { WebDriver } from 'selenium-webdriver';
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
  const frames = await driver.findElements({ css: 'iframe, frame' }).catch(() => []);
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
    const t = await page.evaluate<string>('return document.body ? document.body.innerText : ""').catch(() => '');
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
    description: `Read an interactive content item (SCORM package such as Articulate Rise or Storyline, H5P, or other content played in the browser) that read_file can't open as a file. Opens it in the logged-in browser as you would and returns the text on screen across all its frames. For multi-screen content, steps=N clicks its own Next/Continue button N times and returns each screen. screenshots=true adds pictures, for content drawn as images. Give a content topic (orgUnitId + topicId, kind "scorm") or a Brightspace URL (the topic's page, or a content-service player URL; player links expire within minutes, so prefer the topic). Opening it may count as viewing the content in Brightspace.`,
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
