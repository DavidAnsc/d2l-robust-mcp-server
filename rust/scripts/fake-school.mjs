/**
 * A made-up school on this computer: Brightspace, Microsoft sign-in, Google Drive, Gmail and
 * Google's contact lookup, just real enough for both servers to run against. A small proxy
 * sends every address here, so nothing reaches the internet and no real account is used.
 */
import { createServer as createHttps } from 'node:https';
import { createServer as createHttp } from 'node:http';
import { connect } from 'node:net';
import { readFileSync } from 'node:fs';

const fixtures = new URL('../../tests/fixtures/', import.meta.url);
const json = (name) => JSON.parse(readFileSync(new URL(name, fixtures), 'utf8'));
const file = (name) => readFileSync(new URL('files/' + name, fixtures));

const TYPES = {
  pdf: 'application/pdf', html: 'text/html; charset=utf-8', txt: 'text/plain',
  docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
};
const typeOf = (name) => TYPES[name.split('.').pop()] ?? 'application/octet-stream';

export const DOC = '1AbCdEfGhIjKlMnOpQrStUvWxYz012345';
export const PDF = '1ZyXwVuTsRqPoNmLkJiHgFeDcBa987654';
export const FOLDER = '1FoLdErIdAbCdEfGhIjKlMnOpQrStUv';
export const SLIDES = '1SlIdEsAbCdEfGhIjKlMnOpQrStUvWx';
export const SHEET = '1ShEeTaBcDeFgHiJkLmNoPqRsTuVwXy';
export const DENIED = '1DeNiEdAbCdEfGhIjKlMnOpQrStUvWx';
export const GONE = '1GoNeGoNeAbCdEfGhIjKlMnOpQrStUv';
export const C = 68929;
export const C2 = 70001;

const HOUR = 3600_000;
const rich = (Text, Html = '') => ({ Text, Html });

