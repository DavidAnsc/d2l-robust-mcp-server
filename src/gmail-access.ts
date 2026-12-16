/** Handle Gmail's extra Send step when an uploaded attachment becomes a Drive link. */
import { sel, type BrowserPage } from './browser.js';
import type { MailMessage } from './mail-message.js';

type Decision = 'absent' | 'review' | 'confirmed' | 'waiting';

export interface AccessRequest {
  filename: string;
  recipient: string;
  names: string[];
}

/** Gmail sometimes displays just the recipient's name in the sharing dialog. */
export async function accessRequest(page: BrowserPage, message: MailMessage, files: string[]): Promise<AccessRequest | null> {
  if (files.length !== 1 || message.to.length !== 1 || message.cc.length || message.bcc.length) return null;
  const recipient = message.to[0].toLowerCase();
  const names = await page.evaluate<string[]>(`
    const keys = ['email', 'data-hovercard-id', 'data-email'];
    return [...document.querySelectorAll('[email],[data-hovercard-id],[data-email]')]
      .filter(el => el.getClientRects().length && !el.closest('[contenteditable=true]') &&
        keys.some(key => el.getAttribute(key)?.toLowerCase() === arguments[0]))
      .flatMap(el => [el.getAttribute('name'), el.getAttribute('data-name'), el.innerText])
      .filter(Boolean).map(name => name.split('\\n')[0].trim());`, recipient);
  return { filename: files[0], recipient, names };
}

// Runs inside the page, including Google's embedded sharing frame. Check and click in
// the same script so a change of selection cannot occur between WebDriver commands.
export function confirmViewer(request: AccessRequest | null, alreadyClicked: boolean): Decision {
  if (!['https://mail.google.com', 'https://drive.google.com', 'https://docs.google.com'].includes(location.origin)) return 'absent';
  const visible = (el: HTMLElement) => el.getClientRects().length && getComputedStyle(el).visibility !== 'hidden';
  const text = (el: HTMLElement) => el.innerText.replace(/\s+/g, ' ').trim();
  const dialogs = [...document.querySelectorAll<HTMLElement>('[role="dialog"],[role="alertdialog"],dialog')]
    .filter(el => visible(el) && !el.querySelector('input[name="subjectbox"]'));
  if (window !== window.top && !dialogs.length) dialogs.push(document.body);
  const dialog = dialogs.find(el => /someone needs access to/i.test(text(el)));
  if (!dialog) return 'absent';
  if (alreadyClicked) return 'waiting';
  if (!request) return 'review';
  const label = text(dialog).replace(/[“”]/g, '"');
  const title = 'Someone needs access to "' + request.filename.replace(/\s+/g, ' ') + '"';
  if (!label.startsWith(title) || !label.includes('Send without updating access')) return 'review';
  const radios = [...dialog.querySelectorAll<HTMLElement>('[role="radio"],input[type="radio"]')].filter(visible);
  const selected = radios.filter(el => el.matches(':checked,[aria-checked="true"]'));
  if (radios.length < 2 || selected.length !== 1 || selected[0] !== radios[0]) return 'review';
  // Only inspect the first option. The organization-wide option also says Viewer.
  let option: HTMLElement | null = radios[0];
  while (option && !option.contains(radios[1]) && !/^Share with people .+ Viewer$/.test(text(option))) option = option.parentElement;
  if (!option || option.contains(radios[1])) return 'review';
  const match = /^Share with people (.+) Viewer$/.exec(text(option));
  if (!match) return 'review';
  const addresses = [option, ...option.querySelectorAll<HTMLElement>('*')].flatMap(el =>
    ['email', 'data-email', 'data-hovercard-id', 'title', 'aria-label'].flatMap(key =>
      el.getAttribute(key)?.toLowerCase().match(/[\w.+-]+@[\w.-]+/g) ?? []));
  if (addresses.some(address => address !== request.recipient)) return 'review';
  const identity = match[1];
  const matchesName = request.names.some(name => identity === name || identity === name[0]?.toUpperCase() + ' ' + name);
  if (identity.toLowerCase() !== request.recipient && !matchesName) return 'review';
  const buttons = [...dialog.querySelectorAll<HTMLElement>('button,[role="button"]')]
    .filter(el => visible(el) && text(el) === 'Send' && !el.matches(':disabled,[aria-disabled="true"]'));
  if (buttons.length !== 1) return 'review';
  buttons[0].click();
  return 'confirmed';
}

export async function checkAccess(page: BrowserPage, request: AccessRequest | null, clicked: boolean): Promise<Decision> {
  const inspect = () => page.evaluate<Decision>(`return (${confirmViewer.toString()})(arguments[0], arguments[1]);`, request, clicked);
  const result = await inspect();
  if (result !== 'absent') return result;
  for (const frame of await page.find(sel('iframe[src^="https://drive.google.com/"],iframe[src^="https://docs.google.com/"],iframe[src^="https://mail.google.com/"]'))) {
    try {
      await page.driver.switchTo().frame(frame);
      const decision = await inspect();
      if (decision !== 'absent') return decision;
    } finally {
      await page.driver.switchTo().defaultContent();
    }
  }
  return 'absent';
}
