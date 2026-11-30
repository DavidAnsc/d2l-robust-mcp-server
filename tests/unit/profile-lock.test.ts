import { describe, expect, it, beforeEach, afterEach } from 'vitest';
import { existsSync, mkdtempSync, rmSync, symlinkSync, lstatSync } from 'fs';
import { hostname, tmpdir } from 'os';
import { join } from 'path';
import { clearStaleLock, isProfileInUseError, profileInUseMessage, readLockOwner } from '../../src/profile-lock.js';

const PLAYWRIGHT_ERROR =
  'browserType.launchPersistentContext: Failed to create a ProcessSingleton for your profile directory. ' +
  'This usually means that the profile is already in use by another instance of Chromium.';

describe('profile lock', () => {
  let profile: string;
  beforeEach(() => {
    profile = mkdtempSync(join(tmpdir(), 'd2l-lock-'));
  });
  afterEach(() => rmSync(profile, { recursive: true, force: true }));

  const lock = (target: string) => symlinkSync(target, join(profile, 'SingletonLock'));
  const lockExists = () => {
    try {
      lstatSync(join(profile, 'SingletonLock'));
      return true;
    } catch {
      return false;
    }
  };

  it('recognises the Playwright error', () => {
    expect(isProfileInUseError(PLAYWRIGHT_ERROR)).toBe(true);
    expect(isProfileInUseError("Executable doesn't exist")).toBe(false);
  });

  it('reads the owner, including hostnames with dashes', () => {
    lock('my-laptop-local-4242');
    expect(readLockOwner(profile)).toEqual({ host: 'my-laptop-local', pid: 4242 });
  });

  it('has no owner without a lock', () => {
    expect(readLockOwner(profile)).toBeUndefined();
    expect(clearStaleLock(profile)).toBe(false);
  });

  it('keeps a lock held by a running process', () => {
    lock(`${hostname()}-${process.pid}`);
    expect(clearStaleLock(profile)).toBe(false);
    expect(lockExists()).toBe(true);
    expect(profileInUseMessage(profile)).toContain(`kill ${process.pid}`);
  });

  it('removes a lock whose process is gone', () => {
    lock(`${hostname()}-999999999`);
    expect(clearStaleLock(profile)).toBe(true);
    expect(lockExists()).toBe(false);
    expect(existsSync(join(profile, 'SingletonSocket'))).toBe(false);
  });

  it('leaves a lock from another machine alone', () => {
    lock('some-other-host-999999999');
    expect(clearStaleLock(profile)).toBe(false);
    expect(profileInUseMessage(profile)).toContain('another machine');
  });
});
