import { z } from 'zod';
import { googleSignIn, listDriveFolder, searchDrive } from '../google.js';
import { getGoogleStatus } from '../session.js';
import { driveRef } from './refs.js';
import { toJson, ToolSet } from './common.js';
import { SIGN_IN_WAIT_MS } from './session.js';
import type { DriveEntry } from '../drive-url.js';

/** A Drive listing entry with what to do next: open a folder, or read a file. */
function withNextStep(e: DriveEntry) {
  return { ...e, ...(e.kind === 'folder' ? { next: 'Call list_drive_folder with this item’s url.' } : { read: driveRef(e.url) }) };
}

export const driveTools = {
  list_drive_folder: {
    description:
      `List a Google Drive folder from the school Google account: each file's title, kind (document, spreadsheets, ` +
      `presentation, file, folder…), last change and a "read" ref for read_files. Use on Drive folder links found in ` +
      `course content or that the user gives. Signs in to Google automatically with the school login.`,
    schema: {
      url: z.string().describe('The folder link, e.g. https://drive.google.com/drive/folders/<id>'),
    },
    handler: async ({ url }: { url: string }): Promise<string> => {
      const folder = await listDriveFolder(url);
      return toJson({
        folder: folder.title,
        url: folder.url,
        count: folder.entries.length,
        items: folder.entries.map(withNextStep),
      });
    },
  },

  search_drive: {
    description:
      `Search the user's school Google Drive (files they own and files shared with them) by words in the title or text. ` +
      `Use a file’s "read" ref with read_file or read_files, or its url as driveUrl in an email attachment. Follow folder results with list_drive_folder. Use when a handout, slide deck or doc is not in D2L, or the ` +
      `user names a Google file. Signs in to Google automatically with the school login.`,
    schema: {
      query: z.string().describe('Words to look for, as you would type them in Drive\'s search box.'),
      limit: z.number().int().min(1).max(50).optional().describe('Most results (default 25).'),
    },
    handler: async ({ query, limit }: { query: string; limit?: number }): Promise<string> => {
      const found = await searchDrive(query, limit ?? 25);
      return toJson({
        query,
        count: found.length,
        items: found.map(withNextStep),
        ...(found.length ? {} : { note: 'Nothing found. Try fewer or different words.' }),
      });
    },
  },

  google_sign_in: {
    description:
      `Sign in to the school Google account used by Drive, Gmail and contacts. Call it ` +
      `when a Google tool returns GOOGLE_SIGN_IN_NEEDED. "signed_in": retry the call. "in_progress": ` +
      `call google_sign_in again. If it fails, tell the user its message.`,
    schema: {},
    handler: async (): Promise<string> => {
      const result = await googleSignIn(SIGN_IN_WAIT_MS);
      return toJson({
        result,
        ...getGoogleStatus(),
        next: result === 'signed_in' ? 'Signed in to Google. Retry the call that failed.' : 'Still signing in. Call google_sign_in again.',
      });
    },
  },
} satisfies ToolSet;
