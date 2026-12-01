/**
 * The Microsoft sign-in loop, run in a real browser against fake Microsoft pages
 * (served for login.microsoftonline.com by request interception, nothing goes out).
 */
import { describe, it, expect, beforeAll, afterAll, afterEach } from 'vitest';
import { existsSync } from 'fs';
import { chromium, type Browser, type Page } from 'playwright';
import { resetRejectedCredentials, tryMicrosoftLogin } from '../../src/login-page.js';

const MS = 'https://login.microsoftonline.com';
const HOME = 'https://school.example/d2l/home';
const creds = { username: 'me@school.ca', password: 'pw' };

const page_ = (title: string, body: string) =>
  `<!doctype html><html><body><div id="loginHeader" role="heading">${title}</div>${body}</body></html>`;
const form = (action: string, inner: string) => `<form method="get" action="${action}">${inner}</form>`;

/** Fake pages by path. */
const PAGES: Record<string, string> = {
  '/email': page_('Sign in', form('/password', '<input name="loginfmt" type="email"><input type="submit" id="idSIButton9" value="Next">')),
  '/email-passwordless': page_('Sign in', form('/approve', '<input name="loginfmt" type="email"><input type="submit" id="idSIButton9" value="Next">')),
  '/approve': page_('Approve sign in request', '<p>Open your Authenticator app</p><a id="idA_PWD_SwitchToPassword" href="/password">Use your password instead</a>'),
  '/password': page_('Enter password', form('/passkey', '<input name="passwd" type="password"><input type="submit" id="idSIButton9" value="Sign in">')),
  '/passkey': page_('Sign in faster with your face, fingerprint or PIN', '<a href="/kmsi">Skip for now</a><button>Next</button>'),
  '/kmsi': page_('Stay signed in?', `<div id="KmsiDescription">Do this to reduce prompts</div>${form(HOME, '<input type="submit" id="idSIButton9" value="Yes">')}`),
  // Microsoft's current design: the password page keeps a visible email box.
  '/email-keeps-box': page_('Sign in', form('/password-with-email', '<input name="loginfmt" type="email"><input type="submit" id="idSIButton9" value="Next">')),
  '/password-with-email': page_(
    'Enter password',
    form('/kmsi', '<input name="loginfmt" type="email" value="me@school.ca"><input name="passwd" type="password"><input type="submit" id="idSIButton9" value="Sign in">') +
      // Like Microsoft: an empty password is refused on the page with a message, twice over.
      '<div id="passwordError" hidden></div><div role="alert" hidden></div><script>' +
      'document.forms[0].onsubmit = (e) => { if (!document.forms[0].passwd.value) { e.preventDefault();' +
      'for (const el of [passwordError, document.querySelector("[role=alert]")]) { el.textContent = "Please enter your password."; el.hidden = false; } } };' +
      '</script>'
  ),
  '/odd': page_('Something unexpected', '<p>Nothing to do here</p>'),
};

let browser: Browser;
let page: Page;

beforeAll(async () => {
  const executablePath = existsSync('/opt/pw-browsers/chromium') ? '/opt/pw-browsers/chromium' : undefined;
  browser = await chromium.launch(executablePath ? { executablePath } : {});
});
afterAll(async () => browser?.close());
afterEach(async () => {
  resetRejectedCredentials();
  await page?.close();
});

async function open(path: string): Promise<Page> {
  page = await browser.newPage();
  await page.route(`${MS}/**`, (route) => {
    const html = PAGES[new URL(route.request().url()).pathname];
    return html ? route.fulfill({ contentType: 'text/html', body: html }) : route.fulfill({ status: 404, body: 'no' });
  });
  await page.route('https://school.example/**', (route) => route.fulfill({ contentType: 'text/html', body: '<p>D2L home</p>' }));
  await page.goto(`${MS}${path}`);
  return page;
}

describe('Microsoft sign-in', () => {
  it('gets past a "sign in faster" passkey prompt to D2L', async () => {
    const p = await open('/email');
    await expect(tryMicrosoftLogin(p, creds, 30_000)).resolves.toBe(true);
    expect(p.url()).toMatch(/^https:\/\/school\.example\/d2l\/home/);
  }, 40_000);

  it('switches from a phone approval to the password when offered', async () => {
    const p = await open('/email-passwordless');
    await expect(tryMicrosoftLogin(p, creds, 30_000)).resolves.toBe(true);
    expect(p.url()).toMatch(/^https:\/\/school\.example\/d2l\/home/);
  }, 40_000);

  it('fills in the password when the password page still shows the email box', async () => {
    const p = await open('/email-keeps-box');
    await expect(tryMicrosoftLogin(p, creds, 30_000)).resolves.toBe(true);
    expect(p.url()).toMatch(/^https:\/\/school\.example\/d2l\/home/);
  }, 40_000);

  it('names the page it got stuck on', async () => {
    const p = await open('/odd');
    await expect(tryMicrosoftLogin(p, creds, 3_000)).rejects.toThrow(/stuck on "Something unexpected".*Steps: "Something unexpected"/);
  }, 20_000);
});
