import { describe, it, expect, afterEach, beforeEach } from 'vitest';
import { mkdtempSync, rmSync, writeFileSync } from 'fs';
import { tmpdir } from 'os';
import { join } from 'path';
import {
  browserCandidates,
  browserPath,
  d2lBaseUrl,
  d2lHost,
  defaultCourseId,
  httpConfig,
  isHeadlessOnly,
  resolveCourseId,
  sessionPath,
} from '../../src/config.js';

const saved = { ...process.env };

afterEach(() => {
  process.env = { ...saved };
});

describe('d2lHost', () => {
  it('strips a scheme and trailing slash people paste in', () => {
    process.env.D2L_HOST = 'https://school.brightspace.com/';
    expect(d2lHost()).toBe('school.brightspace.com');
    expect(d2lBaseUrl()).toBe('https://school.brightspace.com');
  });

  it('is read when called, not at import', () => {
    process.env.D2L_HOST = 'a.example';
    expect(d2lHost()).toBe('a.example');
    process.env.D2L_HOST = 'b.example';
    expect(d2lHost()).toBe('b.example');
  });
});

describe('course IDs', () => {
  it('prefers the provided ID', () => {
    process.env.D2L_COURSE_ID = '111';
    expect(resolveCourseId(222)).toBe(222);
  });

  it('falls back to D2L_COURSE_ID', () => {
    process.env.D2L_COURSE_ID = '111';
    expect(resolveCourseId()).toBe(111);
  });

  it('explains what to do when there is none', () => {
    delete process.env.D2L_COURSE_ID;
    expect(() => resolveCourseId()).toThrow(/orgUnitId is required.*get_my_courses/);
  });

  it('rejects a malformed D2L_COURSE_ID instead of guessing', () => {
    process.env.D2L_COURSE_ID = '12abc';
    expect(() => defaultCourseId()).toThrow(/positive whole number/);
  });
});

describe('isHeadlessOnly', () => {
  it('honours D2L_HEADLESS=true', () => {
    process.env.D2L_HEADLESS = 'true';
    expect(isHeadlessOnly()).toBe(true);
  });

  it('honours D2L_HEADLESS=false even without a display', () => {
    process.env.D2L_HEADLESS = 'false';
    delete process.env.DISPLAY;
    delete process.env.WAYLAND_DISPLAY;
    expect(isHeadlessOnly()).toBe(false);
  });

  it.runIf(process.platform === 'linux')('is true on Linux with no display', () => {
    delete process.env.D2L_HEADLESS;
    delete process.env.DISPLAY;
    delete process.env.WAYLAND_DISPLAY;
    expect(isHeadlessOnly()).toBe(true);
  });

  it.runIf(process.platform === 'linux')('is false on Linux with a display', () => {
    delete process.env.D2L_HEADLESS;
    process.env.DISPLAY = ':0';
    expect(isHeadlessOnly()).toBe(false);
  });
});

describe('sessionPath', () => {
  it('uses D2L_SESSION_PATH when set', () => {
    process.env.D2L_SESSION_PATH = '/var/lib/d2l/session';
    expect(sessionPath()).toBe('/var/lib/d2l/session');
  });

  it('defaults to ~/.d2l-session', () => {
    delete process.env.D2L_SESSION_PATH;
    expect(sessionPath()).toMatch(/\.d2l-session$/);
  });
});

describe('httpConfig', () => {
  it('defaults to loopback, port 3000, no download tool', () => {
    expect(httpConfig({})).toEqual({
      host: '127.0.0.1',
      port: 3000,
      token: undefined,
      allowNoAuth: false,
      enableDownload: false,
      allowSessionPush: true,
      oauth: false,
      publicUrl: undefined,
      oauthStatePath: undefined,
    });
  });

  it('reads the OAuth settings', () => {
    const o = httpConfig({ D2L_OAUTH: 'true', D2L_PUBLIC_URL: 'https://pi.example.net/', D2L_OAUTH_STATE: '/tmp/o.json' });
    expect(o).toMatchObject({ oauth: true, publicUrl: 'https://pi.example.net', oauthStatePath: '/tmp/o.json' });
  });

  it('reads overrides', () => {
    const o = httpConfig({
      D2L_HTTP_HOST: '0.0.0.0',
      D2L_HTTP_PORT: '8080',
      D2L_HTTP_TOKEN: 'abc',
      D2L_HTTP_ENABLE_DOWNLOAD: 'true',
    });
    expect(o).toMatchObject({ host: '0.0.0.0', port: 8080, token: 'abc', enableDownload: true });
  });

  it('rejects a bad port', () => {
    expect(() => httpConfig({ D2L_HTTP_PORT: 'abc' })).toThrow(/D2L_HTTP_PORT/);
    expect(() => httpConfig({ D2L_HTTP_PORT: '70000' })).toThrow(/D2L_HTTP_PORT/);
  });
});

