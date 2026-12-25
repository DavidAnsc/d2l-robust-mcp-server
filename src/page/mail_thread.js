// An open conversation: the argument is its thread id. Opens collapsed messages, one a call;
// null until everything is showing.
const main = [...document.querySelectorAll('[role=main]')].find(e => e.getClientRects().length);
if (!main || !location.hash.endsWith('/' + arguments[0])) return null;
const subject = main.querySelector('h2.hP');
if (!subject) return null;
const collapsed = [...main.querySelectorAll('.kv .gE, .kQ .gE, .adx[role=button]')].find(e => e.getClientRects().length && !e.closest('.a3s'));
if (collapsed) { collapsed.click(); return null; }
const messages = [...main.querySelectorAll('[data-legacy-message-id]')].filter(e => !e.closest('.a3s')).map(el => {
  const messageId = el.getAttribute('data-legacy-message-id');
  const root = el.closest('.adn') || el;
  const body = root.querySelector('.a3s');
  if (!body) return null;
  const files = [...root.querySelectorAll('.aQH [download_url], .aQH a[href*="attid="]')].flatMap(a => {
    if (a.closest('.a3s')) return [];
    const href = a.getAttribute('download_url')?.match(/https:\/\/.+$/)?.[0] || a.href;
    if (!href) return [];
    const u = new URL(href, location.href);
    const part = u.searchParams.get('attid');
    if (u.origin !== location.origin || u.searchParams.get('th') !== messageId || !/^[0-9.]+$/.test(part)) return [];
    return [{part, name: a.closest('.aZo')?.querySelector('.aV3')?.innerText || 'attachment-' + part}];
  });
  return {messageId, from: root.querySelector('.gD[email]')?.getAttribute('email') || '',
    date: root.querySelector('.g3')?.title || '', body: body.innerText, files};
});
return messages.length && messages.every(Boolean) ? {subject: subject.innerText, messages} : null;
