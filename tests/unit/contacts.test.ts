import { createHash } from 'crypto';
import { describe, it, expect } from 'vitest';
import { autocompleteBody, parseAutocomplete, pickContact, sapisidHash } from '../../src/contacts.js';

// Shaped like a real answer: one person twice (an entry per address), then another.
const person = (photo: string, name: string[], email: string, id: string) => [
  [[photo, 1], [...name, 1], null, 1],
  [email, null, [1], [null, [[1, 1]]]],
  null,
  null,
  [[id], [null, '5f0f78970ad10a8a']],
  null,
  null,
  1,
];
const answer = JSON.stringify([
  [
    [[[[person('https://lh3.googleusercontent.com/a/x', ['Kristy Miller', 'Kristy', ''], 'kmiller@school.ca', '118331847715478346685')], ['S2dQ=']]]],
    [[[[person('https://lh3.googleusercontent.com/a/x', ['Kristy Miller', 'Kristy', ''], 'kmiller@cloud.school.ca', '118331847715478346685')], ['S2dQ=']]]],
    [[[[person('https://lh3.googleusercontent.com/a/y', ['Amy Miller', 'Amy', 'Miller'], 'amiller@school.ca', '114055642811366622650')], ['S2dQ=']]]],
  ],
]);

describe('parseAutocomplete', () => {
  it('finds names and addresses and merges one person', () => {
    expect(parseAutocomplete(answer)).toEqual([
      { name: 'Kristy Miller', emails: ['kmiller@school.ca', 'kmiller@cloud.school.ca'] },
      { name: 'Amy Miller', emails: ['amiller@school.ca'] },
    ]);
  });

  it('copes with an empty answer and the XSSI prefix', () => {
    expect(parseAutocomplete('[]')).toEqual([]);
    expect(parseAutocomplete(")]}'\n" + answer)).toHaveLength(2);
  });
});

describe('pickContact', () => {
  const contacts = parseAutocomplete(answer);
  it('takes the only match, or the only whole-name match', () => {
    expect(pickContact('Amy', [contacts[1]])?.name).toBe('Amy Miller');
    expect(pickContact('  kristy   MILLER ', contacts)?.name).toBe('Kristy Miller');
  });
  it('gives up when unclear', () => {
    expect(pickContact('Miller', contacts)).toBeNull();
    expect(pickContact('Miller', [])).toBeNull();
  });
});

describe('request', () => {
  it('signs like Google pages do', () => {
    expect(sapisidHash('abc', 'https://mail.google.com', 1_700_000_000_500)).toBe(
      'SAPISIDHASH 1700000000_' + createHash('sha1').update('1700000000 abc https://mail.google.com').digest('hex')
    );
    expect(autocompleteBody('mil', 8)).toBe('[134,"mil",[1,2],8]');
  });
});
