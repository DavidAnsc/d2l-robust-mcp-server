// Type lines at the top of Gmail's editor (above any signature), as if by hand: Gmail enforces
// Trusted Types, so insertHTML is refused. Gives back the text and the Drive links in it.
const [el, lines] = arguments;
el.focus();
const range = document.createRange();
range.setStart(el, 0);
range.collapse(true);
const s = window.getSelection();
s.removeAllRanges();
s.addRange(range);
lines.forEach((line, i) => {
  if (i > 0) document.execCommand('insertLineBreak');
  if (line) document.execCommand('insertText', false, line);
});
const links = [...el.querySelectorAll('a')].filter(a => a.hostname === 'drive.google.com');
return { text: el.innerText, links: links.map(a => a.innerText.trim()) };
