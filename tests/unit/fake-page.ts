/**
 * A stand-in for the browser page, for testing the sign-in loops without a browser.
 *
 * Each fake page lists `shows`: what is visible on it, as bits of CSS (`loginfmt`,
 * `#idSIButton9`) or text on the page ("Skip for now", "Continue"). A selector part counts
 * as visible when its CSS contains one of them, or its text pattern matches one.
 * `click` maps one of those to what clicking it does: the name of the next page, or nothing.
 */
import type { BrowserPage, Selector, SelectorPart } from '../../src/browser.js';

export interface FakeState {
  url: string;
  title?: string;
  shows?: string[];
  errors?: string[];
  click?: [string, (fields: Record<string, string>) => string | void][];
}

const parts = (s: Selector): SelectorPart[] => (Array.isArray(s) ? s : [s]);
const isHeading = (s: Selector) => parts(s).some((p) => p.css === '#loginHeader');
const isError = (s: Selector) => parts(s).some((p) => p.css === '#passwordError');
const fieldName = (s: Selector) => (parts(s).some((p) => /passwd|password/i.test(p.css)) ? 'password' : 'email');

export class FakePage {
  current: string;
  fields: Record<string, string> = {};
  /** Every click, as "page: what", to check what the loop did. */
  log: string[] = [];

  constructor(private states: Record<string, FakeState>, start: string) {
    this.current = start;
  }

  get state(): FakeState {
    return this.states[this.current];
  }

  /** What on this page the selector matches. */
  private matches(selector: Selector): string[] {
    return (this.state.shows ?? []).filter((shown) =>
      parts(selector).some((p) => (p.text ? p.text.test(shown) : p.css.includes(shown)))
    );
  }

  async isVisible(selector: Selector): Promise<boolean> {
    if (isHeading(selector)) return !!this.state.title;
    return this.matches(selector).length > 0;
  }

  async click(selector: Selector): Promise<void> {
    const shown = this.matches(selector);
    if (!shown.length) throw new Error('Nothing to click on the page.');
    const rule = (this.state.click ?? []).find(([k]) => shown.includes(k));
    this.log.push(`${this.current}: ${rule ? rule[0] : shown[0]}`);
    const next = rule?.[1](this.fields);
    if (next) {
      if (!this.states[next]) throw new Error(`fake page: no page "${next}"`);
      this.current = next;
      this.fields = {};
    }
  }

  async fill(selector: Selector, value: string): Promise<void> {
    this.fields[fieldName(selector)] = value;
  }

  async value(selector: Selector): Promise<string> {
    return this.fields[fieldName(selector)] ?? '';
  }

  async texts(selector: Selector): Promise<string[]> {
    if (isError(selector)) return this.state.errors ?? [];
    if (isHeading(selector)) return this.state.title ? [this.state.title] : [];
    return [];
  }

  async url(): Promise<string> {
    return this.state.url;
  }
  async content(): Promise<string> {
    return '';
  }
  async goto(url: string): Promise<void> {
    throw new Error(`fake page: unexpected goto ${url}`);
  }
  async wait(): Promise<void> {
    await new Promise((r) => setTimeout(r, 5));
  }
  async waitForLoad(): Promise<void> {}
  async close(): Promise<void> {}

  asPage(): BrowserPage {
    return this as unknown as BrowserPage;
  }
}