/** Dates are set from `now`, a round hour plus a half, so "in 3 days" can't change mid-run. */
function data(now) {
  const at = (hours) => new Date(now + hours * HOUR).toISOString();
  const rubric = {
    RubricId: 9, Name: 'Report rubric', Description: rich('How reports are marked'), RubricType: 0,
    CriteriaGroups: [{
      Name: 'Criteria', Levels: [{ Id: 1, Name: 'Good', Points: 4 }, { Id: 2, Name: 'Weak', Points: 1.5 }],
      Criteria: [{ Id: 5, Name: 'Clarity', Cells: [{ Description: rich('Very | clear'), Points: 4 }, { Description: rich('', '<p>Hard to <b>read</b></p>'), Points: 1.5 }] }],
    }],
    OverallLevels: [{ Name: 'Pass', RangeStart: 50, Description: rich('ok') }],
  };
  const assignments = json('assignments.json');
  assignments.push(
    {
      ...assignments[0], Id: 501, Name: 'Heat Lab – Report', DueDate: at(60), GradeItemId: 77,
      CustomInstructions: rich('Read the lab notes. café ≤ 5 pages', '<p>Read the <a href="/d2l/le/content/68929/viewContent/11/View">lab notes</a>. café &le; 5 pages</p><ul><li>one</li><li>two</li></ul>'),
      Attachments: [{ FileId: 9001, FileName: 'notes.pdf', Size: 2286 }, { FileId: 9002, FileName: 'template a2.docx', Size: 36653 }],
      LinkAttachments: [{ LinkId: 3, LinkName: 'Doc', Href: `https://docs.google.com/document/d/${DOC}/edit` }],
      Assessment: { ScoreDenominator: 20, Rubrics: [rubric] }, Availability: { StartDate: at(-100), EndDate: at(90) },
    },
    { ...assignments[0], Id: 502, Name: 'Hidden one', IsHidden: true, DueDate: at(20) },
    { ...assignments[0], Id: 503, Name: 'Group Poster', DropboxType: 1, DueDate: null, GradeItemId: null, CustomInstructions: rich('') },
    { ...assignments[0], Id: 504, Name: 'Old essay', DueDate: at(-50), GradeItemId: 78 },
  );
  const submissions = json('submissions.json');
  const news = json('announcements.json');
  news.push(
    { ...news[0], Id: 601, Title: 'Heat Lab tips', CreatedDate: at(-30), StartDate: at(-30), Body: rich('Use Celsius in the Heat Lab. Unit 3 test is Friday.', '<p>Use <em>Celsius</em> in the Heat Lab.<br>Unit 3 test is Friday.</p>'), Attachments: [{ FileId: 777, FileName: 'tips.txt', Size: 1536 }] },
    { ...news[0], Id: 602, Title: 'Not out yet', CreatedDate: at(-10), StartDate: at(40) },
    { ...news[0], Id: 603, Title: 'Draft', IsPublished: false, CreatedDate: at(-5) },
  );
  const topic = (TopicId, Title, Url, extra = {}) => ({ TopicId, Title, Url, TypeIdentifier: 'File', LastModifiedDate: at(-20), Unread: false, Description: null, ...extra });
  const toc = { Modules: [
    {
      ModuleId: 10, Title: 'Unit 3: Heat', Description: rich('', '<p>Learn about <b>heat</b> &amp; work</p>'), LastModifiedDate: at(-200),
      Topics: [
        topic(11, 'Lab notes', '/content/enforced/68929-X/notes.pdf', { ActivityType: 1 }),
        topic(12, 'Slides', '/content/enforced/68929-X/lec.pptx', { ActivityType: 1, Unread: true, Description: rich('Lecture slides') }),
        topic(13, 'Reading', '/content/enforced/68929-X/page.html', { ActivityType: 1, LastModifiedDate: at(-300) }),
        topic(14, 'Khan video', 'https://www.youtube.com/watch?v=abc', { ActivityType: 2, TypeIdentifier: 'Link' }),
        topic(15, 'Hand in: Heat Lab – Report', '/d2l/lms/dropbox/user/folder_submit_files.d2l?ou=68929&db=501', { ActivityType: 3, ToolItemId: 501 }),
        topic(16, 'Heat quiz', '/d2l/lms/quizzing/user/quiz_summary.d2l?qi=44&ou=68929', { ActivityType: 4, ToolItemId: 44 }),
        topic(17, 'Interactive', '/content/enforced/68929-X/scorm/index.html?scorm=1', { ActivityType: 21 }),
        topic(18, 'Drive doc', `https://docs.google.com/document/d/${DOC}/edit`, { ActivityType: 2, TypeIdentifier: 'Link' }),
        topic(19, 'Hidden', '/content/enforced/68929-X/x.pdf', { IsHidden: true }),
      ],
      Modules: [{
        ModuleId: 20, Title: 'Unit 3 Worksheets', Description: null, Topics: [
          topic(21, 'Worksheet A2', '/content/enforced/68929-X/a2.docx', { ActivityType: 1, StartDateTime: at(-40), EndDateTime: at(400) }),
          topic(22, 'Marks', '/content/enforced/68929-X/g.xlsx', { ActivityType: 1 }),
          topic(23, 'Broken', '/content/enforced/68929-X/missing.pdf', { ActivityType: 1, IsBroken: true }),
          topic(24, 'Huge', '/content/enforced/68929-X/huge.mp4', { ActivityType: 1 }),
          topic(25, 'Too big', '/content/enforced/68929-X/big.pdf', { ActivityType: 1 }),
          topic(26, 'Old text', '/content/enforced/68929-X/latin.txt', { ActivityType: 1 }),
          topic(27, 'Forum', '/d2l/le/68929/discussions/topics/8/View', { ActivityType: 5 }),
          topic(28, 'Tool', '/d2l/lti/launch', { ActivityType: 7 }),
        ], Modules: [],
      }],
    },
    { ModuleId: 30, Title: 'Unit 30', Topics: [], Modules: [] },
    { ModuleId: 31, Title: 'Heat extras', Topics: [topic(32, 'Storyline', '/content/enforced/68929-X/story/index.html?scorm=1', { ActivityType: 21 })], Modules: [] },
  ] };
  const quiz = {
    QuizId: 44, Name: 'Heat quiz', IsActive: true, StartDate: at(-5), EndDate: at(80), DueDate: at(75), GradeItemId: 79,
    Instructions: { Text: rich('Closed book'), IsDisplayed: true }, Description: { Text: rich('', '<p>Chapters 1&ndash;4</p>'), IsDisplayed: true },
    AttemptsAllowed: { IsUnlimited: false, NumberOfAttemptsAllowed: 2 }, SubmissionTimeLimit: { IsEnforced: true, TimeLimitValue: 45 }, Password: 'secret',
  };
  const grades = json('grades.json');
  grades.push({ ...grades[0], GradeObjectIdentifier: '77', GradeObjectName: 'Heat Lab – Report', PointsNumerator: 17.25, PointsDenominator: 20, WeightedNumerator: 8.625, WeightedDenominator: 10, DisplayedGrade: '86.25 %', LastModified: at(-15), Comments: rich('', '<p>Nice <i>graphs</i></p>') });
  const calendar = json('calendar.json').Objects;
  const event = { ...calendar[0], CalendarEventId: 700, Title: 'Heat Lab – Report - Due', StartDateTime: at(60), EndDateTime: at(60), AssociatedEntity: { AssociatedEntityType: 'D2L.LE.Dropbox.Dropbox', AssociatedEntityId: 501, Link: '' } };
  calendar.push(event, { ...event, CalendarEventId: 701, Title: 'Heat quiz - Availability Ends', EndDateTime: at(80), StartDateTime: at(80), AssociatedEntity: { AssociatedEntityType: 'D2L.LE.Quizzing.Quiz', AssociatedEntityId: 44, Link: '' } });
  const enrollments = json('enrollments.json').Items;
  const base = enrollments.find((e) => e.OrgUnit.Id === C);
  base.Access = { ...base.Access, StartDate: at(-900), EndDate: at(900), LastAccessed: at(-2) };
  enrollments.push(
    { ...base, OrgUnit: { ...base.OrgUnit, Id: C2, Name: 'Physics 11 – Section B', Code: 'SPH3U-02' } },
    { ...base, OrgUnit: { ...base.OrgUnit, Id: 70002, Name: 'Physics 12', Code: 'SPH4U-01' }, Access: { ...base.Access, EndDate: at(-600) } },
  );
  const post = (PostId, ParentPostId, Subject, text, hours, extra = {}) => ({ PostId, ThreadId: 1, ParentPostId, Subject, Message: rich(text), PostingUserDisplayName: 'Sam P', DatePosted: at(hours), IsDeleted: false, AttachmentCount: 0, ...extra });
  return {
    assignments, submissions, news, toc, quiz, grades, calendar, enrollments, rubric, at,
    attempts: [{ AttemptId: 1, AttemptNumber: 1, Started: at(-4), Completed: at(-3), Score: 7.5, IsGraded: true, Feedback: rich('Good') }],
    gradeObjects: [
      { Id: 77, Name: 'Heat Lab – Report', CategoryId: 1, Weight: 40, MaxPoints: 20, GradeType: 'Numeric' },
      { Id: 78, Name: 'Old essay', CategoryId: 1, Weight: 60, MaxPoints: 10, GradeType: 'Numeric' },
      { Id: 79, Name: 'Heat quiz', CategoryId: null, Weight: 12.5, MaxPoints: 10, GradeType: 'Numeric', IsBonus: true },
      { Id: 56659, Name: 'Weekly Report', CategoryId: 2, Weight: 100, MaxPoints: 10, ExcludeFromFinalGradeCalculation: true },
    ],
    categories: [{ Id: 1, Name: 'Labs', Weight: 33.3, MaxPoints: 100 }, { Id: 2, Name: 'Reports', Weight: 20, MaxPoints: 100, ExcludeFromFinalGrade: true }],
    forums: [{ ForumId: 7, Name: 'Questions', Description: rich('Ask here') }, { ForumId: 9, Name: 'Hidden', IsHidden: true }],
    topics: [{ TopicId: 8, ForumId: 7, Name: 'Heat Lab questions', Description: rich('', '<b>Labs</b>'), EndDate: at(200), IsLocked: false }],
    posts: [
      post(1, null, 'Units for the Heat Lab?', 'Kelvin or Celsius?', -28), post(2, 1, 'Re: Units', 'Celsius,\nplease.', -27, { PostingUserDisplayName: 'Prof' }),
      post(3, 2, 'Re: Re: Units', 'Thanks!', -26, { IsAnonymous: true, AttachmentCount: 1 }), post(4, null, 'gone', '', -20, { IsDeleted: true }),
    ],
    checklists: [{ ChecklistId: 3, Name: 'Lab prep', Description: rich('Do first') }],
    checklistCategories: [{ CategoryId: 4, Name: 'Before', Description: rich('') }],
    checklistItems: [{ ChecklistItemId: 5, Name: 'Goggles', Description: rich('Wear them'), DueDate: at(50) }, { ChecklistItemId: 6, Name: 'Notes', DueDate: null }],
    members: [
      { Identifier: '1', DisplayName: 'Ana Q', Email: 'ana@school.test', RoleId: 101, ClasslistRoleDisplayName: 'Student', IsOnline: false },
      { Identifier: '2', DisplayName: 'Pat Prof', Email: 'prof@school.test', RoleId: 109, ClasslistRoleDisplayName: 'Instructor' },
    ],
  };
}

