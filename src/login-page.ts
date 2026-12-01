/**
 * Getting past a Brightspace login page without a person.
 *
 *  1. The school's single-sign-on button, if it has one (a still-valid SSO session then
 *     redirects straight back).
 *  2. With D2L_USERNAME and D2L_PASSWORD (or D2L_PASSWORD_FILE) set: follow the page's
 *     Microsoft sign-in link (Brightspace's `saml/initiate-login`), fill in Microsoft's
 *     email and password pages, answer "Stay signed in?", and come back to D2L.
 *
 * It stops, with a message, at anything it can't do: a wrong password, two-step
 * verification, or a page it doesn't recognise. A rejected password is not tried again in
 * the same process, so repeated tool calls can't lock the account.
 */
import type { Page } from 'playwright';
import { createHash } from 'crypto';
import { d2lBaseUrl, LoginCredentials } from './config.js';
import { GoogleSignInNeededError, markGoogleSignedOut, markSessionExpired, SessionExpiredError } from './session.js';

const SSO_BUTTON = 'button.d2l-button-sso-1, button:has-text("Student & Staff Login")';
const SAML_LINK = /\/d2l\/lp\/auth\/saml\/initiate-login\?entityId=[^"'<>\s]+/;

// Microsoft sign-in page (login.microsoftonline.com). Old and new page designs both covered.
const MS = {
  email: 'input[name="loginfmt"]:visible',
  password: 'input[name="passwd"]:visible, input[type="password"]:visible',
  submit: '#idSIButton9:visible, button[type="submit"]:visible, input[type="submit"]:visible',
  error: '#usernameError:visible, #passwordError:visible, #errorText:visible, [role="alert"]:visible',
  /** "Stay signed in?" */
  staySignedIn: '#KmsiDescription:visible, :text-matches("Stay signed in\\?", "i"):visible',
  /** Two-step verification, or a prompt to set it up. */
  twoStep:
    'input[name="otc"]:visible, #idDiv_SAOTCS_Proofs:visible, #idRichContext_DisplaySign:visible, ' +
    ':text-matches("Approve sign.in request|Enter code|Verify your identity|More information required", "i"):visible',
  /**
   * Prompts that can be put off: "Sign in faster with a passkey", "Let's keep your account
   * secure", security-info reminders. Microsoft shows these more and more between the password
   * and "Stay signed in?".
   */
  skip:
    '#btnAskLater:visible, ' +
    ':is(a, button, input[type="button"], [role="button"]):text-matches("^\\s*(Skip for now|Skip setup|Ask later|Not now|Maybe later|Remind me later)", "i"):visible',
  /** When Microsoft offers a phone approval or emailed code first, the way back to the password. */
  usePassword:
    '#idA_PWD_SwitchToPassword:visible, ' +
    ':is(a, button, [role="button"], [role="link"]):text-matches("^\\s*Use (your|my|a) password", "i"):visible',
  otherWays:
    '#idA_PWD_SwitchToCredPicker:visible, #signInAnotherWay:visible, ' +
    ':is(a, button, [role="button"], [role="link"]):text-matches("^\\s*(Other ways to sign in|Sign in another way|Sign-in options)", "i"):visible',
  /** The page's title, to say in a message where sign-in got stuck. */
  heading: '#loginHeader:visible, [data-testid="title"]:visible, [role="heading"]:visible, h1:visible',
};

export function isLoginPage(url: string): boolean {
  return url.includes('login') || url.includes('microsoftonline') || url.includes('sso') || url.includes('adfs');
}

export function isMicrosoftLogin(url: string): boolean {
  return /^https:\/\/login\.(microsoftonline|microsoft|live)\.com\//.test(url);
}

/** The login was turned down: wrong credentials, or a step a program can't do. */
export class AutoLoginError extends SessionExpiredError {
  constructor(message: string) {
    super(message);
    this.name = 'AutoLoginError';
  }
}

let rejected: string | null = null;
const fingerprint = (c: LoginCredentials) => createHash('sha256').update(`${c.username}\0${c.password}`).digest('hex');

/** For tests. */
export function resetRejectedCredentials(): void {
  rejected = null;
}

/** Which sign-in is under way: D2L's, or the school Google account's (for Drive). */
export type Service = 'd2l' | 'google';

function fail(message: string, service: Service = 'd2l'): never {
  if (service === 'google') {
    markGoogleSignedOut();
    throw new GoogleSignInNeededError(message);
  }
  markSessionExpired();
  throw new AutoLoginError(message);
}

/** The Microsoft sign-in link on a D2L login page, as an absolute URL, or null. */
export function findSamlLink(html: string, base: string = d2lBaseUrl()): string | null {
  // The link sits inside an HTML-encoded attribute (sometimes encoded twice): decode fully first.
  let text = html;
  for (let i = 0; i < 3; i++) {
    text = text.replace(/&amp;/g, '&').replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>');
  }
  const m = SAML_LINK.exec(text);
  return m ? new URL(m[0], base).toString() : null;
}

/**
 * On a login page, press the school's single-sign-on button if there is one. Returns
 * whether we left the login page.
 */
export async function trySsoLogin(page: Page, timeoutMs: number): Promise<boolean> {
  try {
    const button = page.locator(SSO_BUTTON);
    if (!(await button.isVisible())) return false;
    await button.click();
    await page.waitForURL((url) => !isLoginPage(url.toString()), { timeout: timeoutMs });
    return true;
  } catch {
    return false;
  }
}

/** The error Microsoft shows under a field (wrong email or password), or ''. */
async function errorText(page: Page): Promise<string> {
  const texts = await page.locator(MS.error).allInnerTexts().catch(() => [] as string[]);
  // The same message often sits in two elements (the field's error and an alert): say it once.
  return [...new Set(texts.map((t) => t.trim()).filter(Boolean))].join(' ');
}

/**
 * Type into a field and press the page's submit button. Microsoft's page can still be
 * setting itself up and clear a value typed too early, so wait for it, and check the value
 * stuck before submitting.
 */
async function fillAndSubmit(page: Page, selector: string, value: string, submit = MS.submit, service: Service = 'd2l'): Promise<void> {
  await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => undefined);
  const field = page.locator(selector).first();
  for (let attempt = 0; attempt < 5; attempt++) {
    await field.fill(value);
    await page.waitForTimeout(500);
    if ((await field.inputValue().catch(() => '')) === value) {
      await page.locator(submit).first().click();
      return;
    }
  }
  fail('Could not type into the sign-in page (it kept clearing the field). Run `d2l-mcp-auth` to log in yourself.', service);
}