describe('browserPath', () => {
  const MAC_CHROME = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  const yes = () => true;
  const no = () => false;
  const notSnap = () => false;
  let saved: NodeJS.ProcessEnv;
  beforeEach(() => {
    saved = { ...process.env };
    delete process.env.D2L_BROWSER_PATH;
    process.env.D2L_BROWSER_DIR = '/nonexistent-d2l-browser-dir';
  });
  afterEach(() => {
    process.env = saved;
  });

  it('uses Google Chrome on macOS when it is installed', () => {
    expect(browserPath('darwin', yes)).toBe(MAC_CHROME);
  });

  it('falls back to Playwright\'s Chromium when nothing is installed', () => {
    expect(browserPath('darwin', no)).toBeUndefined();
    expect(browserPath('linux', no)).toBeUndefined();
    expect(browserPath('win32', no)).toBeUndefined();
  });

  it('finds Chrome, then Chromium, on Linux', () => {
    expect(browserPath('linux', yes, notSnap)).toBe('/usr/bin/google-chrome-stable');
    expect(browserPath('linux', (p) => p === '/usr/bin/chromium', notSnap)).toBe('/usr/bin/chromium');
  });

  it('skips the Ubuntu snap Chromium, which cannot open the hidden profile folder', () => {
    const onlyChromiumBrowser = (p: string) => p === '/usr/bin/chromium-browser';
    expect(browserPath('linux', onlyChromiumBrowser, () => true)).toBeUndefined();
    expect(browserPath('linux', onlyChromiumBrowser, notSnap)).toBe('/usr/bin/chromium-browser');
  });

  it('finds Chrome, else Edge, on Windows', () => {
    process.env.PROGRAMFILES = 'C:\\Program Files';
    process.env['PROGRAMFILES(X86)'] = 'C:\\Program Files (x86)';
    process.env.LOCALAPPDATA = 'C:\\Users\\me\\AppData\\Local';
    expect(browserPath('win32', yes)).toBe('C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe');
    const edge = 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
    expect(browserPath('win32', (p) => p === edge)).toBe(edge);
  });

  it('uses a downloaded Chrome when nothing is installed', () => {
    const dir = mkdtempSync(join(tmpdir(), 'd2l-browser-'));
    try {
      process.env.D2L_BROWSER_DIR = dir;
      writeFileSync(join(dir, 'browser.json'), JSON.stringify({ executablePath: '/dl/chrome' }));
      expect(browserPath('linux', (p) => p === '/dl/chrome')).toBe('/dl/chrome');
      expect(browserPath('linux', no)).toBeUndefined();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it('prefers D2L_BROWSER_PATH, and "playwright" forces the bundled Chromium', () => {
    process.env.D2L_BROWSER_PATH = '/usr/bin/chromium';
    expect(browserPath('darwin', yes)).toBe('/usr/bin/chromium');
    process.env.D2L_BROWSER_PATH = 'playwright';
    expect(browserPath('darwin', yes)).toBeUndefined();
  });

  it('lists the same browsers as the install script', async () => {
    // @ts-expect-error plain JS module without types
    const script = await import('../../scripts/browser.mjs');
    const env = { PROGRAMFILES: 'C:\\PF', 'PROGRAMFILES(X86)': 'C:\\PF86', LOCALAPPDATA: 'C:\\LA' };
    for (const platform of ['linux', 'win32', 'darwin', 'freebsd'] as NodeJS.Platform[]) {
      expect(script.browserCandidates(platform, env)).toEqual(browserCandidates(platform, env));
    }
  });
});
