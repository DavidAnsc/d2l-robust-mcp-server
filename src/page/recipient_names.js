// The names Gmail's compose window shows for an address.
const keys = ['email', 'data-hovercard-id', 'data-email'];
return [...document.querySelectorAll('[email],[data-hovercard-id],[data-email]')]
  .filter(el => el.getClientRects().length && !el.closest('[contenteditable=true]') &&
    keys.some(key => el.getAttribute(key)?.toLowerCase() === arguments[0]))
  .flatMap(el => [el.getAttribute('name'), el.getAttribute('data-name'), el.innerText])
  .filter(Boolean).map(name => name.split('\n')[0].trim());
