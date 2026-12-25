// Whether the one open reply editor goes only to the address given.
const editors = [...document.querySelectorAll('[g_editable=true][contenteditable=true]')].filter(e => e.getClientRects().length);
if (editors.length !== 1) return false;
if (editors[0].closest('.a3s')) return false;
const form = editors[0].closest('.M9, .ip, form');
if (!form) return false;
const fields = [...form.querySelectorAll('input[name=to], input[name=cc], input[name=bcc]')].filter(e => e.value);
if (fields.length !== 1 || fields[0].name !== 'to') return false;
const value = fields[0].value.trim().toLowerCase();
return (value === arguments[0] || value.endsWith('<' + arguments[0] + '>')) && !/[,;]/.test(value);
