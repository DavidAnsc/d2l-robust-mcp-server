/** The Microsoft sign-in loop, against fake Microsoft pages (no browser). */
import { describe, it, expect, afterEach } from 'vitest';
import { resetRejectedCredentials, tryMicrosoftLogin } from '../../src/login-page.js';
import { FakePage, type FakeState } from './fake-page.js';

const MS = 'https://login.microsoftonline.com/tenant/saml2';
const creds = { username: 'me@school.ca', password: 'pw' };

const PAGES: Record<string, FakeState> = {
  // The email page also holds a password box (for browser autofill) that counts as visible.
  email: { url: MS, title: 'Sign in', shows: ['loginfmt', 'passwd', '#idSIButton9'], click: [['#idSIButton9', (f) => (f.email ? 'password' : undefined)]] },
  emailPasswordless: { url: MS, title: 'Sign in', shows: ['loginfmt', '#idSIButton9'], click: [['#idSIButton9', () => 'approve']] },
  emailKeepsBox: { url: MS, title: 'Sign in', shows: ['loginfmt', 'passwd', '#idSIButton9'], click: [['#idSIButton9', () => 'passwordWithEmail']] },
  approve: { url: MS, title: 'Approve sign in request', shows: ['Approve sign.in request', '#idA_PWD_SwitchToPassword'], click: [['#idA_PWD_SwitchToPassword', () => 'password']] },
  password: { url: MS, title: 'Enter password', shows: ['passwd', '#idSIButton9'], click: [['#idSIButton9', (f) => (f.password === 'pw' ? 'passkey' : 'wrong')]] },
  // Microsoft's current design: the password page keeps a visible email box. An empty
  // password is refused on the page.
  passwordWithEmail: {
    url: MS,
    title: 'Enter password',
    shows: ['loginfmt', 'passwd', '#idSIButton9'],
    click: [['#idSIButton9', (f) => (f.password ? 'kmsi' : 'emptyPassword')]],
  },
  emptyPassword: { url: MS, title: 'Enter password', shows: ['loginfmt', 'passwd', '#idSIButton9'], errors: ['Please enter your password.', 'Please enter your password.'] },
  wrong: { url: MS, title: 'Enter password', shows: ['passwd', '#idSIButton9'], errors: ['Your account or password is incorrect.'] },
  passkey: { url: MS, title: 'Sign in faster with your face, fingerprint or PIN', shows: ['Skip for now'], click: [['Skip for now', () => 'kmsi']] },
  kmsi: { url: MS, title: 'Stay signed in?', shows: ['#KmsiDescription', '#idSIButton9'], click: [['#idSIButton9', () => 'home']] },
  odd: { url: MS, title: 'Something unexpected' },
  home: { url: 'https://school.example/d2l/home' },
};

afterEach(() => resetRejectedCredentials());

async function run(start: string, timeoutMs = 5_000) {
  const page = new FakePage(PAGES, start);
  const result = tryMicrosoftLogin(page.asPage(), creds, timeoutMs);
  return { page, result };
}

describe('Microsoft sign-in', () => {
  it('gets past a "sign in faster" passkey prompt to D2L', async () => {
    const { page, result } = await run('email');
    await expect(result).resolves.toBe(true);
    expect(page.current).toBe('home');
    expect(page.log).toContain('passkey: Skip for now');
  });

  it('switches from a phone approval to the password when offered', async () => {
    const { page, result } = await run('emailPasswordless');
    await expect(result).resolves.toBe(true);
    expect(page.log).toContain('approve: #idA_PWD_SwitchToPassword');
  });

  it('fills in the password when the password page still shows the email box', async () => {
    const { page, result } = await run('emailKeepsBox');
    await expect(result).resolves.toBe(true);
    expect(page.current).toBe('home');
  });

  it('reports a wrong password as rejected', async () => {
    const { result } = await run('email');
    PAGES.password.click = [['#idSIButton9', () => 'wrong']];
    try {
      await expect(result).rejects.toThrow(/did not accept.*"Your account or password is incorrect\."/);
    } finally {
      PAGES.password.click = [['#idSIButton9', (f) => (f.password === 'pw' ? 'passkey' : 'wrong')]];
    }
  });

  it('names the page it got stuck on', async () => {
    const { result } = await run('odd', 300);
    await expect(result).rejects.toThrow(/stuck on "Something unexpected".*Steps: "Something unexpected"/);
  });
});
