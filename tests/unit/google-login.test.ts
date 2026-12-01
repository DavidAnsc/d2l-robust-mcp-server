/**
 * The Google sign-in loop, run in a real browser against fake Google pages
 * (served for accounts.google.com and drive.google.com by request interception).
 */
import { describe, it, expect, beforeAll, afterAll, afterEach } from 'vitest';
import { existsSync } from 'fs';
import { chromium, type Browser, type Page } from 'playwright';
import { isGoogleSpeedbump, resetRejectedGoogle, tryGoogleLogin } from '../../src/login-page.js';

const GOOGLE = 'https://accounts.google.com';
const DRIVE = 'https://drive.google.com/drive/my-drive';
const creds = { username: 'me@school.ca', password: 'pw' };

const html = (title: string, body: string) => `<!doctype html><html><body><h1>${title}</h1>${body}</body></html>`;

/** Fake pages by path. */
const PAGES: Record<string, string> = {
  // As Google shows it before handing over to the school's sign-in: one Continue button.
  '/speedbump/samlconfirmaccount': html(
    'Verify it’s you',
    `<p>You’re signing in to your school account through your school’s sign-in page.</p>` +
      `<button type="button" onclick="location.href='${DRIVE}'"><span>Continue</span></button>`
  ),
  // A real two-step page: a code to type.
  '/v3/signin/challenge/totp': html('2-Step Verification', '<input name="totpPin"><button><span>Next</span></button>'),
};

let browser: Browser;
let page: Page;

beforeAll(async () => {
  const executablePath = existsSync('/opt/pw-browsers/chromium') ? '/opt/pw-browsers/chromium' : undefined;
  browser = await chromium.launch(executablePath ? { executablePath } : {});
});
afterAll(async () => browser?.close());
afterEach(async () => {
  resetRejectedGoogle();
  await page?.close();
});

async function open(path: string): Promise<Page> {
  page = await browser.newPage();
  await page.route(`${GOOGLE}/**`, (route) => {
    const body = PAGES[new URL(route.request().url()).pathname];
    return body ? route.fulfill({ contentType: 'text/html', body }) : route.fulfill({ status: 404, body: 'no' });
  });
  await page.route('https://drive.google.com/**', (route) => route.fulfill({ contentType: 'text/html', body: '<p>My Drive</p>' }));
  await page.goto(`${GOOGLE}${path}`);
  return page;
}

describe('isGoogleSpeedbump', () => {
  it('knows the confirm-only pages', () => {
    expect(isGoogleSpeedbump('https://accounts.google.com/speedbump/samlconfirmaccount?continue=x')).toBe(true);
    expect(isGoogleSpeedbump('https://accounts.google.com/v3/signin/challenge/totp')).toBe(false);
  });
});

describe('Google sign-in', () => {
  it('clicks Continue on the "confirm your school account" page', async () => {
    const p = await open('/speedbump/samlconfirmaccount?continue=x');
    await expect(tryGoogleLogin(p, creds, 'me@school.ca', 20_000)).resolves.toBeUndefined();
    expect(p.url()).toMatch(/^https:\/\/drive\.google\.com\//);
  }, 30_000);

  it('still stops at a real two-step verification page', async () => {
    const p = await open('/v3/signin/challenge/totp');
    await expect(tryGoogleLogin(p, creds, 'me@school.ca', 10_000)).rejects.toThrow(/two-step verification/);
  }, 20_000);
});
