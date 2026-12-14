/**
 * draft_email and send_email: email from the school Gmail account, through the browser (gmail.ts).
 *
 * Like submit_assignment, these act as the user, so server.ts registers them apart from the
 * read-only tools, and D2L_EMAIL=off leaves them out. `allowLocalFiles`: whether attachments
 * may be read from this machine's disk by path (off for remote HTTP clients).
 */
import { z } from 'zod';
import { composeEmail, MailAction } from '../gmail.js';
import { describeMessage, mailMessage, MAX_RECIPIENTS } from '../mail-message.js';
import { GivenFile, givenFileSchema, loadGivenFiles, toJson, ToolDef } from './common.js';

interface EmailArgs {
  to: string | string[];
  cc?: string | string[];
  bcc?: string | string[];
  subject: string;
  body: string;
  attachments?: GivenFile[];
}

const addresses = (what: string) =>
  z.union([z.string(), z.array(z.string())]).describe(`${what}: one address, a comma-separated list, or an array. "Name <a@b.com>" is fine.`);

function schema(allowLocalFiles: boolean) {
  return {
    to: addresses('Recipients'),
    cc: addresses('Cc').optional(),
    bcc: addresses('Bcc').optional(),
    subject: z.string().min(1).describe('Subject line.'),
    body: z.string().min(1).describe('The message, as plain text. Line breaks are kept; the Gmail signature stays below it.'),
    attachments: z
      .array(givenFileSchema('attach'))
      .max(10)
      .optional()
      .describe(
        allowLocalFiles
          ? 'Files to attach: each a local path, or filename + contentBase64.'
          : 'Files to attach: each filename + contentBase64 (local paths are off on this server).'
      ),
  };
}

function handler(action: MailAction, allowLocalFiles: boolean) {
  return async (args: EmailArgs): Promise<string> => {
    const message = mailMessage(args);
    const files = loadGivenFiles(args.attachments ?? [], allowLocalFiles);
    const result = await composeEmail(message, files, action);
    const attached = files.map((f) => `${f.filename} (${(f.data.length / 1024).toFixed(1)} KB)`);
    const summary = { ...describeMessage(message), ...(attached.length ? { attachments: attached } : {}) };
    if (action === 'draft') {
      return toJson({
        result: 'drafted',
        ...summary,
        inDrafts: result.found,
        gmail: result.url,
        next: 'The draft is in Gmail\'s Drafts for the user to review and send. Call send_email only if they ask you to send it.',
      });
    }
    return toJson({
      result: 'sent',
      ...summary,
      inSent: result.found,
      gmail: result.url,
      ...(result.found
        ? {}
        : { note: 'Gmail took the message, but it did not show in Sent yet. Ask the user to check Sent before sending it again.' }),
    });
  };
}

/** The email tools, keyed by MCP name. */
export function emailTools(allowLocalFiles: boolean): Record<'draft_email' | 'send_email', ToolDef> {
  return {
    draft_email: {
      description:
        `Write an email in the user's school Gmail and save it in Drafts without sending it, so they can review it ` +
        `(e.g. a message to a teacher about an assignment). Up to ${MAX_RECIPIENTS} recipients and 10 attachments. ` +
        `Returns whether Gmail shows it in Drafts. Prefer this over send_email unless the user asked to send.`,
      schema: schema(allowLocalFiles),
      handler: handler('draft', allowLocalFiles),
    },
    send_email: {
      description:
        `Send an email from the user's school Gmail account. This really sends it and can't be undone, so only call it ` +
        `when the user has asked to send, after showing them the recipients, subject, body and attachments and getting ` +
        `their OK. To let them review first, use draft_email. Returns whether the message shows in Sent; if it doesn't, ` +
        `don't send again without asking.`,
      schema: schema(allowLocalFiles),
      handler: handler('send', allowLocalFiles),
    },
  };
}