const PAGE_HTML = `<html><head><title>Reading</title><style>x{}</style></head><body><h1>Heat &amp; Work</h1><p>First law: <b>&Delta;U = Q &minus; W</b></p>
<table><tr><th>Sym</th><th>Meaning</th></tr><tr><td>Q</td><td>heat</td></tr></table><ol><li>a</li><li>b</li></ol>
<p>See <a href="https://docs.google.com/document/d/${DOC}/edit?a=1&amp;b=2">the doc</a>.</p><script>no()</script></body></html>`;
const provide = (kind, value) => `window.globalProvideData('${kind}', '${JSON.stringify(value).replace(/\\/g, '\\\\').replace(/'/g, "\\'")}');`;

const CONTACTS = [['Kristy Miller', 'kmiller@school.test', '118331847715478346685'], ['Kristy Miller', 'kmiller@cloud.school.test', '118331847715478346685'], ['Amy Miller', 'amiller@school.test', '114055642811366622650']];
const contactAnswer = (query) => JSON.stringify([CONTACTS.filter(([name, email]) => (name + email).toLowerCase().includes(query.toLowerCase())).map(([name, email, id]) =>
  [[[[[[['https://lh3.googleusercontent.com/a/x', 1], [name, name.split(' ')[0], '', 1], null, 1], [email, null, [1]], null, null, [[id], [null, 'x']]], ['S2dQ=']]]]])]);

