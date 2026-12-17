/** Gmail discovery and independent verification. No compose or send path is used here. */
import { z } from 'zod';
import { readThread, searchMail, searchMailPage } from '../mailbox.js';
import { mailLookup } from '../mail-message.js';
import { DAY_MS, toJson, type ToolSet } from './common.js';
import { listOptions, page, pageMetadata } from './paged.js';
import { mailRefFields } from './refs.js';

const lookup = {
  to: z.union([z.string().min(1), z.array(z.string()).min(1)]).describe('Exact To address or addresses, not contact names.'),
  subject: z.string().trim().min(1).describe('Exact subject as shown in the conversation list.'),
  after: z.string().datetime({ offset: true }).optional().describe('ISO start time, ideally from the send receipt. Defaults to 24 hours ago.'),
  rfc822MessageId: z.string().regex(/^[^<>\s:"()]+@[^<>\s:"()]+$/).optional().describe('Optional Internet Message-ID header without angle brackets. Identifies one specific copy even in a conversation.'),
  threadId: mailRefFields.threadId.describe('Optional conversation ID to narrow the match.'),
};
const statusSchema = {
  ...lookup,
  folder: z.enum(['sent', 'drafts']).optional().describe('Check Sent by default or check Drafts explicitly.'),
};
const row = z.record(z.unknown());
const statusOutput = {
  status: z.enum(['sent', 'drafted', 'ambiguous', 'unverified']), verified: z.boolean(),
  folder: z.string(), after: z.string(), matches: z.array(row), next: z.string(),
};

async function status(args: z.infer<z.ZodObject<typeof statusSchema>>) {
  const after = args.after ?? new Date(Date.now() - DAY_MS).toISOString();
  const folder = args.folder ?? 'sent';
  const query = mailLookup([args.to].flat(), args.subject, after, folder);
  const rows = await searchMail(args.rfc822MessageId ? query + ' rfc822msgid:' + args.rfc822MessageId : query);
  const matches = rows.filter((r) => r.subject === args.subject && (!args.threadId || r.threadId === args.threadId));
  const ambiguous = matches.length > 1 || (matches[0]?.grouped && !args.rfc822MessageId && !args.after);
  const verified = matches.length === 1 && !!matches[0].threadId && !ambiguous;
  return toJson({
    folder, after, verified, matches,
    status: verified ? (folder === 'sent' ? 'sent' : 'drafted') : ambiguous ? 'ambiguous' : 'unverified',
    next: verified
      ? 'One matching Gmail conversation. This does not prove delivery or identify a particular copy within a thread.'
      : 'Do not resend. Narrow ambiguous matches by threadId, Message-ID or time. If indexing is delayed, check again later.',
  });
}

const filters = {
  query: z.string().trim().min(1).optional().describe('Gmail search terms, including from:, subject:, after: or before:. Defaults to inbox.'),
  ...listOptions,
};
const listing = { ...pageMetadata, items: z.array(row), scope: z.string() };
async function list(args: z.infer<z.ZodObject<typeof filters>>, drafts: boolean) {
  const query = drafts ? 'in:drafts ' + (args.query ?? '') : args.query ?? 'in:inbox';
  const result = page(await searchMail(query.trim()), args);
  return toJson({
    ...result, scope: 'Current Gmail results page, grouped by conversation',
    items: result.items.map((r) => args.detail === 'summary' ? { ...r, snippet: undefined } : r),
  });
}

