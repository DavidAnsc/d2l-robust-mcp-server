/**
 * Client for the Brightspace REST API.
 *
 * Everything is a GET except submitToDropbox, the one call that changes anything on the
 * school's site (it hands in files to an assignment).
 */
import { clearTokenCache, getToken, getTokenExpiry } from './auth.js';
import { API_VERSION, d2lBaseUrl, maxFileBytes } from './config.js';
import { markSessionExpired, markSessionValid, SessionExpiredError } from './session.js';

const le = (orgUnitId: number) => `/d2l/api/le/${API_VERSION.le}/${orgUnitId}`;
const lp = `/d2l/api/lp/${API_VERSION.lp}`;

export interface DownloadedFile {
  data: Buffer;
  contentType: string;
  /** From Content-Disposition; empty if the server didn't name it. */
  filename: string;
}

/** A non-401 error response from the API; `status` lets callers react to 404 and 403. */
export class D2LApiError extends Error {
  constructor(public readonly status: number, body: string) {
    super(`D2L API error ${status}: ${body}`);
    this.name = 'D2LApiError';
  }
}

/** The file name the server suggests, reduced to a bare name. */
export function filenameFromDisposition(header: string): string {
  const star = header.match(/filename\*\s*=\s*(?:UTF-8|utf-8)''([^;]+)/);
  const plain = header.match(/filename\s*=\s*("([^"]*)"|[^;]+)/);
  let name = '';
  try {
    if (star) name = decodeURIComponent(star[1].trim());
    else if (plain) name = (plain[2] ?? plain[1]).trim();
  } catch {
    // Malformed encoding: no name.
  }
  return name.split(/[\\/]/).pop() ?? '';
}

/** Safety stop for paged endpoints. */
const MAX_PAGES = 50;

/** A `Next` link may be absolute; keep only the path so it always goes to the configured host. */
function toApiPath(next: string): string {
  const url = new URL(next, d2lBaseUrl());
  return url.pathname + url.search;
}

/**
 * Recent JSON responses, kept briefly: one question often runs several tools that ask for the
 * same things (enrollments, topic details, grade items), and calls running at once share one
 * request. Failures are not kept. Cleared after anything is submitted.
 */
const API_CACHE_TTL_MS = 60 * 1000;
const API_CACHE_SIZE = 200;
const apiCache = new Map<string, { at: number; value: Promise<unknown> }>();

export function clearApiCache(): void {
  apiCache.clear();
}

export class D2LClient {
  /** GET a Brightspace API path and parse the JSON body. `fresh` skips the short-lived cache. */
  get<T = unknown>(path: string, fresh = false): Promise<T> {
    const hit = fresh ? undefined : apiCache.get(path);
    if (hit && Date.now() - hit.at < API_CACHE_TTL_MS) return hit.value as Promise<T>;
    const value: Promise<unknown> = this.request(path, 'application/json').then((response) => response.json());
    apiCache.delete(path);
    apiCache.set(path, { at: Date.now(), value });
    while (apiCache.size > API_CACHE_SIZE) apiCache.delete(apiCache.keys().next().value as string);
    value.catch(() => {
      if (apiCache.get(path)?.value === value) apiCache.delete(path);
    });
    return value as Promise<T>;
  }

  /**
   * GET a file from the API. Refuses files over D2L_MAX_FILE_MB (default 50) before
   * reading the body, so a huge video can't fill the Pi's memory.
   */
  async getFile(path: string): Promise<DownloadedFile> {
    const response = await this.request(path, '*/*');
    const limit = maxFileBytes();
    const declared = Number(response.headers.get('content-length') || 0);
    if (declared > limit) {
      await response.body?.cancel();
      throw new Error(`File is ${(declared / 1048576).toFixed(1)} MB, over the ${limit / 1048576} MB limit (D2L_MAX_FILE_MB).`);
    }
    const data = Buffer.from(await response.arrayBuffer());
    if (data.length > limit) {
      throw new Error(`File is over the ${limit / 1048576} MB limit (D2L_MAX_FILE_MB).`);
    }
    const contentType = response.headers.get('content-type') || 'application/octet-stream';
    const filename = filenameFromDisposition(response.headers.get('content-disposition') || '');
    return { data, contentType, filename };
  }

  /** Send a request (GET unless `body` is given), retrying once with a fresh token on 401; throws on any other failure. */
  private async request(path: string, accept: string, body?: { data: Buffer; contentType: string }): Promise<Response> {
    let response = await this.send(path, accept, body);

    // 401 = the cached token went stale before its hour was up. Get a fresh one
    // from the browser session once; if that still fails, the session itself is gone.
    if (response.status === 401) {
      clearTokenCache();
      response = await this.send(path, accept, body);
      if (response.status === 401) {
        markSessionExpired();
        throw new SessionExpiredError();
      }
    }

    if (!response.ok) {
      const errorText = (await response.text()).slice(0, 500);
      throw new D2LApiError(response.status, errorText);
    }

    markSessionValid(getTokenExpiry());
    return response;
  }

