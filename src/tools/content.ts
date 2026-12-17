import { z } from 'zod';
import { client } from '../client.js';
import { courseIdParam, resolveCourseId, toJson, ToolSet } from './common.js';
import { marshalTopic, RawTopic, removeEmpty, formatDate } from '../utils/marshal.js';
import { classifyTopic, findModuleById, getToc, moduleDescription, READABLE_KINDS, RawTocModule, RawTocTopic, walkModule } from '../content-tree.js';
import { topicReadRef } from './refs.js';

/** A topic as the content tools show it: what it is, and when it last changed. */
function topicSummary(course: number, t: RawTocTopic) {
  const kind = classifyTopic(t);
  return removeEmpty({
    id: t.TopicId,
    title: t.Title,
    kind,
    url: t.Url || null,
    lastModified: formatDate(t.LastModifiedDate),
    assignmentId: kind === 'assignment' ? t.ToolItemId ?? null : null,
    read: READABLE_KINDS.has(kind) ? topicReadRef(course, t) : undefined,
  });
}

function moduleTree(course: number, m: RawTocModule): Record<string, unknown> {
  return removeEmpty({
    id: m.ModuleId,
    title: m.Title,
    description: moduleDescription(m) || null,
    topics: (m.Topics ?? []).map((t) => topicSummary(course, t)),
    modules: (m.Modules ?? []).map((c) => moduleTree(course, c)),
  });
}

export const contentTools = {
  get_course_content: {
    description: `Explore the full module tree with topic IDs, kinds and read refs. Use get_course_modules for a compact outline or list_unit_items for a flat list.`,
    schema: {
      orgUnitId: courseIdParam,
    },
    handler: async ({ orgUnitId }: { orgUnitId?: number }): Promise<string> => {
      const course = resolveCourseId(orgUnitId);
      const toc = await getToc(course);
      return toJson(toc.map((m) => moduleTree(course, m)));
    },
  },

  get_course_topic: {
    description: `Get details about a specific course topic/lecture/reading including title, description, URL, and linked assignments. Use after get_course_content to get more info about a specific item.`,
    schema: {
      orgUnitId: courseIdParam,
      topicId: z.number().int().positive().describe('The TopicId from get_course_content. Example: 968299'),
    },
    handler: async ({ orgUnitId, topicId }: { orgUnitId?: number; topicId: number }): Promise<string> => {
      const topic = await client.getContentTopic(resolveCourseId(orgUnitId), topicId) as RawTopic;
      return toJson(marshalTopic(topic));
    },
  },

  get_course_modules: {
    description: `Get a quick outline with top-level module IDs, descriptions and topic counts. Pass moduleId to get_study_context or get_course_module.`,
    schema: {
      orgUnitId: courseIdParam,
    },
    handler: async ({ orgUnitId }: { orgUnitId?: number }): Promise<string> => {
      const toc = await getToc(resolveCourseId(orgUnitId));
      return toJson(toc.map((m) => removeEmpty({
        id: m.ModuleId,
        title: m.Title,
        description: moduleDescription(m) || null,
        subModules: (m.Modules ?? []).map((c) => ({ id: c.ModuleId, title: c.Title })),
        topicCount: walkModule(m).length,
      })));
    },
  },

  get_course_module: {
    description: `Get everything inside one course module/section: its topics (with kinds and TopicIds) and sub-modules. Readable topics carry "read" refs for read_files; list_unit_items gives a flat list with module paths.`,
    schema: {
      orgUnitId: courseIdParam,
      moduleId: z.number().int().positive().describe('The ModuleId from get_course_modules or get_course_content. Example: 968296'),
    },
    handler: async ({ orgUnitId, moduleId }: { orgUnitId?: number; moduleId: number }): Promise<string> => {
      const course = resolveCourseId(orgUnitId);
      const found = findModuleById(await getToc(course), moduleId);
      if (!found) throw new Error(`Module ${moduleId} is not in course ${course}'s content. get_course_content lists the modules.`);
      return toJson({ path: [...found.parents, found.module.Title].join(' > '), ...moduleTree(course, found.module) });
    },
  },
} satisfies ToolSet;
