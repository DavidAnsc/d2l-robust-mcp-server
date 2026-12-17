/** Read-only entry points for common student requests. Keep file extraction opt-in. */
import { z } from 'zod';
import { client } from '../client.js';
import { mapLimit } from '../content-tree.js';
import { marshalGrades, type RawAssignment, richText } from '../utils/marshal.js';
import { activeCourses, acrossTools, parseSince, recentActivity, searchHits } from './across.js';
import { DAY_MS, resolveCourseId, toJson, type ToolSet } from './common.js';
import { listOptions, page, pageMetadata, type ListOptions } from './paged.js';
import { searchDrive } from '../google.js';
import { driveRef, readRefSchema } from './refs.js';
import { courseQuizzes, courseworkTools } from './coursework.js';
import { assignmentDetails, submissionDetails } from './dropbox.js';
import { findRelated, listUnitItems, studyTools } from './study.js';
import { tolerant } from './tolerant.js';

export const courseName = z.string().trim().min(1).describe('Active course name, abbreviation or code instead of orgUnitId.');
const candidate = z.object({ orgUnitId: z.number(), name: z.string(), code: z.string() });
const resolution = {
  status: z.enum(['resolved', 'COURSE_AMBIGUOUS', 'NOT_FOUND']),
  candidates: z.array(candidate),
  orgUnitId: z.number().optional(),
};

function normalize(value: string): string {
  return value.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
}

export async function resolveCourse(course: string) {
  const courses = (await activeCourses()).map(({ id, name, code }) => ({ orgUnitId: id, name, code: code ?? '' }));
  const query = normalize(course);
  const exact = courses.filter((c) => query && [normalize(c.name), normalize(c.code)].includes(query));
  const matches = exact.length ? exact : courses.filter((c) => {
    const words = normalize(c.name + ' ' + c.code).split(' ');
    return query.length >= 2 && query.split(' ').every((term) => words.some((word) =>
      /^\d+$/.test(term) ? word === term : word.startsWith(term)));
  });
  if (matches.length === 1) return { status: 'resolved', orgUnitId: matches[0].orgUnitId, candidates: matches };
  return { status: matches.length ? 'COURSE_AMBIGUOUS' : 'NOT_FOUND', candidates: matches.length ? matches : courses };
}

const row = z.record(z.unknown());
const material = z.object({ title: z.string(), topicId: z.number(), read: readRefSchema.optional() }).passthrough();
// Suggest a ready-to-call batch only when the selection is small and unambiguous.
function readAction(items: Array<{ read?: unknown }>) {
  const files = items.map((item) => item.read).filter(Boolean);
  if (!files.length || files.length > 20) return undefined;
  return [{ tool: 'read_files', arguments: { files } }];
}

const pageOutput = {
  nextActions: z.array(z.object({ tool: z.literal('read_files'), arguments: z.object({ files: z.array(readRefSchema) }) })).optional(),
  ...pageMetadata,
  warnings: z.array(z.string()), next: z.string(),
};

const assignmentSchema = {
  ...studyTools.find_related.schema,
  searchDiscussions: z.boolean().optional().describe('Include discussion mentions. Defaults to true for full detail only.'),
  ...listOptions,
};
const studySchema = { ...studyTools.list_unit_items.schema, unit: z.string().trim().min(1).optional().describe('Alias for moduleTitle.'), ...listOptions };
const dashboardSchema = { since: acrossTools.whats_new.schema.since, ...listOptions };
const searchSchema = {
  sources: z.array(z.enum(['d2l', 'google_drive'])).min(1).optional().describe('Defaults to D2L only. Add google_drive for up to 50 Drive results after ranked course hits.'),
  query: acrossTools.search_course.schema.query.trim().min(1), includeFiles: acrossTools.search_course.schema.includeFiles, ...listOptions };
type Args<T extends z.ZodRawShape> = z.infer<z.ZodObject<T>>;

