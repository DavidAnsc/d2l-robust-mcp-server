import { z } from 'zod';
import { client } from '../client.js';
import { courseIdParam, DAY_MS, resolveCourseId, toJson, ToolSet } from './common.js';
import { marshalCalendarEvents, RawCalendarEvent } from '../utils/marshal.js';

export const calendarTools = {
  get_upcoming_due_dates: {
    description: `Check one course’s calendar for a date range. Returns events and linked deadlines from 7 days ago through 30 days ahead by default. Use get_dashboard for submission status across courses.`,
    schema: {
      orgUnitId: courseIdParam,
      daysBack: z.number().int().min(0).max(365).optional().describe('Number of days in the past to include (default: 7)'),
      daysAhead: z.number().int().min(0).max(365).optional().describe('Number of days in the future to include (default: 30)'),
    },
    handler: async (args: { orgUnitId?: number; daysBack?: number; daysAhead?: number }): Promise<string> => {
      const orgUnitId = resolveCourseId(args.orgUnitId);
      const daysBack = args.daysBack ?? 7;
      const daysAhead = args.daysAhead ?? 30;
      
      const now = new Date();
      const startDate = new Date(now.getTime() - daysBack * DAY_MS);
      const endDate = new Date(now.getTime() + daysAhead * DAY_MS);
      
      const events = await client.getMyCalendarEvents(
        orgUnitId,
        startDate.toISOString(),
        endDate.toISOString()
      ) as { Objects: RawCalendarEvent[] };
      return toJson(marshalCalendarEvents(events));
    },
  },
} satisfies ToolSet;