const inboxOptions = {
  limit: z.number().int().min(1).max(100).optional().describe('Items per page, default 5.'),
  offset: listOptions.offset,
  gmailPage: z.number().int().min(1).optional().describe('Gmail results page, default 1. Use nextGmailPage after consuming nextOffset.'),
};
async function inbox(args: { query?: string; limit?: number; offset?: number; gmailPage?: number }): Promise<string> {
  // Group caller terms so an OR cannot escape the inbox constraint.
  const query = args.query ? 'in:inbox (' + args.query + ')' : 'in:inbox';
  const { rows, hasMore } = await searchMailPage(query, args.gmailPage ?? 1);
  const result = page(rows, { ...args, limit: args.limit ?? 5 });
  return toJson({ ...result,
    items: result.items.map((r) => ({ sender: r.participants, subject: r.subject, date: r.date, unread: r.unread, snippet: r.snippet, threadId: r.threadId })),
    gmailPage: args.gmailPage ?? 1,
    nextGmailPage: hasMore ? (args.gmailPage ?? 1) + 1 : null,
    scope: 'Gmail conversations, newest first. total counts this Gmail page. Follow nextOffset first, then nextGmailPage with offset 0; a null nextGmailPage marks the final Gmail page.',
  });
}

const thread = { threadId: mailRefFields.threadId.unwrap() };
const message = { ...thread, messageId: mailRefFields.messageId };
const output = { threadId: z.string(), subject: z.string() };

export const mailboxTools = {
  get_latest_inbox: {
    description: 'List newest school Gmail inbox conversations first, default 5. Returns sender, subject, date, unread status, snippet and threadId. Continue with nextOffset, then nextGmailPage. Use read_email for contents.',
    schema: inboxOptions, handler: inbox,
  },
  search_inbox: {
    description: 'Search only school Gmail inbox conversations using Gmail search syntax. Returns compact previews newest first. Continue with nextOffset, then nextGmailPage. Use read_email for contents.',
    schema: { ...inboxOptions, query: z.string().trim().min(1).refine((q) => !/[(){}]/.test(q), 'Grouping characters are not supported; use OR or separate calls.') }, handler: inbox,
  },
  verify_sent_email: {
    description: 'Independently check Sent for a recipient, exact subject and time window. Never opens, drafts or sends mail. A match does not establish delivery. Use after an uncertain send.',
    schema: lookup, outputSchema: statusOutput,
    handler: (args: z.infer<z.ZodObject<typeof lookup>>) => status({ ...args, folder: 'sent' }),
  },
  get_email_status: {
    description: 'Check a matching conversation in Drafts or Sent without sending. Use folder=drafts to verify a saved draft.',
    schema: statusSchema, outputSchema: statusOutput, handler: status,
  },
  search_emails: {
    description: 'Search school Gmail by sender, subject, dates or keywords. Returns conversation IDs and snippets. Pass threadId to read_email or get_email_thread.',
    schema: filters, outputSchema: listing,
    handler: (args: z.infer<z.ZodObject<typeof filters>>) => list(args, false),
  },
  list_drafts: {
    description: 'List conversations with drafts and previews in school Gmail. Review unsent drafts in Gmail before sending.',
    schema: filters, outputSchema: listing,
    handler: (args: z.infer<z.ZodObject<typeof filters>>) => list(args, true),
  },
  read_email: {
    description: 'Open the latest message in a conversation or select messageId from get_email_thread. May mark it read. Use attachment read refs with read_file.',
    schema: message, outputSchema: { ...output, message: row },
    handler: async (args: z.infer<z.ZodObject<typeof message>>) => {
      const { threadId, subject, messages } = await readThread(args.threadId);
      const selected = args.messageId ? messages.find((m) => m.messageId === args.messageId) : messages.at(-1);
      if (!selected) throw new Error('Message not found. Check get_email_thread.');
      return toJson({ threadId, subject, message: selected });
    },
  },
  get_email_thread: {
    description: 'Open a Gmail conversation and page through its messages in display order. May mark it read. Use summary for headers and read_email for a selected message.',
    schema: { ...thread, ...listOptions }, outputSchema: { ...output, ...pageMetadata, messages: z.array(row) },
    handler: async (args: z.infer<z.ZodObject<typeof thread & typeof listOptions>>) => {
      const { threadId, subject, messages } = await readThread(args.threadId);
      const { items, ...meta } = page(messages, args);
      return toJson({ threadId, subject, ...meta, messages: args.detail === 'summary' ? items.map((m) => ({ ...m, body: undefined })) : items });
    },
  },
} satisfies ToolSet;