const visible = (page: Page, selector: string) => page.locator(selector).first().isVisible().catch(() => false);

/** The title of the page showing, e.g. "Enter password", or ''. */
async function heading(page: Page): Promise<string> {
  const text = await page.locator(MS.heading).first().innerText({ timeout: 1000 }).catch(() => '');
  return text.replace(/\s+/g, ' ').trim().slice(0, 80);
}

/**
 * Work through Microsoft's sign-in pages until we are back on D2L. Each pass looks at
 * which page is showing and does that page's one step.
 */
async function microsoftLogin(page: Page, credentials: LoginCredentials, timeoutMs: number, service: Service = 'd2l'): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  let sentEmail = 0; // when the email was sent (0: not yet)
  let resentEmail = false;
  let sentPassword = false;
  let triedOtherWays = false;
  // What happened, so a failure says where it went wrong: "Enter password", "sent password", ...
  const trail: string[] = [];
  const note = (entry: string) => {
    if (!entry || trail[trail.length - 1] === entry) return;
    trail.push(entry);
    if (process.env.D2L_DEBUG_LOGIN) console.error(`[microsoft sign-in] ${entry}`);
  };
  const where = () => (trail.length ? ` Steps: ${trail.slice(-8).join(' → ')}` : '');
  const stop = (message: string): never => fail(message + where(), service);
  const click = async (selector: string, what: string) => {
    await page.locator(selector).first().click();
    note(`clicked ${what}`);
  };
  const account = `[data-test-id=${JSON.stringify(credentials.username.toLowerCase())}]:visible, ` +
    `[data-test-id=${JSON.stringify(credentials.username)}]:visible, ` +
    `[role="button"]:has-text(${JSON.stringify(credentials.username)}):visible`;

  while (Date.now() < deadline) {
    const url = page.url();
    if (!isLoginPage(url)) return; // back on D2L
    if (!isMicrosoftLogin(url)) {
      note(pageLabel(url));
      await page.waitForTimeout(500); // a redirect in between
      continue;
    }
    const title = await heading(page);
    note(`"${title || pageLabel(url)}"`);

    const said = sentEmail || sentPassword ? await errorText(page) : '';
    if (said) {
      // Only a message about what was typed counts as a rejection. "Please enter your
      // password" with nothing sent yet is this program's own mistake, not a wrong password.
      const empty = /enter (your|a) (password|email|phone|valid)/i.test(said);
      if (!empty) rejected = fingerprint(credentials);
      stop(
        empty
          ? `Microsoft sign-in went wrong: "${said}". This is a fault in automatic login, not your password. Run \`d2l-mcp-auth\` to log in yourself.`
          : `Microsoft did not accept D2L_USERNAME / D2L_PASSWORD: "${said}". ` +
              'Fix them and restart; they will not be retried until then (to avoid locking the account).'
      );
    }

    // Which page is this? The email page also holds a password box (for browser autofill)
    // that counts as visible, and the password page can keep the email box visible too. So a
    // password box means the password page when the email box is gone, or when the title says so.
    const emailBox = await visible(page, MS.email);
    const passwordPage = (await visible(page, MS.password)) && (!emailBox || /password/i.test(title));
    const emailShown = emailBox && !passwordPage;
    if (await visible(page, MS.staySignedIn)) {
      await click(MS.submit, '"Yes"'); // keeps the Microsoft login for next time
    } else if (await visible(page, MS.skip)) {
      await click(MS.skip, '"Skip for now"');
    } else if (!sentPassword && !emailShown && (await visible(page, MS.usePassword))) {
      await click(MS.usePassword, '"Use your password"');
    } else if (!sentPassword && !emailShown && !triedOtherWays && (await visible(page, MS.twoStep)) && (await visible(page, MS.otherWays))) {
      // A phone approval offered first, before any password: ask for the password instead.
      triedOtherWays = true;
      await click(MS.otherWays, '"Other ways to sign in"');
    } else if (await visible(page, MS.twoStep)) {
      stop('Microsoft asked for two-step verification, which automatic login cannot do. Run `d2l-mcp-auth` to log in yourself.');
    } else if (emailShown && !sentEmail) {
      await fillAndSubmit(page, MS.email, credentials.username, MS.submit, service);
      sentEmail = Date.now();
      note('sent email');
    } else if (emailShown && !resentEmail && Date.now() - sentEmail > 10_000) {
      // Still on the email page with no error: the click went nowhere. Press Next once more.
      resentEmail = true;
      await click(MS.submit, '"Next" again');
    } else if (passwordPage && !sentPassword) {
      await fillAndSubmit(page, MS.password, credentials.password, MS.submit, service);
      sentPassword = true;
      note('sent password');
    } else if (await visible(page, account)) {
      await click(account, 'the account'); // "Pick an account"
    }
    await page.waitForTimeout(1000);
  }
  const now = (await heading(page)) || pageLabel(page.url());
  stop(
    `Microsoft sign-in did not finish within ${Math.round(timeoutMs / 1000)}s (stuck on "${now}" at ${new URL(page.url()).host}). ` +
      'Run `d2l-mcp-auth` to log in yourself.'
  );
}

