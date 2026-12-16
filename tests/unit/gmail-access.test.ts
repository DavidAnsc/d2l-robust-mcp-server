/** Drive permission dialogs must never broaden access or send twice. */
import { afterEach, expect, it, vi } from 'vitest';
import { confirmViewer } from '../../src/gmail-access.js';

const request = { filename: 'Lab.pdf', recipient: 'teacher@example.org', names: ['Pat Lee'] };

function prompt(selected = 0, person = 'P Pat Lee', role = 'Viewer', email = request.recipient) {
  const click = vi.fn();
  const button = { click, innerText: 'Send', matches: () => false, getClientRects: () => [1] };
  const option = {
    innerText: 'Share with people ' + person + ' ' + role,
    contains: () => false,
    querySelectorAll: () => [],
    getAttribute: (key: string) => key === 'email' ? email : null,
  };
  const radios = [0, 1, 2].map(index => ({
    innerText: '', matches: () => selected === index, parentElement: option, contains: () => false, getClientRects: () => [1],
  }));
  const dialog = {
    innerText: 'Someone needs access to "Lab.pdf" Share with people Allow anyone Viewer Send without updating access',
    getClientRects: () => [1], querySelector: () => null,
    querySelectorAll: (selector: string) => selector.includes('radio') ? radios : [button],
  };
  vi.stubGlobal('location', { origin: 'https://drive.google.com' });
  vi.stubGlobal('window', {});
  vi.stubGlobal('document', { querySelectorAll: () => [dialog] });
  vi.stubGlobal('getComputedStyle', () => ({ visibility: 'visible' }));
  return click;
}

afterEach(() => vi.unstubAllGlobals());

it('confirms the selected person-only Viewer option once', () => {
  const click = prompt();
  expect(confirmViewer(request, false)).toBe('confirmed');
  expect(confirmViewer(request, true)).toBe('waiting');
  expect(click).toHaveBeenCalledTimes(1);
});

it('leaves ambiguous files and recipients for review', () => {
  const click = prompt();
  expect(confirmViewer(null, false)).toBe('review');
  expect(confirmViewer({ ...request, filename: 'Other.pdf' }, false)).toBe('review');
  expect(click).not.toHaveBeenCalled();
});

it.each([
  [1, 'Pat Lee', 'Viewer', request.recipient],
  [2, 'Pat Lee', 'Viewer', request.recipient],
  [0, 'Pat Lee', 'Editor', request.recipient],
  [0, 'Pat Lee', 'Viewer', 'other@example.org'],
  [0, 'Pat Lee Other Person', 'Viewer', request.recipient],
] as const)('rejects unsafe option %i %s %s %s', (index, person, role, email) => {
  const click = prompt(index, person, role, email);
  expect(confirmViewer(request, false)).toBe('review');
  expect(click).not.toHaveBeenCalled();
});