async function dashboardCourse(orgUnitId: number, since: Date, now: number, detail: ListOptions['detail']) {
  const activity = await recentActivity(orgUnitId, since, now);
  const folders = await tolerant(async () => await client.getDropboxFolders(orgUnitId) as RawAssignment[]);
  const upcoming = folders.value?.filter((a) => {
    const due = Date.parse(a.DueDate ?? '');
    return due >= now && due <= now + 14 * DAY_MS;
  }).sort((a, b) => Date.parse(a.DueDate!) - Date.parse(b.DueDate!));
  const assignments = upcoming && await mapLimit(upcoming, 2, async (a) => {
    const attempts = await tolerant(() => submissionDetails(orgUnitId, a.Id));
    return {
      assignmentId: a.Id, name: a.Name, dueAt: a.DueDate,
      status: attempts.error ? 'unknown' : attempts.value?.some((s) => s.submitted) ? 'submitted' : 'not_submitted',
      warning: attempts.error,
    };
  });
  return {
    assignments, calendar: activity.due,
    announcements: activity.newNews?.map((n) => ({
      announcementId: n.Id, title: n.Title, date: n.CreatedDate,
      body: detail === 'summary' ? undefined : richText(n.Body).slice(0, detail === 'full' ? undefined : 400),
    })),
    grades: activity.newGrades && marshalGrades(activity.newGrades).map((g) => detail === 'summary' ? { ...g, feedback: undefined } : g),
    changedTopics: detail === 'full' ? activity.changed?.map(({ topic }) => ({ topicId: topic.TopicId, title: topic.Title })) : undefined,
    unread: Object.fromEntries(activity.counts),
    warnings: [
      ...activity.warnings,
      ...(folders.error ? ['assignments: ' + folders.error] : []),
      ...(assignments ?? []).flatMap((a) => a.warning ? [a.name + ': ' + a.warning] : []),
    ],
  };
}