export function startSchool({ key, cert, now }) {
  const d = data(now);
  /** What was changed "at the school": hand-ins, drafts and sent mail. */
  const writes = [];
  /** How often the Microsoft sign-in was started, to see that a refused password isn't retried. */
  const signIns = { count: 0 };
  const mail = [
    { id: 'aaaaaaaaaaaaaaa1', folder: 'inbox', from: 'prof@school.test', to: 'student@school.test', subject: 'Lab groups', body: 'Hi,\nGroups are posted.\nCelsius only.', date: 'Mon, Dec 1, 2025, 9:00 AM', unread: true, files: [['notes.pdf', '0.1']] },
    { id: 'aaaaaaaaaaaaaaa2', folder: 'inbox', from: 'office@school.test', to: 'student@school.test', subject: 'Bus "B" & fees', body: 'Pay by Friday', date: 'Tue, Dec 2, 2025, 8:00 AM', files: [] },
    { id: 'aaaaaaaaaaaaaaa3', folder: 'sent', from: 'student@school.test', to: 'prof@school.test', subject: 'Question', body: 'Is it due?', date: 'Tue, Dec 2, 2025, 8:30 AM', files: [] },
    { id: 'aaaaaaaaaaaaaaa4', folder: 'drafts', from: 'student@school.test', to: 'prof@school.test', subject: 'Unfinished', body: 'Dear', date: 'Wed, Dec 3, 2025, 8:30 AM', files: [] },
  ];

  const files = { 'notes.pdf': file('notes.pdf'), 'lec.pptx': file('lec.pptx'), 'a2.docx': file('a2.docx'), 'g.xlsx': file('g.xlsx'), 'page.html': Buffer.from(PAGE_HTML), 'latin.txt': Buffer.from('caf\xe9 \x96 r\xe9sum\xe9\r\nline 2', 'latin1'), 'tips.txt': Buffer.from('Use Celsius.\n\nBring goggles.') };

  function api(path, query, req, body) {
    const p = path.replace(/^\/d2l\/api\/l[ep]\/[^/]+/, '');
    if (p === '/users/whoami') return { Identifier: '45760', FirstName: 'Test', LastName: 'Student', UniqueName: 'student' };
    if (p === '/enrollments/myenrollments/') {
      // Two pages, to exercise paging.
      return query.get('bookmark') ? { PagingInfo: { Bookmark: '', HasMoreItems: false }, Items: d.enrollments.slice(3) } : { PagingInfo: { Bookmark: '3', HasMoreItems: true }, Items: d.enrollments.slice(0, 3) };
    }
    let m = /^\/courses\/(\d+)$/.exec(p);
    if (m) return Number(m[1]) === C2 ? 403 : { Identifier: m[1], Name: 'x', Code: 'y', StartDate: d.at(-900), EndDate: d.at(900), IsActive: true, Semester: { Identifier: 5, Name: 'Fall', Code: 'F' } };
    m = /^\/(\d+)(\/.*)$/.exec(p);
    if (!m) return 404;
    const course = Number(m[1]);
    const r = m[2];
    if (course === C2) return r === '/content/toc' ? { Modules: [] } : r === '/news/' || r === '/dropbox/folders/' ? [] : 403;
    if (course !== C) return 404;
    const page = (items) => ({ Next: null, Objects: items });
    const get = {
      '/dropbox/folders/': d.assignments, '/news/': d.news, '/content/toc': d.toc, '/quizzes/': page([d.quiz]), '/quizzes/44': d.quiz, '/quizzes/44/attempts/': page(d.attempts),
      '/grades/values/myGradeValues/': d.grades, '/grades/': d.gradeObjects, '/grades/categories/': d.categories, '/grades/final/values/myGradeValue': { ...d.grades[0], GradeObjectName: 'Final', PointsNumerator: 82.5, PointsDenominator: 100, DisplayedGrade: '82.5 %' },
      '/discussions/forums/': d.forums, '/discussions/forums/7/topics/': d.topics, '/discussions/forums/7/topics/8/posts/': d.posts,
      '/checklists/': page(d.checklists), '/checklists/3/categories/': page(d.checklistCategories), '/checklists/3/categories/4/items/': page(d.checklistItems),
      '/overview': { Description: rich('', '<h2>Welcome</h2><p>Read the syllabus.</p>'), HasAttachment: true }, '/updates/myUpdates': { UnreadDiscussions: 2, UnattemptedQuizzes: 1, UnreadAssignmentFeedback: 0 },
      '/calendar/events/myEvents/': page(d.calendar), '/classlist/paged/': page(d.members), '/rubrics': [d.rubric],
    };
    if (req.method === 'GET' && r in get) return get[r];
    m = /^\/dropbox\/folders\/(\d+)$/.exec(r);
    if (m) return d.assignments.find((a) => a.Id === Number(m[1])) ?? 404;
    m = /^\/dropbox\/folders\/(\d+)\/submissions\/$/.exec(r);
    if (m) return m[1] === '504' ? 403 : m[1] === '501' || m[1] === '37839' ? d.submissions : [];
    m = /^\/dropbox\/folders\/(\d+)\/submissions\/mysubmissions\/$/.exec(r);
    if (m && req.method === 'POST') {
      const boundary = /boundary=([^;]+)/.exec(req.headers['content-type'])?.[1].replace(/"/g, '');
      writes.push({ submit: m[1], type: req.headers['content-type'].replaceAll(boundary, 'B'), body: body.toString('latin1').replaceAll(boundary, 'B') });
      return m[1] === '503' ? 403 : null;
    }
    m = /^\/content\/topics\/(\d+)$/.exec(r);
    const topics = [...d.toc.Modules[0].Topics, ...d.toc.Modules[0].Modules[0].Topics, ...d.toc.Modules[2].Topics];
    if (m) return topics.find((t) => t.TopicId === Number(m[1])) ?? 404;
    m = /^\/content\/topics\/(\d+)\/file$/.exec(r);
    if (m) {
      const url = topics.find((t) => t.TopicId === Number(m[1]))?.Url ?? '';
      const name = url.split('/').pop().split('?')[0];
      if (name === 'big.pdf') return { big: true };
      return files[name] && url.startsWith('/content/') ? { name } : 404;
    }
    if (/\/attachments\/9001$/.test(r) || /\/files\/3604000$/.test(r) || /\/feedback\/user\/45760\/attachments\/3605100$/.test(r) || r === '/overview/attachment') return { name: 'notes.pdf' };
    if (/\/attachments\/9002$/.test(r) || /\/submissions\/\d+\/files\/\d+$/.test(r)) return { name: 'a2.docx' };
    if (r === '/news/601/attachments/777') return { name: 'tips.txt' };
    return 404;
  }

  function mailPage(url) {
    const compose = url.searchParams.get('view') === 'cm';
    const state = { mail: compose ? [] : mail, compose: compose && { to: ['to', 'cc', 'bcc'].flatMap((k) => (url.searchParams.get(k) ?? '').split(',').filter(Boolean)), subject: url.searchParams.get('su') } };
    return `<!doctype html><title>Gmail</title><body><script>const state = ${JSON.stringify(state).replace(/</g, '\\u003c')};
const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/"/g, '&quot;');
const save = (kind, extra) => fetch('/sync/u/0/i/s?hl=en&c=1', { method: 'POST', body: JSON.stringify({ kind, ...extra }) });
const editor = (to, subject, extra) => '<form onsubmit="return false" class="M9"><input name="to" value="' + esc(to.join(', ')) + '">' + to.map((a) => '<span email="' + esc(a) + '">' + esc(a) + '</span>').join('') +
  (subject === null ? '' : '<input name="subjectbox" value="' + esc(subject) + '">') + '<div g_editable="true" role="textbox" contenteditable="true" style="min-height:60px;width:300px">' + (extra || '') +
  '</div><input type="file" name="Filedata" multiple style="display:none"><div id="files"></div><div role="button" class="aoO" style="width:60px">Send</div></form>';
function wire(message) {
  const body = document.querySelector('[g_editable]'); const input = document.querySelector('[name=Filedata]'); let timer; const attached = [];
  body.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(() => save('draft', { ...message, body: body.innerText, files: attached }), 300); });
  input.addEventListener('change', async () => { for (const f of input.files) attached.push([f.name, f.size, await f.text().then((t) => t.length)]); document.querySelector('#files').textContent = attached.map((f) => f[0]).join(' '); });
  document.querySelector('.aoO').addEventListener('click', async () => { clearTimeout(timer); const text = body.innerText; document.querySelector('form').outerHTML = '<span id="link_undo">Undo</span>'; await save('send', { ...message, body: text, files: attached }); setTimeout(() => document.querySelector('#link_undo').remove(), 1500); });
}
function show() {
  const hash = decodeURIComponent(location.hash.slice(1));
  if (state.compose) { document.body.innerHTML = editor(state.compose.to, state.compose.subject, '<br>-- <br>Sig'); wire(state.compose); return; }
  if (hash.startsWith('search/')) {
    let query = hash.slice(7).replace(/\\/p\\d+$/, '').trim(); const phrase = /subject:"([^"]*)"/.exec(query)?.[1];
    const folder = /in:(\\w+)/.exec(query)?.[1]; const to = /to:(\\S+)/.exec(query)?.[1];
    const words = query.replace(/subject:"[^"]*"/, '').split(/\\s+/).filter((w) => w && !w.includes(':'));
    const rows = state.mail.filter((m) => (!folder || folder === m.folder || folder === 'anywhere') && (!phrase || m.subject === phrase) && (!to || m.to === to) && words.every((w) => (m.subject + m.body).toLowerCase().includes(w.toLowerCase())));
    document.body.innerHTML = '<input value="' + esc(query) + '"><div role="main">' + (rows.length ? '<table>' + rows.map((m) => '<tr class="zA ' + (m.unread ? 'zE' : 'yO') + '"><td class="yW"><span email="' + esc(m.from) + '">' + esc(m.from) + '</span></td><td><span class="bog" data-legacy-thread-id="' + m.id + '">' + esc(m.subject) + '</span><span class="y2"> - ' + esc(m.body) + '</span></td><td class="xW"><span title="' + m.date + '">d</span></td></tr>').join('') + '</table>' : '<table><tr><td class="TC">No messages matched</td></tr></table>') + '</div><div class="amD T-I-Js-Gs" aria-disabled="true">next</div>';
    return;
  }
  const m = state.mail.find((m) => hash === 'all/' + m.id);
  document.body.innerHTML = !m ? '<div role="main">Nothing</div>' : '<div role="main"><h2 class="hP">' + esc(m.subject) + '</h2><div class="adn"><div data-legacy-message-id="' + m.id + '"><span class="gD" email="' + m.from + '">x</span><span class="g3" title="' + m.date + '">d</span><div class="a3s">' + esc(m.body).replace(/\\n/g, '<br>') + '</div><div class="aQH">' + m.files.map(([name, part]) => '<span class="aZo" download_url="application/pdf:' + name + ':https://mail.google.com/mail/u/0?ui=2&view=att&th=' + m.id + '&attid=' + part + '"><span class="aV3">' + name + '</span></span>').join('') + '</div></div><div role="button" class="aaq" aria-label="Reply">Reply</div><div id="reply"></div></div></div>';
  document.querySelector('.aaq')?.addEventListener('click', () => { document.querySelector('#reply').innerHTML = editor([m.from], null); wire({ to: [m.from], subject: m.subject, reply: m.id }); });
}
addEventListener('hashchange', show); show();</script>`;
  }

  const server = createHttps({ key, cert }, (req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const host = req.headers.host.split(':')[0];
      const url = new URL(req.url, `https://${host}`);
      const cookies = req.headers.cookie ?? '';
      const send = (status, headers = {}, body = '') => res.writeHead(status, headers).end(body);
      const page = (body, headers = {}) => send(200, { 'content-type': 'text/html; charset=utf-8', ...headers }, body);
      const go = (to, headers = {}) => send(302, { location: to, ...headers });
      const give = (name, type = typeOf(name)) => send(200, { 'content-type': type, 'content-length': files[name].length, 'content-disposition': `attachment; filename="${name}"; filename*=UTF-8''${encodeURIComponent(name)}` }, files[name]);

      if (host === 'school.test') {
        const path = url.pathname;
        if (path.startsWith('/d2l/api/')) {
          if (req.headers.authorization !== 'Bearer fake-token') return send(401, {}, 'no');
          const out = api(path, url.searchParams, req, Buffer.concat(chunks));
          if (typeof out === 'number') return send(out, { 'content-type': 'application/json' }, JSON.stringify({ Errors: [{ Message: `status ${out}` }] }));
          if (out?.big) return send(200, { 'content-type': 'application/pdf', 'content-length': 80 * 1048576 });
          if (out?.name && files[out.name]) return give(out.name);
          return send(200, { 'content-type': 'application/json' }, JSON.stringify(out));
        }
        if (path === '/d2l/lp/auth/saml/initiate-login') signIns.count++;
        if (path === '/d2l/lp/auth/saml/initiate-login') return go('https://login.microsoftonline.com/common/oauth2?to=d2l');
        if (path === '/d2l/lp/auth/saml/acs') return go('/d2l/home', { 'set-cookie': ['d2lSessionVal=abc; Path=/; Secure; HttpOnly', 'd2lSecureSessionVal=def; Path=/; Secure; HttpOnly; SameSite=None'] });
        if (path === '/d2l/login') return page('<a href="/d2l/lp/auth/saml/initiate-login?entityId=https%3A%2F%2Fsts&amp;x=1">Sign in with Microsoft</a>');
        if (!/d2lSessionVal=abc/.test(cookies)) return go('/d2l/login');
        if (path === '/d2l/home') return page(`<h1>Home</h1><script>fetch('/d2l/api/lp/1.0/users/whoami', { headers: { Authorization: 'Bearer fake-token' } })</script>`);
        if (/viewContent\/17\//.test(path)) return page('<h1>Topic</h1><iframe src="/content/enforced/68929-X/scorm/index.html" width="600" height="300"></iframe>');
        if (/viewContent\/32\//.test(path)) return page('<h1>Topic</h1><iframe src="/content/enforced/68929-X/story/index.html" width="600" height="300"></iframe>');
        if (path.endsWith('/scorm/index.html')) return page('<div id="t"><p>Screen one</p></div><button onclick="document.querySelector(\'#t\').innerHTML=\'<p>Screen two &amp; done</p>\';this.remove()">Next</button>');
        if (path.endsWith('/story/index.html')) return page('<p>Loading</p><script>window.DS = {}</script>');
        if (path.endsWith('/story/html5/data/js/data.js')) return send(200, {}, provide('data', { scenes: [{ slides: [{ title: 'Intro  slide', html5url: 'html5/data/js/s1.js' }, { title: '', html5url: 'html5/data/js/s2.js' }] }] }));
        if (path.endsWith('/s1.js')) return send(200, {}, provide('slide', { a: [{ blocks: [{ spans: [{ text: "It's " }, { text: '"hot" é' }] }] }] }));
        const name = decodeURIComponent(path.split('/').pop());
        if (path.startsWith('/content/') && name === 'big.pdf') return send(200, { 'content-type': 'application/pdf', 'content-length': 80 * 1048576 });
        if (path.startsWith('/content/') && files[name]) return give(name);
        return send(404, { 'content-type': 'text/html' }, 'Not found');
      }

      if (host === 'login.microsoftonline.com') {
        const to = url.searchParams.get('to');
        const back = to === 'd2l' ? 'https://school.test/d2l/lp/auth/saml/acs' : 'https://accounts.google.com/speedbump/samlconfirmaccount';
        if (/ESTSAUTH=1/.test(cookies)) return go(back);
        const step = url.searchParams.get('step');
        const form = (heading, fields, next) => page(`<div id="loginHeader">${heading}</div>${fields}<button type="submit" id="idSIButton9" onclick="${next}">Next</button>`);
        if (step === 'done') return go(back, { 'set-cookie': 'ESTSAUTH=1; Path=/; Secure; HttpOnly' });
        if (step === 'kmsi') return form('Stay signed in?', '<div id="KmsiDescription">Do this to reduce sign-ins</div>', `location='?to=${to}&step=done'`);
        const user = url.searchParams.get('u') ?? '';
        if (step === 'refused') return form('Enter password', '<div id="passwordError">Your account or password is incorrect.</div><input name="passwd" type="password">', '');
        if (step === 'password' && user.startsWith('phone')) return form('Verify your identity', '<div id="idDiv_SAOTCS_Proofs">Text me a code</div>', '');
        if (step === 'password') return form('Enter password', '<input name="passwd" type="password">', `location='?to=${to}&step=${user.startsWith('wrong') ? 'refused' : 'kmsi'}'`);
        return form('Sign in', '<input name="loginfmt" type="email">', `location='?to=${to}&step=password&u='+document.querySelector('input').value`);
      }

      const google = /(^|; )SID=1/.test(cookies);
      if (host === 'accounts.google.com') {
        if (url.pathname === '/speedbump/samlconfirmaccount') return page('<h1>Verify it’s you</h1><button onclick="location=\'/samlredirect\'"><span>Continue</span></button>');
        if (url.pathname === '/samlredirect') return go('https://drive.google.com/drive/my-drive', { 'set-cookie': ['SID=1; Domain=.google.com; Path=/; Secure', 'SAPISID=sap; Domain=.google.com; Path=/; Secure; Max-Age=99999'] });
        return page('<input id="identifierId" type="email"><button id="identifierNext" onclick="location=\'https://login.microsoftonline.com/common/saml2?to=google\'">Next</button>');
      }
      if (host === 'peoplestack-pa.clients6.google.com') {
        if (!google || !/^SAPISIDHASH \d+_[0-9a-f]{40}$/.test(req.headers.authorization ?? '')) return send(401);
        const asked = JSON.parse(Buffer.concat(chunks));
        return asked[1] === 'broken' ? send(500) : send(200, { 'content-type': 'application/json+protobuf' }, contactAnswer(asked[1]));
      }
      if (host.endsWith('.google.com') && !google && host !== 'clients6.google.com') return go('https://accounts.google.com/ServiceLogin?continue=' + encodeURIComponent(url.href));
      if (host === 'clients6.google.com') {
        const items = /nothing/.test(url.searchParams.get('q')) ? [] : [
          { id: DOC, title: 'Chemistry Lab', mimeType: 'application/vnd.google-apps.document', modifiedDate: '2025-11-03T10:00:00Z', ownerNames: ['Pat Prof'] },
          { id: SLIDES, title: 'Deck', mimeType: 'application/vnd.google-apps.presentation', modifiedDate: '2025-01-03T10:00:00Z', alternateLink: `https://docs.google.com/presentation/d/${SLIDES}/edit` },
          { id: PDF, title: 'Table.pdf', mimeType: 'application/pdf' },
        ];
        return send(200, { 'content-type': 'application/json', 'access-control-allow-origin': '*' }, JSON.stringify({ kind: 'drive#fileList', items }));
      }
      if (host === 'drive.google.com' || host === 'docs.google.com' || host === 'drive.usercontent.google.com') {
        const id = url.searchParams.get('id') ?? /\/d\/([^/]+)/.exec(url.pathname)?.[1];
        if (id === DENIED) return send(403, { 'content-type': 'text/html' }, 'no');
        if (id === GONE) return send(404, { 'content-type': 'text/html' }, 'no');
        if (url.pathname === '/drive/search') return page(`<script>fetch('https://clients6.google.com/drive/v2internal/files?q=' + encodeURIComponent("fullText contains '" + new URLSearchParams(location.search).get('q') + "'"))</script>${/nothing/.test(url.search) ? '' : ''}`);
        if (url.pathname === '/embeddedfolderview') return page(id === FOLDER && url.searchParams.get('id') === FOLDER ? readFileSync(new URL('drive/folderview.html', fixtures)) : `<title>Top</title><div class="flip-entry" id="entry-${FOLDER}"><a href="https://drive.google.com/drive/folders/${FOLDER}"></a><div class="flip-entry-title">Sub</div></div><div class="flip-entry" id="entry-${DENIED}"><a href="https://drive.google.com/drive/folders/${DENIED}"></a><div class="flip-entry-title">Locked</div></div>`);
        if (url.pathname === '/open') return go(id === PDF ? `https://drive.google.com/file/d/${PDF}/view` : `https://docs.google.com/document/d/${id}/edit`);
        if (url.pathname.includes('/export')) {
          const ext = url.searchParams.get('format') ?? url.pathname.split('/').pop();
          return give({ pdf: 'notes.pdf', docx: 'a2.docx', pptx: 'lec.pptx', xlsx: 'g.xlsx' }[ext]);
        }
        if (url.pathname === '/download') return url.searchParams.get('uuid') ? give('notes.pdf') : page('<form id="download-form" action="https://drive.usercontent.google.com/download" method="get"><input type="hidden" name="id" value="' + id + '"><input type="hidden" name="uuid" value="u-1"></form>');
        return page('<h1>Drive</h1>');
      }
      if (host === 'mail.google.com') {
        if (url.searchParams.get('view') === 'att') return give('notes.pdf');
        if (url.pathname.startsWith('/sync/')) {
          const m = JSON.parse(Buffer.concat(chunks));
          writes.push(m);
          const folder = m.kind === 'send' ? 'sent' : 'drafts';
          const known = mail.findIndex((x) => x.folder === 'drafts' && x.subject === m.subject && x.written);
          if (known >= 0) mail.splice(known, 1);
          mail.push({ id: 'bbbbbbbbbbbb' + String(1000 + writes.length), folder, from: 'student@school.test', to: m.to[0], subject: m.subject, body: m.body, date: 'today', files: [], written: true });
          return send(200, {}, '[]');
        }
        return page(mailPage(url));
      }
      send(502, {}, 'no such host');
    });
  });

  const proxy = createHttp((_, res) => res.writeHead(400).end());
  proxy.on('connect', (_, client, head) => {
    const through = connect(server.address().port, '127.0.0.1', () => {
      client.write('HTTP/1.1 200 OK\r\n\r\n');
      through.write(head);
      through.pipe(client).pipe(through);
    });
    through.on('error', () => client.destroy());
    client.on('error', () => through.destroy());
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => proxy.listen(0, '127.0.0.1', () => resolve({ port: proxy.address().port, writes, signIns, close: () => { server.close(); proxy.close(); server.closeAllConnections(); } }))));
}
