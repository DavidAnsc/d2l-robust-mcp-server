// Gmail's search list: arguments are the query and the results page. null while it loads.
const visible = el => el.getClientRects().length > 0;
if (arguments[1] > 1 && !location.hash.endsWith('/p' + arguments[1])) return null;
if (![...document.querySelectorAll('input')].some(el => visible(el) && el.value.trim() === arguments[0])) return null;
const main = [...document.querySelectorAll('[role=main]')].find(visible);
if (!main || main.querySelector('[aria-busy=true]')) return null;
const rows = [...main.querySelectorAll('tr.zA')].filter(visible);
if (!rows.length && ![...main.querySelectorAll('td.TC, .v1')].some(visible)) return null;
const next = [...document.querySelectorAll('.amD.T-I-Js-Gs')].find(visible);
return {
  hasMore: !!next && next.getAttribute('aria-disabled') !== 'true' && !next.classList.contains('T-I-JE'),
  rows: rows.map(row => ({
    threadId: row.querySelector('[data-legacy-thread-id]')?.getAttribute('data-legacy-thread-id') || '',
    subject: row.querySelector('.bog')?.innerText.trim() || '',
    participants: [...new Set([...row.querySelectorAll('[email]')].map(e => e.getAttribute('email')))],
    snippet: row.querySelector('.y2')?.innerText.trim() || '',
    date: row.querySelector('td.xW [title]')?.title || '',
    unread: row.classList.contains('zE'),
    grouped: /\(\d+\)/.test(row.querySelector('.yW')?.innerText || '')
  }))
};
