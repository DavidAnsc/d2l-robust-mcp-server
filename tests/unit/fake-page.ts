/**
 * A stand-in for a browser page, for testing the sign-in loops without a browser.
 *
 * Each fake page lists `shows`: bits of selector text. A selector counts as visible when it
 * contains one of them, so `shows: ['loginfmt']` makes Microsoft's email box visible.
 * `buttons` are button labels (for locators filtered by text). `click` maps a bit of
 * selector text (or a button label) to what happens: the name of the next page, or nothing.
 */
import type { Page } from 'playwright';

export interface FakeState {
  url: string;
  title?: string;
  shows?: string[];
  buttons?: string[];
  errors?: string[];
  click?: [string, (fields: Record<string, string>) => string | void][];
}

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

  private go(next: string | void) {
    if (!next) return;
    if (!this.states[next]) throw new Error(`fake page: no page "${next}"`);
    this.current = next;
    this.fields = {};
  }

  private shown(selector: string): boolean {
    return (this.state.shows ?? []).some((s) => selector.includes(s));
  }

  private press(key: string) {
    const rule = (this.state.click ?? []).find(([k]) => key.includes(k));
    this.log.push(`${this.current}: ${rule ? rule[0] : key}`);
    if (rule) this.go(rule[1](this.fields));
  }

  private fieldName(selector: string): string {
    return /passwd/i.test(selector) ? 'password' : 'email';
  }

  locator(selector: string, label?: RegExp): FakeLocator {
    return new FakeLocator(this, selector, label);
  }

  /** Used by FakeLocator. */
  _visible(selector: string, label?: RegExp): boolean {
    if (label) return selector.includes('button') && (this.state.buttons ?? []).some((b) => label.test(b));
    if (/#loginHeader|h1/.test(selector) && this.state.title) return true;
    return this.shown(selector);
  }
  _click(selector: string, label?: RegExp) {
    const button = label && (this.state.buttons ?? []).find((b) => label.test(b));
    this.press(button ?? selector);
  }
  _texts(selector: string): string[] {
    if (/#passwordError|\[role="alert"\]/.test(selector)) return this.state.errors ?? [];
    if (/#loginHeader|h1/.test(selector)) return this.state.title ? [this.state.title] : [];
    return [];
  }
  _fill(selector: string, value: string) {
    this.fields[this.fieldName(selector)] = value;
  }
  _value(selector: string): string {
    return this.fields[this.fieldName(selector)] ?? '';
  }

  url(): string {
    return this.state.url;
  }
  async content(): Promise<string> {
    return '';
  }
  async goto(url: string): Promise<void> {
    throw new Error(`fake page: unexpected goto ${url}`);
  }
  async waitForTimeout(): Promise<void> {
    await new Promise((r) => setTimeout(r, 5));
  }
  async waitForLoadState(): Promise<void> {}

  asPage(): Page {
    return this as unknown as Page;
  }
}

class FakeLocator {
  private alt?: FakeLocator;
  constructor(private page: FakePage, private selector: string, private label?: RegExp) {}

  first(): FakeLocator {
    return this;
  }
  filter(opts: { hasText: RegExp }): FakeLocator {
    return new FakeLocator(this.page, this.selector, opts.hasText);
  }
  or(other: FakeLocator): FakeLocator {
    const l = new FakeLocator(this.page, this.selector, this.label);
    l.alt = other;
    return l;
  }
  private own(): boolean {
    return this.page._visible(this.selector, this.label);
  }
  async isVisible(): Promise<boolean> {
    return this.own() || (this.alt ? await this.alt.isVisible() : false);
  }
  async click(): Promise<void> {
    if (!this.own() && this.alt) return this.alt.click();
    this.page._click(this.selector, this.label);
  }
  async fill(value: string): Promise<void> {
    this.page._fill(this.selector, value);
  }
  async inputValue(): Promise<string> {
    return this.page._value(this.selector);
  }
  async allInnerTexts(): Promise<string[]> {
    return this.page._texts(this.selector);
  }
  async innerText(): Promise<string> {
    const t = this.page._texts(this.selector)[0];
    if (t === undefined) throw new Error('not found');
    return t;
  }
}