/**
 * From a D2L login page, sign in with Microsoft using the given credentials. Returns false
 * when the page offers no Microsoft sign-in; throws AutoLoginError when sign-in fails.
 */
export async function tryMicrosoftLogin(page: Page, credentials: LoginCredentials, timeoutMs: number): Promise<boolean> {
  if (!isMicrosoftLogin(page.url())) {
    const link = findSamlLink(await page.content());
    if (!link) return false;
    if (rejected === fingerprint(credentials)) {
      fail(
        'Microsoft already rejected D2L_USERNAME / D2L_PASSWORD since this server started, so they were not ' +
          'tried again (to avoid locking the account). Fix them and restart, or run `d2l-mcp-auth`.'
      );
    }
    // Microsoft's page redirects to itself a few times while loading; let that settle.
    await page.goto(link, { waitUntil: 'networkidle' });
  }
  await microsoftLogin(page, credentials, timeoutMs);
  await page.waitForLoadState('networkidle').catch(() => undefined);
  return true;
}

/** Try every way of logging in that needs no person. Returns whether we left the login page. */
export async function tryAutoLogin(
  page: Page,
  credentials: LoginCredentials | undefined,
  timeouts: { sso: number; password: number }
): Promise<boolean> {
  if (await trySsoLogin(page, timeouts.sso)) return true;
  if (!credentials) return false;
  const ok = await tryMicrosoftLogin(page, credentials, timeouts.password);
  if (ok) console.error('D2L session had ended; signed in again as D2L_USERNAME.');
  return ok;
}

