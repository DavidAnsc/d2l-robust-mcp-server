// Press Reply on the message with the given id. False when a draft is open or it isn't there.
if ([...document.querySelectorAll('[g_editable=true]')].some(e => e.getClientRects().length)) return false;
const last = [...document.querySelectorAll('[data-legacy-message-id]')].find(el => el.getAttribute('data-legacy-message-id') === arguments[0]);
const button = last?.closest('.adn')?.querySelector('.aaq[role=button], [role=button][aria-label="Reply"]');
if (!button || button.closest('.a3s') || !button.getClientRects().length) return false;
button.click();
return true;
