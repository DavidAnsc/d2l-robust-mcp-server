/** The Google sign-in loop, against fake Google pages (no browser). */
import { describe, it, expect, afterEach } from 'vitest';
import { isGoogleSpeedbump, resetRejectedGoogle, tryGoogleLogin } from '../../src/login-page.js';
import { FakePage, type FakeState } from './fake-page.js';

const creds = { username: 'me@school.ca', password: 'pw' };

const PAGES: Record<string, FakeState> = {
  // Shown before Google hands over to the school's sign-in: titled like two-step
  // verification, but only needs Continue (whose text sits in a <span> in the button).
  confirm: {
    url: 'https://accounts.google.com/speedbump/samlconfirmaccount?continue=x',
    title: 'Verify it’s you',
    shows: ['Verify it.s you'],
    buttons: ['Continue'],
    click: [['Continue', () => 'drive']],
  },
  // A real two-step page: a code to type.
  totp: { url: 'https://accounts.google.com/v3/signin/challenge/totp', title: '2-Step Verification', shows: ['2-Step Verification'], buttons: ['Next'] },
  drive: { url: 'https://drive.google.com/drive/my-drive' },
};

afterEach(() => resetRejectedGoogle());

describe('isGoogleSpeedbump', () => {
  it('knows the confirm-only pages', () => {
    expect(isGoogleSpeedbump('https://accounts.google.com/speedbump/samlconfirmaccount?continue=x')).toBe(true);
    expect(isGoogleSpeedbump('https://accounts.google.com/v3/signin/challenge/totp')).toBe(false);
  });
});

describe('Google sign-in', () => {
  it('clicks Continue on the "confirm your school account" page', async () => {
    const page = new FakePage(PAGES, 'confirm');
    await expect(tryGoogleLogin(page.asPage(), creds, 'me@school.ca', 5_000)).resolves.toBeUndefined();
    expect(page.current).toBe('drive');
  });

  it('still stops at a real two-step verification page', async () => {
    const page = new FakePage(PAGES, 'totp');
    await expect(tryGoogleLogin(page.asPage(), creds, 'me@school.ca', 5_000)).rejects.toThrow(/two-step verification/);
  });
});
