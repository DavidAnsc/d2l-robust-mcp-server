import { z } from 'zod';
import { client } from '../client.js';
import { getGoogleStatus, getSessionStatus, SessionExpiredError } from '../session.js';
import { signInAgain } from '../auth.js';
import { toJson, ToolSet } from './common.js';

/** Stay well under the roughly one-minute limit MCP clients put on a tool call. */
export const SIGN_IN_WAIT_MS = 40_000;

/** The session status as JSON; with `check`, after a lightweight live API call. */
export async function sessionStatusReport(check: boolean): Promise<Record<string, unknown>> {
  if (check) {
    try {
      await client.whoami(true);
    } catch (error) {
      // SessionExpiredError has already updated the status; report anything else alongside it.
      if (!(error instanceof SessionExpiredError)) {
        return { ...getSessionStatus(), google: getGoogleStatus(), checkError: error instanceof Error ? error.message : String(error) };
      }
    }
  }
  return { ...getSessionStatus(), google: getGoogleStatus() };
}

export const sessionTools = {
  get_session_status: {
    description: `Check whether the saved D2L login session still works. Returns state ("valid", "expired" or "unknown"), when it last worked, and what to do if it has expired. Set check=true to test it now with a lightweight API call; otherwise reports what the server last saw. Use when other tools fail with SESSION_EXPIRED, or before a scheduled summary.`,
    schema: {
      check: z.boolean().optional().describe('Make a live API call to verify the session (default: false)'),
    },
    handler: async ({ check }: { check?: boolean }): Promise<string> => toJson(await sessionStatusReport(check ?? false)),
  },

  sign_in_again: {
    description: `Sign in to D2L again with the saved login (and automatic Microsoft sign-in, if set up). Call it once when another tool fails with SESSION_EXPIRED, times out, or returns nothing. Returns "signed_in": retry the call that failed. Returns "in_progress": sign-in is still running in the background; call sign_in_again again (it joins the same attempt). Fails with SESSION_EXPIRED and the reason when it cannot sign in by itself (e.g. two-step verification); tell the user that message.`,
    schema: {},
    handler: async (): Promise<string> => {
      const result = await signInAgain(SIGN_IN_WAIT_MS);
      return toJson(
        result === 'signed_in'
          ? { result, next: 'Signed in. Retry the call that failed.' }
          : { result, next: 'Still signing in. Call sign_in_again again, then retry the call that failed.' }
      );
    },
  },
} satisfies ToolSet;