export const workflowTools = {
  resolve_course: {
    description: 'Find an active course by name or code. Use the returned orgUnitId. Ask which candidate if ambiguous, or check get_my_courses for past terms.',
    schema: { course: courseName },
    outputSchema: resolution,
    handler: async ({ course }: { course: string }) => toJson(await resolveCourse(course)),
  },
  get_assignment_context: {
    description: 'Prepare an assignment guide from a get_assignments ID. Returns instructions, rubric, related materials (paged), submissions and feedback. Pass read refs to read_files.',
    schema: assignmentSchema,
    outputSchema: {
      ...pageOutput, orgUnitId: z.number(),
      assignment: z.object({ id: z.number(), name: z.string(), instructions: z.string().optional() }).passthrough(),
      related: z.object({ content: z.array(material) }).passthrough().optional(),
      submissions: z.array(z.object({ submitted: z.boolean() }).passthrough()).optional(),
    },
    handler: async (args: Args<typeof assignmentSchema>) => {
      const orgUnitId = resolveCourseId(args.orgUnitId);
      const assignment = await assignmentDetails(orgUnitId, args.assignmentId);
      const related = await tolerant(() => findRelated({ ...args, orgUnitId, searchDiscussions: args.searchDiscussions ?? args.detail === 'full' }));
      const submissions = await tolerant(() => submissionDetails(orgUnitId, args.assignmentId));
      const { items, ...meta } = page(related.value?.content ?? [], args);
      const summary = args.detail === 'summary';
      return toJson({
        orgUnitId, ...meta,
        assignment: summary ? { ...assignment, instructions: undefined, rubrics: undefined } : assignment,
        related: related.value && { ...related.value, content: summary ? items.map(({ title, topicId, read }) => ({ title, topicId, read })) : items,
          announcements: summary ? undefined : related.value.announcements, matchedBy: args.detail === 'full' ? related.value.matchedBy : undefined },
        submissions: summary ? submissions.value?.map(({ submitted, submissionDate, grade }) => ({ submitted, submissionDate, grade })) : submissions.value,
        warnings: [related.value?.contentNote, related.value?.announcementsNote, related.error && 'related: ' + related.error, submissions.error && 'submissions: ' + submissions.error].filter(Boolean),
        nextActions: summary ? undefined : readAction(assignment.attachments ?? []),
        next: 'Use read_files for attachments and relevant materials. Nearby items may be unrelated.',
      });
    },
  },
  get_study_context: {
    description: 'Plan study for a unit by title or module ID. Returns paged materials and course-wide quizzes. Full adds the syllabus overview. Use read_files for selected materials.',
    schema: studySchema,
    outputSchema: { ...pageOutput, orgUnitId: z.number(), items: z.array(material), modules: z.array(row), courseQuizzes: z.union([z.array(row), row]).optional(), overview: z.string().optional() },
    handler: async (args: Args<typeof studySchema>) => {
      const orgUnitId = resolveCourseId(args.orgUnitId);
      if (args.unit && args.moduleTitle) throw new Error('Pass unit or moduleTitle, not both.');
      const unit = await listUnitItems({ ...args, orgUnitId, moduleTitle: args.moduleTitle ?? args.unit });
      const quizzes = await tolerant(() => courseQuizzes(orgUnitId));
      const overview = args.detail === 'full' ? await tolerant(() => courseworkTools.get_course_overview.handler({ orgUnitId })) : {};
      const { items, ...meta } = page(unit.items, args);
      const summary = args.detail === 'summary';
      return toJson({
        orgUnitId, ...meta, modules: summary ? unit.modules.map(({ moduleId, path }) => ({ moduleId, path })) : unit.modules,
        items: summary ? items.map(({ title, topicId, kind, read }) => ({ title, topicId, kind, read })) : items,
        courseQuizzes: summary && Array.isArray(quizzes.value)
          ? quizzes.value.map(({ id, name, due, closes }) => ({ id, name, due, closes }))
          : quizzes.value, overview: overview.value,
        nextActions: summary ? undefined : readAction(items),
        warnings: [quizzes.error, overview.error].filter(Boolean), next: unit.next,
      });
    },
  },
  get_dashboard: {
    description: 'Plan work across active courses. Pages by course. Includes assignment status and calendar for the next 14 days, recent grades and announcements. Use get_assignment_context for details.',
    schema: dashboardSchema,
    outputSchema: { ...pageOutput, courses: z.array(z.object({ orgUnitId: z.number(), name: z.string(), assignments: z.array(row).optional(), warnings: z.array(z.string()) }).passthrough()) },
    handler: async (args: Args<typeof dashboardSchema>) => {
      const now = Date.now();
      const since = parseSince(args.since, now);
      const { items, ...meta } = page(await activeCourses(now), args);
      const courses = await mapLimit(items, 1, async ({ id, name }) => ({
        orgUnitId: id, name, ...await dashboardCourse(id, since, now, args.detail),
      }));
      return toJson({ ...meta, courses, warnings: courses.flatMap((c) => c.warnings.map((w) => c.name + ': ' + w)), next: 'Use get_assignment_context with orgUnitId and assignmentId.' });
    },
  },
  search_everything: {
    description: 'Search active D2L courses and optionally Google Drive. Pages by ranked match. File text is opt-in. Use read_files for matching read refs.',
    schema: searchSchema,
    outputSchema: { ...pageOutput, matches: z.array(z.object({ source: z.enum(['d2l', 'google_drive']), orgUnitId: z.number().optional(), where: z.string(), score: z.number().optional(), read: readRefSchema.optional() }).passthrough()) },
    handler: async (args: Args<typeof searchSchema>) => {
      // A lower-ranked hit in any single course cannot reach this global page.
      const end = (args.offset ?? 0) + (args.limit ?? 20);
      const sources = args.sources ?? ['d2l'];
      const results = await mapLimit(sources.includes('d2l') ? await activeCourses() : [], 1, async ({ id, name }) => {
        const { hits, warnings } = await searchHits({ ...args, orgUnitId: id }, args.detail === 'full' ? 800 : 240);
        return { course: id, name, warnings, total: hits.length, hits: hits.slice(0, end) };
      });
      const hits = results.flatMap(({ course, name, hits }) => hits.map((h) => ({
        source: 'd2l', orgUnitId: course, course: name, where: h.where, ...h.ids, score: h.score, snippet: args.detail === 'summary' ? undefined : h.snippet,
      }))).sort((a, b) => b.score - a.score);
      const warnings = results.flatMap((r) => r.warnings.map((w) => r.name + ': ' + w));
      const drive = sources.includes('google_drive') ? await searchDrive(args.query, 50) : [];
      if (drive.length === 50) warnings.push('Drive results limited to the first 50.');
      const files = drive.map((e) => ({
        source: 'google_drive', where: e.title, kind: e.kind, url: e.url,
        read: e.kind === 'folder' ? undefined : driveRef(e.url),
      }));
      const total = results.reduce((sum, r) => sum + r.total, files.length);
      const { items, ...meta } = page([...hits, ...files], args, total);
      return toJson({ ...meta, matches: items, warnings, next: 'Pass read refs to read_files, folder URLs to list_drive_folder or assignmentId to get_assignment_context.' });
    },
  },
} satisfies ToolSet;
