/** Focused coverage for file passages, classlist privacy and inbox scoping. */
import { describe, it, expect, vi } from 'vitest';
vi.mock('../../src/client.js', () => ({ client: { getClasslist: vi.fn(), getTopicFile: vi.fn() } }));
vi.mock('../../src/mailbox.js', () => ({ searchMail: vi.fn(), searchMailPage: vi.fn(), readThread: vi.fn(), mailAttachment: vi.fn() }));
import { readTools, clearReadCache } from '../../src/tools/read.js';
import { client } from '../../src/client.js';
import { searchMailPage } from '../../src/mailbox.js';
import { mailboxTools } from '../../src/tools/mailbox.js';
import { enrollmentTools } from '../../src/tools/enrollments.js';
import { mailboxUrl } from '../../src/mail-message.js';

describe('new discovery tools', () => {
  it('returns searchable passages with usable read offsets', async () => {
    clearReadCache();
    vi.mocked(client.getTopicFile).mockResolvedValue({ filename: 'notes.txt', contentType: 'text/plain', data: Buffer.from('Energy is conserved.\n' + 'Other material. '.repeat(100) + 'Energy transfer.') });
    const result = JSON.parse(await readTools.search_file.handler({ read: { source: 'topic', orgUnitId: 123, topicId: 9 }, query: 'ENERGY', limit: 1 }));
    expect(result.matches).toHaveLength(1);
    expect(result.matches[0].excerpt).toContain('Energy');
    expect(result.matches[0].read).toMatchObject({ source: 'topic', topicId: 9, offset: 0 });
  });

  it('scopes OR queries to inbox and defaults to five items', async () => {
    vi.mocked(searchMailPage).mockResolvedValue({ hasMore: true, rows: Array.from({ length: 7 }, (_, i) => ({
      threadId: String(i), subject: 'Test', participants: ['teacher@example.com'],
      snippet: 'Preview', date: 'Today', unread: true, grouped: false,
    })) });
    const result = JSON.parse(await mailboxTools.search_inbox.handler({ query: 'from:a OR from:b' }));
    expect(searchMailPage).toHaveBeenCalledWith('in:inbox (from:a OR from:b)', 1);
    expect(result.items).toHaveLength(5);
    expect(result.nextOffset).toBe(5);
    expect(result.items[0].sender).toEqual(['teacher@example.com']);
    expect(mailboxTools.search_inbox.schema.query.safeParse('x) OR in:sent').success).toBe(false);
  });

  it('builds an encoded Gmail search page on the fixed host', () => {
    const url = new URL(mailboxUrl({ query: 'in:inbox' }));
    expect(url.origin).toBe('https://mail.google.com');
    expect(url.hash).toBe('#search/in%3Ainbox');
  });

  it('filters roles before pagination and preserves unavailable emails', async () => {
    vi.mocked(client.getClasslist).mockResolvedValue([
      { Identifier: '1', DisplayName: 'Teacher', RoleId: 2, ClasslistRoleDisplayName: 'Instructor', Email: null },
      { Identifier: '2', DisplayName: 'Student', RoleId: 3, ClasslistRoleDisplayName: 'Student', Email: 's@example.com' },
    ]);
    const result = JSON.parse(await enrollmentTools.get_classlist.handler({ orgUnitId: 123, roleId: 2, limit: 1 }));
    expect(result.total).toBe(1);
    expect(result.items[0]).toMatchObject({ name: 'Teacher', role: 'Instructor', email: null });
  });
});
