/** Exercise agent workflows over MCP so input and output schemas are both checked. */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import { createServer, errorResult } from '../../src/server.js';
import { clearTocCache } from '../../src/content-tree.js';
import { SessionExpiredError } from '../../src/session.js';

const api = vi.hoisted(() => ({
  getMyEnrollments: vi.fn(), getContentToc: vi.fn(), getDropboxFolder: vi.fn(), getDropboxFolders: vi.fn(),
  getDropboxSubmissions: vi.fn(), getRubrics: vi.fn(), getNews: vi.fn(), getQuizzes: vi.fn(),
  getMyGradeValues: vi.fn(), getMyUpdates: vi.fn(), getMyCalendarEvents: vi.fn(),
}));
vi.mock('../../src/client.js', () => ({ client: api }));

let client: Client;

beforeEach(async () => {
  vi.resetAllMocks();
  clearTocCache();
  vi.stubEnv('D2L_EMAIL', 'off');
  vi.stubEnv('D2L_ACTIVE_COURSES', '1,2');
  api.getMyEnrollments.mockResolvedValue({ Items: [1, 2].map((id) => ({
    OrgUnit: { Id: id, Name: 'Chemistry ' + id, Code: 'CH' + id, Type: { Code: 'Course Offering' } }, Access: {},
  })) });
  api.getContentToc.mockResolvedValue({ Modules: [{
    ModuleId: 10, Title: 'Organic chemistry', Modules: [],
    Topics: [11, 12].map((id) => ({ TopicId: id, Title: 'Lab ' + id, TypeIdentifier: 'File', Url: '/lab.pdf' })),
  }] });
  const folder = { Id: 5, Name: 'Lab report', CustomInstructions: { Text: 'Include graphs' },
    Attachments: [{ FileId: 8, FileName: 'lab.pdf' }], DueDate: new Date(Date.now() + 86400000).toISOString() };
  api.getDropboxFolder.mockResolvedValue(folder);
  api.getDropboxFolders.mockResolvedValue([folder]);
  api.getDropboxSubmissions.mockResolvedValue([]);
  api.getRubrics.mockResolvedValue([]);
  api.getNews.mockResolvedValue([]);
  api.getQuizzes.mockResolvedValue([{ QuizId: 7, Name: 'Midterm' }]);
  api.getMyGradeValues.mockResolvedValue([]);
  api.getMyUpdates.mockResolvedValue({});
  api.getMyCalendarEvents.mockResolvedValue({ Objects: [] });
  client = new Client({ name: 'workflows', version: '1' });
  const [a, b] = InMemoryTransport.createLinkedPair();
  await Promise.all([createServer({ enableDownload: false }).connect(a), client.connect(b)]);
});

afterEach(async () => {
  vi.unstubAllEnvs();
  await client.close();
});

async function call(name: string, args: Record<string, unknown>) {
  const result = await client.callTool({ name, arguments: args });
  expect(result.isError, JSON.stringify(result.content)).toBeFalsy();
  expect(result.structuredContent).toEqual(JSON.parse((result.content as { text: string }[])[0].text));
  return result.structuredContent;
}