// ---------------------------------------------------------------------------------------------
// The school Google account (for Google Drive)
// ---------------------------------------------------------------------------------------------

// Google sign-in page (accounts.google.com).
const GOOGLE = {
  // The field is type="text" (id identifierId) on Google's current page, type="email" on older ones.
  email: 'input#identifierId:visible, input[name="identifier"]:visible, input[type="email"]:visible',
  password: 'input[name="Passwd"]:visible, input[type="password"]:not([aria-hidden="true"]):visible',
  next: '#identifierNext:visible, #passwordNext:visible, button:has-text("Next"):visible',
  // Only the message boxes under the email/password fields: Google's aria-live region also
  // carries transient text (e.g. while loading) that is not an error.
  error: '.o6cuMc:visible, [jsname="B34EJ"]:visible, #i0116Error:visible',
  /** Google refuses some automated browsers outright. */
  blocked: ':text-matches("browser or app may not be secure|Couldn.t sign you in", "i"):visible',
  twoStep: ':text-matches("2-Step Verification|Verify it.s you|Check your phone", "i"):visible',
  /** "Continue" / "I understand" pages shown on a first sign-in to a school account. */
};

/**
 * The Continue / I understand / Accept button on Google's confirm-only pages. Google puts the
 * word in a <span> inside the button, which `button:text-matches()` does not see, so match the
 * button's whole text instead.
 */
function speedbumpButton(page: Page) {
  return page
    .locator(':is(button, [role="button"]):visible')
    .filter({ hasText: /^\s*(Continue|I understand|Accept)\s*$/i })
    .or(page.locator('input[type="submit"]:is([value="Continue" i], [value="I understand" i], [value="Accept" i]):visible'))
    .first();
}

/** A Google page that only asks to confirm something (accounts.google.com/speedbump/...). */
export function isGoogleSpeedbump(url: string): boolean {
  return /^https:\/\/accounts\.google\.com\/(v3\/)?speedbump\//.test(url);
}

export function isGoogleLogin(url: string): boolean {
  return /^https:\/\/accounts\.google\.com\//.test(url);
}

/**
 * Signed in: on Drive or Docs itself. Other google.com pages (www.google.com/a/<school>/…,
 * accounts.google.com/samlredirect, …) are steps of the hand-over to the school's sign-in.
 */
export function isSignedInGooglePage(url: string): boolean {
  try {
    const u = new URL(url);
    return u.protocol === 'https:' && (u.hostname === 'drive.google.com' || u.hostname === 'docs.google.com') && !/ServiceLogin|\/signin/i.test(u.pathname);
  } catch {
    return false;
  }
}

/** A page's place without its query (which can hold tokens), for messages. */
export function pageLabel(url: string): string {
  try {
    const u = new URL(url);
    return `${u.hostname}${u.pathname}`;
  } catch {
    return url.slice(0, 80);
  }
}

/** Where to send a browser so Google asks it to sign in, then lands on Drive. */
export function googleSignInUrl(email?: string): string {
  const url = new URL('https://accounts.google.com/ServiceLogin');
  url.searchParams.set('continue', 'https://drive.google.com/drive/my-drive');
  url.searchParams.set('service', 'wise');
  if (email) url.searchParams.set('Email', email);
  return url.toString();
}

let rejectedGoogle: string | null = null;

/**
 * Sign the browser into the school Google account with no person: type the school email on
 * Google's page, let Google hand over to the school's Microsoft sign-in, and fill that in with
 * the same credentials (if Google asks for a password itself, it gets the same one).
 * Returns once the page is on a Google page that is not a sign-in page. Throws
 * GoogleSignInNeededError when it cannot finish (wrong password, two-step verification,
 * Google refusing the browser).
 */