  private async send(path: string, accept: string, body?: { data: Buffer; contentType: string }): Promise<Response> {
    const token = await getToken();
    const headers: Record<string, string> = { Authorization: `Bearer ${token}`, Accept: accept };
    if (body) headers['Content-Type'] = body.contentType;
    return fetch(`${d2lBaseUrl()}${path}`, {
      method: body ? 'POST' : 'GET',
      headers,
      body: body ? new Uint8Array(body.data) : undefined,
    });
  }

  // Assignments (dropbox)
  getDropboxFolders(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/dropbox/folders/`);
  }

  getDropboxFolder(orgUnitId: number, folderId: number) {
    return this.get(`${le(orgUnitId)}/dropbox/folders/${folderId}`);
  }

  getDropboxSubmissions(orgUnitId: number, folderId: number) {
    return this.get(`${le(orgUnitId)}/dropbox/folders/${folderId}/submissions/`);
  }

  /**
   * Hand in files to an assignment as the signed-in user, with an optional comment.
   * Brightspace takes a multipart/mixed body: the comment as JSON, then one part per file.
   */
  async submitToDropbox(orgUnitId: number, folderId: number, files: Array<{ filename: string; data: Buffer; contentType: string }>, comment = ''): Promise<void> {
    const boundary = `d2lmcp${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`;
    const parts: Buffer[] = [
      Buffer.from(`--${boundary}\r\nContent-Type: application/json\r\n\r\n${JSON.stringify({ Text: comment, Html: null })}\r\n`),
    ];
    for (const f of files) {
      const name = f.filename.replace(/["\r\n\\]/g, '_');
      parts.push(Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name=""; filename="${name}"\r\nContent-Type: ${f.contentType}\r\n\r\n`));
      parts.push(f.data, Buffer.from('\r\n'));
    }
    parts.push(Buffer.from(`--${boundary}--\r\n`));
    const response = await this.request(`${le(orgUnitId)}/dropbox/folders/${folderId}/submissions/mysubmissions/`, 'application/json', {
      data: Buffer.concat(parts),
      contentType: `multipart/mixed; boundary=${boundary}`,
    });
    clearApiCache();
    await response.body?.cancel().catch(() => undefined);
  }

  /** A file the instructor attached to an assignment. */
  getDropboxAttachment(orgUnitId: number, folderId: number, fileId: number) {
    return this.getFile(`${le(orgUnitId)}/dropbox/folders/${folderId}/attachments/${fileId}`);
  }

  /** A file you submitted to an assignment. */
  getSubmissionFile(orgUnitId: number, folderId: number, submissionId: number, fileId: number) {
    return this.getFile(`${le(orgUnitId)}/dropbox/folders/${folderId}/submissions/${submissionId}/files/${fileId}`);
  }

  /** A file the instructor attached to your feedback. `entityId` is your user (or group) id. */
  getFeedbackFile(orgUnitId: number, folderId: number, entityType: 'user' | 'group', entityId: number, fileId: number) {
    return this.getFile(
      `${le(orgUnitId)}/dropbox/folders/${folderId}/feedback/${entityType}/${entityId}/attachments/${fileId}`
    );
  }

  /** Rubrics attached to an object, e.g. objectType "Dropbox" with an assignment id. */
  getRubrics(orgUnitId: number, objectType: 'Dropbox' | 'Quiz' | 'Discussion', objectId: number) {
    const params = new URLSearchParams({ objectType, objectId: String(objectId) });
    return this.get(`${le(orgUnitId)}/rubrics?${params}`);
  }

  // Quizzes
  getQuizzes(orgUnitId: number) {
    return this.getAllObjects(`${le(orgUnitId)}/quizzes/`);
  }

  getQuiz(orgUnitId: number, quizId: number) {
    return this.get(`${le(orgUnitId)}/quizzes/${quizId}`);
  }

  getQuizAttempts(orgUnitId: number, quizId: number) {
    return this.getAllObjects(`${le(orgUnitId)}/quizzes/${quizId}/attempts/`);
  }

  // Discussions
  getForums(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/discussions/forums/`);
  }

  getForumTopics(orgUnitId: number, forumId: number) {
    return this.get(`${le(orgUnitId)}/discussions/forums/${forumId}/topics/`);
  }

  getTopicPosts(orgUnitId: number, forumId: number, topicId: number) {
    return this.get(`${le(orgUnitId)}/discussions/forums/${forumId}/topics/${topicId}/posts/`);
  }

  // Checklists
  getChecklists(orgUnitId: number) {
    return this.getAllObjects(`${le(orgUnitId)}/checklists/`);
  }

  getChecklistCategories(orgUnitId: number, checklistId: number) {
    return this.getAllObjects(`${le(orgUnitId)}/checklists/${checklistId}/categories/`);
  }

  getChecklistItems(orgUnitId: number, checklistId: number, categoryId: number) {
    return this.getAllObjects(`${le(orgUnitId)}/checklists/${checklistId}/categories/${categoryId}/items/`);
  }

  // Course overview (the "Course Overview" / syllabus page some schools use)
  getOverview(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/overview`);
  }

  getOverviewAttachment(orgUnitId: number) {
    return this.getFile(`${le(orgUnitId)}/overview/attachment`);
  }

  /** Counts of unread or new items in a course (discussions, feedback, quizzes…). */
  getMyUpdates(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/updates/myUpdates`);
  }

  /**
   * Every object of a list endpoint. Handles both shapes Brightspace uses: a plain array,
   * and an ObjectListPage ({ Objects, Next }) whose `Next` link is followed to the end.
   */
  async getAllObjects(firstPath: string): Promise<unknown[]> {
    let path: string | null = firstPath;
    const objects: unknown[] = [];
    for (let page = 0; path && page < MAX_PAGES; page++) {
      const res: unknown = await this.get(path);
      if (Array.isArray(res)) return res;
      const pageObj = res as { Objects?: unknown[]; Next?: string | null };
      objects.push(...(pageObj.Objects ?? []));
      path = pageObj.Next ? toApiPath(pageObj.Next) : null;
    }
    return objects;
  }

  // Content
  /** The file behind a content topic (a File or HTML topic; Link topics have none). */
  getTopicFile(orgUnitId: number, topicId: number) {
    return this.getFile(`${le(orgUnitId)}/content/topics/${topicId}/file`);
  }

  getContentToc(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/content/toc`);
  }

  getContentTopic(orgUnitId: number, topicId: number) {
    return this.get(`${le(orgUnitId)}/content/topics/${topicId}`);
  }

  getContentModules(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/content/root/`);
  }

  getContentModule(orgUnitId: number, moduleId: number) {
    return this.get(`${le(orgUnitId)}/content/modules/${moduleId}/structure/`);
  }

  // Grades
  getMyGradeValues(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/grades/values/myGradeValues/`);
  }

  getGradeObjects(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/grades/`);
  }

  /** Your final calculated/adjusted grade, when the course releases it. */
  getMyFinalGrade(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/grades/final/values/myGradeValue`);
  }

  getGradeCategories(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/grades/categories/`);
  }

  // Calendar (an ObjectListPage: follow `Next` until it is empty)
  async getMyCalendarEvents(orgUnitId: number, startDateTime: string, endDateTime: string) {
    const params = new URLSearchParams({ startDateTime, endDateTime });
    let path: string | null = `${le(orgUnitId)}/calendar/events/myEvents/?${params}`;
    const objects: unknown[] = [];
    for (let page = 0; path && page < MAX_PAGES; page++) {
      const res: { Objects?: unknown[]; Next?: string | null } = await this.get(path);
      objects.push(...(res.Objects ?? []));
      path = res.Next ? toApiPath(res.Next) : null;
    }
    return { Objects: objects };
  }

  // Announcements
  getNews(orgUnitId: number) {
    return this.get(`${le(orgUnitId)}/news/`);
  }

  /** A file attached to an announcement. */
  getNewsAttachment(orgUnitId: number, newsItemId: number, fileId: number) {
    return this.getFile(`${le(orgUnitId)}/news/${newsItemId}/attachments/${fileId}`);
  }

  // User and enrollments
  /** A course offering's own record: its dates, active flag and semester. */
  getCourseOffering(orgUnitId: number) {
    return this.get(`${lp}/courses/${orgUnitId}`);
  }

  whoami(fresh = false) {
    return this.get(`${lp}/users/whoami`, fresh);
  }

  /** All enrollments (a PagedResultSet: follow the bookmark while HasMoreItems). */
  async getMyEnrollments() {
    const items: unknown[] = [];
    let bookmark: string | undefined;
    for (let page = 0; page < MAX_PAGES; page++) {
      const query = bookmark ? `?bookmark=${encodeURIComponent(bookmark)}` : '';
      const res: { Items?: unknown[]; PagingInfo?: { Bookmark?: string; HasMoreItems?: boolean } } =
        await this.get(`${lp}/enrollments/myenrollments/${query}`);
      items.push(...(res.Items ?? []));
      if (!res.PagingInfo?.HasMoreItems || !res.PagingInfo.Bookmark) break;
      bookmark = res.PagingInfo.Bookmark;
    }
    return { Items: items };
  }
}

export const client = new D2LClient();
