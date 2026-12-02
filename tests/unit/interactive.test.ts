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

import { parseProvideData, storylineSlides, storylineSlideText } from '../../src/tools/interactive.js';

describe('Storyline data', () => {
  it('parses the JSON out of a globalProvideData file without running it', () => {
    const js = `window.globalProvideData('slide', '{"title":"It\\'s \\\\"here\\\\"","x":"\\\\u00e9"}');`;
    expect(parseProvideData(js)).toEqual({ title: 'It\'s "here"', x: 'é' });
    expect(parseProvideData('nothing here')).toBeNull();
  });

  it('lists slides in order with their files', () => {
    const data = { scenes: [{ slides: [{ title: 'Prompt' }] }, { slides: [{ title: 'What we\nhave learned', html5url: 'html5/data/js/a.js' }] }] };
    expect(storylineSlides(data)).toEqual([{ title: 'What we have learned', url: 'html5/data/js/a.js' }]);
  });

  it('joins spans into paragraphs, layers included, without repeats', () => {
    const slide = {
      textLib: [{ vartext: { blocks: [{ spans: [{ text: 'Good ' }, { text: 'leaders' }] }, { spans: [{ text: 'listen' }] }] } }],
      slideLayers: [{ objects: [{ textLib: [{ vartext: { blocks: [{ spans: [{ text: 'listen' }] }, { spans: [{ text: 'Pop-up text' }] }] } }] }] }],
    };
    expect(storylineSlideText(slide)).toEqual(['Good leaders', 'listen', 'Pop-up text']);
  });
});