describe('agent workflows', () => {
  it('advertises enabled capabilities and requires an explicit course for submissions', async () => {
    expect(client.getInstructions()).not.toMatch(/send_email|download_file|export_google_file/);
    const { tools } = await client.listTools();
    expect(tools.find((t) => t.name === 'get_dashboard')).toMatchObject({ annotations: { readOnlyHint: true }, outputSchema: { type: 'object' } });
    const submit = tools.find((t) => t.name === 'submit_assignment')!;
    expect(submit.annotations?.readOnlyHint).toBe(false);
    expect(submit.inputSchema.required).toContain('orgUnitId');
  });

  it('preserves legacy list text and supports opt-in item pages', async () => {
    const legacy = await client.callTool({ name: 'get_active_courses', arguments: {} });
    expect(JSON.parse((legacy.content as { text: string }[])[0].text)).toHaveLength(2);
    expect(legacy.structuredContent).toMatchObject({ total: 2, nextOffset: null });
    expect(await call('get_active_courses', { limit: 1 })).toMatchObject({ items: [{ id: 1 }], nextOffset: 1 });
    expect(await call('get_assignments', { course: 'CH1', detail: 'summary' })).toMatchObject({ items: [{ id: 5 }] });
    expect((await call('get_assignments', { course: 'CH1', detail: 'summary' }))?.items[0]).not.toHaveProperty('instructions');
  });

  it('preserves the total when paging within one course of a global search', async () => {
    const first = await call('search_everything', { query: 'Lab', limit: 1 });
    expect(first).toMatchObject({ total: 6, returned: 1, hasMore: true, nextOffset: 1 });
    expect(await call('search_everything', { query: 'Lab', offset: 5, limit: 1 })).toMatchObject({ total: 6, nextOffset: null });
  });

  it('resolves exact codes and returns candidates without guessing', async () => {
    expect(await call('resolve_course', { course: 'ch2' })).toMatchObject({ orgUnitId: 2 });
    expect(await call('resolve_course', { course: 'math' })).toMatchObject({ status: 'NOT_FOUND', candidates: [{ orgUnitId: 1 }, { orgUnitId: 2 }] });
    const result = await client.callTool({ name: 'get_assignments', arguments: { course: 'chem' } });
    expect(result.structuredContent).toMatchObject({ code: 'COURSE_AMBIGUOUS' });
    expect(api.getDropboxFolders).not.toHaveBeenCalled();
  });

  it('keeps attachment refs and reports restricted feedback', async () => {
    api.getDropboxSubmissions.mockRejectedValue({ status: 403 });
    expect(await call('get_assignment_context', { course: 'chem 1', assignmentId: 5 })).toMatchObject({
      orgUnitId: 1, assignment: { instructions: 'Include graphs', attachments: [{ read: { source: 'assignment_attachment', fileId: 8 } }] },
      nextActions: [{ tool: 'read_files', arguments: { files: [{ source: 'assignment_attachment', fileId: 8 }] } }],
      warnings: [expect.stringContaining('not available')],
    });
  });

  it('paginates study material and includes course quizzes', async () => {
    const args = { course: 'CH1', unit: 'organic', limit: 1 };
    expect(await call('get_study_context', args)).toMatchObject({
      total: 2, returned: 1, nextOffset: 1, items: [{ read: { topicId: 11 } }], courseQuizzes: [{ name: 'Midterm' }],
    });
    expect(await call('get_study_context', { ...args, offset: 1 })).toMatchObject({ nextOffset: null, hasMore: false, items: [{ topicId: 12 }] });
  });

  it('ranks across courses without losing course IDs or treating blocked sources as empty', async () => {
    api.getNews.mockRejectedValueOnce({ status: 403 });
    expect(await call('search_everything', { query: 'graphs', detail: 'summary' })).toMatchObject({
      matches: [{ orgUnitId: 1, assignmentId: 5 }, { orgUnitId: 2, assignmentId: 5 }], warnings: [expect.stringContaining('announcements')],
    });
  });

  it('distinguishes unavailable submission status from missing work', async () => {
    api.getDropboxSubmissions.mockRejectedValueOnce({ status: 403 });
    expect(await call('get_dashboard', {})).toMatchObject({ courses: [
      { assignments: [{ status: 'unknown' }] }, { assignments: [{ status: 'not_submitted' }] },
    ] });
  });

  it('propagates session failures from optional areas', async () => {
    api.getNews.mockRejectedValue(new SessionExpiredError());
    const result = await client.callTool({ name: 'get_dashboard', arguments: {} });
    expect(result.structuredContent).toMatchObject({ code: 'SESSION_EXPIRED' });
  });

  it.each([[403, 'PERMISSION_DENIED'], [404, 'NOT_FOUND'], [413, 'FILE_TOO_LARGE'], [504, 'TIMEOUT']])('classifies HTTP %i', (status, code) => {
    expect(errorResult({ status }).structuredContent).toMatchObject({ code, next: expect.any(String) });
  });
});
