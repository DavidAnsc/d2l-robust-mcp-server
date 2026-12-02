import { describe, it, expect } from 'vitest';
import { resolveInteractiveUrl } from '../../src/tools/interactive.js';

describe('resolveInteractiveUrl', () => {
  it('allows the school host, relative paths and Brightspace content hosts', () => {
    expect(resolveInteractiveUrl('/d2l/le/content/1/viewContent/2/View', 'school.ca').hostname).toBe('school.ca');
    expect(resolveInteractiveUrl('https://content.ca-central-1.content-service.brightspace.com/scorm/x', 'school.ca').hostname).toBe(
      'content.ca-central-1.content-service.brightspace.com'
    );
  });

  it('refuses other hosts and plain http', () => {
    expect(() => resolveInteractiveUrl('https://evil.example/x', 'school.ca')).toThrow(/Refusing/);
    expect(() => resolveInteractiveUrl('https://brightspace.com.evil.example/x', 'school.ca')).toThrow(/Refusing/);
    expect(() => resolveInteractiveUrl('http://school.ca/x', 'school.ca')).toThrow(/Refusing/);
  });
});