export async function tryGoogleLogin(page: Page, credentials: LoginCredentials, email: string, timeoutMs: number): Promise<void> {
  const stop = (message: string): never => fail(message, 'google');
  if (rejectedGoogle === fingerprint(credentials)) {
    stop('The school sign-in already rejected these credentials since this server started, so they were not tried again (to avoid locking the account). Fix D2L_USERNAME / D2L_PASSWORD and restart.');
  }
  const deadline = Date.now() + timeoutMs;
  let sentEmail = false;
  let sentPassword = false;
  let lastError = '';
  // The pages passed through, so a failure says where it went wrong.
  const trail: string[] = [];
  const note = (url: string) => {
    const label = pageLabel(url);
    if (trail[trail.length - 1] !== label) {
      trail.push(label);
      if (process.env.D2L_DEBUG_LOGIN) console.error(`[google sign-in] ${label}`);
    }
  };
  const where = () => ` Pages: ${trail.slice(-6).join(' → ')}`;

  if (!isGoogleLogin(page.url()) && !isMicrosoftLogin(page.url())) {
    await page.goto(googleSignInUrl(email), { waitUntil: 'domcontentloaded' });
  }

  while (Date.now() < deadline) {
    const url = page.url();
    note(url);
    if (isMicrosoftLogin(url)) {
      try {
        await microsoftLogin(page, credentials, Math.max(5000, deadline - Date.now()), 'google');
      } catch (error) {
        if (error instanceof GoogleSignInNeededError && /did not accept/.test(error.message)) rejectedGoogle = fingerprint(credentials);
        throw error;
      }
      continue;
    }
    if (isSignedInGooglePage(url)) return;
    if (!isGoogleLogin(url)) {
      await page.waitForTimeout(500); // a step of the hand-over to the school's sign-in
      continue;
    }

    if (/\/signin\/rejected/.test(url) || (await visible(page, GOOGLE.blocked))) {
      markGoogleSignedOut();
      throw new GoogleSignInNeededError(
        'Google refused to sign in from this browser ("This browser or app may not be secure"). ' +
          'Sign in once with a window: run `d2l-mcp-auth --google` (it fills everything in), with D2L_BROWSER_PATH set to a real Google Chrome if needed.' + where(),
        { browserRefused: true }
      );
    }
    // Google's /speedbump/ pages only ask to confirm, e.g. samlconfirmaccount: "Verify it's
    // you ... you're signing in through your school" with a Continue button. Their title reads
    // like two-step verification but they need one click, so click before checking for that.
    if (isGoogleSpeedbump(url) && (await speedbumpButton(page).isVisible().catch(() => false))) {
      await speedbumpButton(page).click();
      note(`${pageLabel(url)} (clicked Continue)`);
      await page.waitForTimeout(1000);
      continue;
    }
    if (await visible(page, GOOGLE.twoStep)) {
      stop('Google asked for two-step verification, which automatic sign-in cannot do. Run `d2l-mcp-auth --google` to sign in yourself once.' + where());
    }
    if (sentEmail || sentPassword) {
      // An error counts only if it is still there a second later, on the same step.
      const said = (await page.locator(GOOGLE.error).allInnerTexts().catch(() => [] as string[])).map((t) => t.trim()).filter(Boolean).join(' ');
      if (said && said === lastError) {
        if (sentPassword) rejectedGoogle = fingerprint(credentials);
        stop(`Google did not accept the sign-in: "${said}". Check D2L_GOOGLE_EMAIL / D2L_USERNAME and D2L_PASSWORD.` + where());
      }
      lastError = said;
    }

    const chooser = page.locator(`[data-identifier="${email}"]`).first();
    if (await chooser.isVisible().catch(() => false)) {
      await chooser.click(); // "Choose an account"
    } else if (!sentEmail && (await visible(page, GOOGLE.email))) {
      await fillAndSubmit(page, GOOGLE.email, email, GOOGLE.next, 'google');
      sentEmail = true;
    } else if (!sentPassword && (await visible(page, GOOGLE.password))) {
      await fillAndSubmit(page, GOOGLE.password, credentials.password, GOOGLE.next, 'google');
      sentPassword = true;
    } else if (await speedbumpButton(page).isVisible().catch(() => false)) {
      await speedbumpButton(page).click();
    }
    await page.waitForTimeout(1000);
  }
  stop(`Google sign-in did not finish within ${Math.round(timeoutMs / 1000)}s.` + where());
}

/** For tests. */
export function resetRejectedGoogle(): void {
  rejectedGoogle = null;
}
