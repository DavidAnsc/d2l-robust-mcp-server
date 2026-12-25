// Whether the search for a query (second argument) is showing exactly one message with a
// subject (first argument).
const ready = [...document.querySelectorAll('input')].some(i => i.getClientRects().length && i.value.trim() === arguments[1]);
return ready && [...document.querySelectorAll('tr.zA')].filter(r => r.getClientRects().length && r.querySelector('.bog')?.innerText.trim() === arguments[0]).length === 1;
