import { describe, it, expect } from 'vitest';
import { cookieHeader, parseSetCookie, type Cookie } from '../../src/browser.js';

const cookie = (over: Partial<Cookie>): Cookie => ({
  name: 'a',
  value: '1',
  domain: 'school.example',
  path: '/',
  expires: -1,
  httpOnly: false,
  secure: true,
  sameSite: 'Lax',
  ...over,
});

describe('cookieHeader', () => {
  const now = Date.parse('2026-12-01T00:00:00Z');

  it('sends host cookies only to that host, and domain cookies to its subdomains', () => {
    const jar = [cookie({ name: 'host' }), cookie({ name: 'dom', domain: '.google.com' })];
    expect(cookieHeader(jar, 'https://school.example/d2l/home', now)).toBe('host=1');
    expect(cookieHeader(jar, 'https://sub.school.example/', now)).toBe('');
    expect(cookieHeader(jar, 'https://drive.google.com/x', now)).toBe('dom=1');
    expect(cookieHeader(jar, 'https://google.com/', now)).toBe('dom=1');
    expect(cookieHeader(jar, 'https://notgoogle.com/', now)).toBe('');
  });

  it('respects path, secure and expiry, most specific path first', () => {
    const jar = [
      cookie({ name: 'root' }),
      cookie({ name: 'deep', path: '/d2l' }),
      cookie({ name: 'other', path: '/d2lx' }),
      cookie({ name: 'old', expires: now / 1000 - 10 }),
    ];
    expect(cookieHeader(jar, 'https://school.example/d2l/home', now)).toBe('deep=1; root=1');
    expect(cookieHeader(jar, 'http://school.example/', now)).toBe('');
  });
});

describe('parseSetCookie', () => {
  const now = Date.parse('2026-12-01T00:00:00Z');

  it('reads the attributes a browser would', () => {
    expect(parseSetCookie('SID=abc=def; Domain=google.com; Path=/; Max-Age=60; Secure; HttpOnly; SameSite=None', 'https://accounts.google.com/x', now)).toEqual({
      name: 'SID',
      value: 'abc=def',
      domain: '.google.com',
      path: '/',
      expires: now / 1000 + 60,
      httpOnly: true,
      secure: true,
      sameSite: 'None',
    });
  });

  it('defaults to a session cookie for the response host', () => {
    expect(parseSetCookie('x=1', 'https://drive.google.com/a', now)).toMatchObject({ domain: 'drive.google.com', path: '/', expires: -1 });
    expect(parseSetCookie('novalue', 'https://drive.google.com/a', now)).toBeNull();
  });
});
