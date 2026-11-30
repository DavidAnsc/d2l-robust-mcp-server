/**
 * Chromium lets only one browser open a profile directory at a time. It marks the profile
 * with a `SingletonLock` symlink whose target is "<hostname>-<pid>" of the browser holding it.
 *
 * The in-process queue in auth.ts keeps this server from opening the profile twice, but other
 * processes can hold it too: a second copy of the MCP server (Claude Desktop and Claude Code
 * each start their own), `d2l-mcp-auth`, `d2l-mcp-sync`, or a Chromium left running after
 * one of those was killed. This module reads the lock so we can wait for it, clear it when its
 * owner is gone, or say who holds it.
 */
import { readlinkSync, rmSync } from 'fs';
import { hostname } from 'os';
import { join } from 'path';

const LOCK_FILES = ['SingletonLock', 'SingletonSocket', 'SingletonCookie'];

export interface LockOwner {
  host: string;
  pid: number;
}

/** True for Playwright's error when another browser has the profile open. */
export function isProfileInUseError(message: string): boolean {
  return /ProcessSingleton|profile (directory )?(is )?already in use|SingletonLock/i.test(message);
}

/** Who holds the profile, from its SingletonLock; undefined if there is no readable lock. */
export function readLockOwner(profile: string): LockOwner | undefined {
  let target: string;
  try {
    target = readlinkSync(join(profile, 'SingletonLock'));
  } catch {
    return undefined;
  }
  const match = /^(.*)-(\d+)$/.exec(target);
  if (!match) return undefined;
  return { host: match[1], pid: Number(match[2]) };
}

function processExists(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM: it exists but belongs to another user.
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/**
 * Remove the lock files if the browser that made them is no longer running on this machine.
 * Returns true if it removed a stale lock.
 */
export function clearStaleLock(profile: string): boolean {
  const owner = readLockOwner(profile);
  if (!owner || owner.host !== hostname() || processExists(owner.pid)) return false;
  for (const name of LOCK_FILES) {
    rmSync(join(profile, name), { force: true });
  }
  return true;
}

/** A message for when the profile stays locked: who holds it and what to do. */
export function profileInUseMessage(profile: string): string {
  const owner = readLockOwner(profile);
  const who = owner
    ? owner.host === hostname()
      ? `a browser with process id ${owner.pid}`
      : `a browser on another machine (${owner.host}, process id ${owner.pid})`
    : 'another browser';
  const kill = owner && owner.host === hostname() ? ` (or end it: kill ${owner.pid})` : '';
  return (
    `The saved Brightspace session at ${profile} is open in ${who}, so it can't be opened here. ` +
    'Usually another copy of the D2L MCP server (e.g. one started by Claude Desktop and one by ' +
    'Claude Code), d2l-mcp-auth or d2l-mcp-sync is using it right now. Wait for it to finish or ' +
    `close it${kill}, then try again. To run several copies side by side, give each its own ` +
    'D2L_SESSION_PATH.'
  );
}
