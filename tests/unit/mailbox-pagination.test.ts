/** Gmail can display the previous result rows while its requested page loads. */
import { describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({ evaluate: vi.fn(), wait: vi.fn(), click: vi.fn() }));
vi.mock('../../src/google.js', () => ({
  SIGNED_OUT: Symbol('signed out'),
  onSignInPage: () => false,
  withGoogle: async (read: (context: unknown) => Promise<unknown>) => read({
    useNormalUserAgent: async () => {},
    newPage: async () => ({
      goto: async () => {}, url: async () => 'https://mail.google.com/mail/',
      wait: mocks.wait, evaluate: mocks.evaluate, click: mocks.click,
    }),
  }),
}));
import { searchMailPage } from '../../src/mailbox.js';

describe('Gmail page loading', () => {
  it('uses native Next and rejects rows retained from page one', async () => {
    let calls: number = 0;
    mocks.evaluate.mockImplementation(async (script: string, ...args: unknown[]) => {
      calls++;
      const visible = { getClientRects: () => [1] };
      const row = {
        ...visible,
        querySelector: (selector: string) => selector === '[data-legacy-thread-id]'
          ? { getAttribute: () => calls < 3 ? 'old-thread' : 'new-thread' } : null,
        querySelectorAll: () => [],
        classList: { contains: () => false },
      };
      const main = { ...visible, querySelector: () => null, querySelectorAll: () => [row] };
      const document = {
        querySelectorAll: (selector: string) => {
          if (selector === 'input') return [{ ...visible, value: 'in:inbox' }];
          if (selector === '[role=main]') return [main];
          if (selector === '.amD.T-I-Js-Gs') return [{ ...visible, getAttribute: () => null, classList: { contains: () => false } }];
          return [];
        },
      };
      return new Function('document', 'location', 'args', 'return (function() {' + script + '}).apply(null, args);')(
        document, { hash: '#search/in%3Ainbox/p2' }, args
      );
    });
    const { rows, hasMore } = await searchMailPage('in:inbox', 2);
    expect(calls).toBe(3);
    expect(mocks.click).toHaveBeenCalledWith({ css: '.amD.T-I-Js-Gs' });
    expect(hasMore).toBe(true);
    expect(rows[0].threadId).toBe('new-thread');
  });
});
