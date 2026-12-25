// Press Send in the one open reply editor. False when it isn't clear which that is.
const editor = [...document.querySelectorAll('[g_editable=true][contenteditable=true]')].find(e => e.getClientRects().length);
const form = editor?.closest('.M9, .ip, form');
const buttons = [...(form?.querySelectorAll('[role=button].aoO') ?? [])].filter(e => e.getClientRects().length && !e.closest('.a3s'));
if (buttons.length !== 1) return false;
buttons[0].click();
return true;
