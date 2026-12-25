// Runs inside Gmail's page, and inside Google's sharing frame embedded in it. Checks and clicks
// in one script, so a change of selection cannot happen between two WebDriver commands.
function confirmViewer(request, alreadyClicked) {
  if (!['https://mail.google.com', 'https://drive.google.com', 'https://docs.google.com'].includes(location.origin))
    return 'absent';
  const visible = (el) => el.getClientRects().length && getComputedStyle(el).visibility !== 'hidden';
  const text = (el) => el.innerText.replace(/\s+/g, ' ').trim();
  const dialogs = [...document.querySelectorAll('[role="dialog"],[role="alertdialog"],dialog')]
    .filter(el => visible(el) && !el.querySelector('input[name="subjectbox"]'));
  if (window !== window.top && !dialogs.length)
    dialogs.push(document.body);
  const dialog = dialogs.find(el => /someone needs access to/i.test(text(el)));
  if (!dialog)
    return 'absent';
  if (alreadyClicked)
    return 'waiting';
  if (!request)
    return 'review';
  const label = text(dialog).replace(/[“”]/g, '"');
  const title = 'Someone needs access to "' + request.filename.replace(/\s+/g, ' ') + '"';
  if (!label.startsWith(title) || !label.includes('Send without updating access'))
    return 'review';
  const radios = [...dialog.querySelectorAll('[role="radio"],input[type="radio"]')].filter(visible);
  const selected = radios.filter(el => el.matches(':checked,[aria-checked="true"]'));
  if (radios.length < 2 || selected.length !== 1 || selected[0] !== radios[0])
    return 'review';
  // Only inspect the first option. The organization-wide option also says Viewer.
  let option = radios[0];
  while (option && !option.contains(radios[1]) && !/^Share with people .+ Viewer$/.test(text(option)))
    option = option.parentElement;
  if (!option || option.contains(radios[1]))
    return 'review';
  const match = /^Share with people (.+) Viewer$/.exec(text(option));
  if (!match)
    return 'review';
  const addresses = [option, ...option.querySelectorAll('*')].flatMap(el => ['email', 'data-email', 'data-hovercard-id', 'title', 'aria-label'].flatMap(key => el.getAttribute(key)?.toLowerCase().match(/[\w.+-]+@[\w.-]+/g) ?? []));
  if (addresses.some(address => address !== request.recipient))
    return 'review';
  const identity = match[1];
  const matchesName = request.names.some(name => identity === name || identity === name[0]?.toUpperCase() + ' ' + name);
  if (identity.toLowerCase() !== request.recipient && !matchesName)
    return 'review';
  const buttons = [...dialog.querySelectorAll('button,[role="button"]')]
    .filter(el => visible(el) && text(el) === 'Send' && !el.matches(':disabled,[aria-disabled="true"]'));
  if (buttons.length !== 1)
    return 'review';
  buttons[0].click();
  return 'confirmed';
}
return confirmViewer(arguments[0], arguments[1]);
