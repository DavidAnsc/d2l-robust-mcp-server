#!/usr/bin/env node
/**
 * postinstall (and `npm run install-browser`): make sure there is a browser for logging in
 * to Brightspace, but never let that block the install.
 *
 * 1. D2L_BROWSER_PATH set: use it, download nothing.
 * 2. Chrome, Edge or Chromium already installed (see browserCandidates in browser.mjs):
 *    use it, download nothing. Every Windows 10/11 has Edge.
 * 3. Else download Chrome for Testing with curl into ~/.d2l-mcp-browser (see browser.mjs).
 *
 * Playwright's own `playwright install chromium` is no longer used: it can hang at "100%"
 * for hours. D2L_BROWSER_PATH=playwright still runs it, for anyone who wants it.
 * PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD (or D2L_SKIP_BROWSER_DOWNLOAD) skips step 3.
 */
import { spawnSync } from 'child_process';
import { createRequire } from 'module';
import { dirname, join } from 'path';
import { downloadChrome, findBrowser } from './browser.mjs';

const truthy = (v) => !!v && !['0', 'false', ''].includes(v.toLowerCase());

const configured = process.env.D2L_BROWSER_PATH;
if (configured && configured.toLowerCase() === 'playwright') {
  playwrightInstall();
} else if (configured) {
  console.log(`d2l-mcp: using D2L_BROWSER_PATH=${configured}; not downloading a browser.`);
} else {
  const found = findBrowser();
  if (found) {
    console.log(`d2l-mcp: found ${found}; using it for logging in, not downloading a browser.`);
  } else if (truthy(process.env.PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD) || truthy(process.env.D2L_SKIP_BROWSER_DOWNLOAD)) {
    console.log('d2l-mcp: browser download skipped. Later, run `npm run install-browser`,');
    console.log('d2l-mcp: install Chrome, or set D2L_BROWSER_PATH to a Chrome or Chromium you have.');
  } else {
    console.log('d2l-mcp: no Chrome, Edge or Chromium found; downloading one for logging in to Brightspace.');
    if (!downloadChrome()) {
      console.warn('');
      console.warn('d2l-mcp: WARNING: no browser could be set up. Everything else is installed.');
      console.warn('d2l-mcp: fix it with one of:');
      console.warn('d2l-mcp:   install Google Chrome (or on Linux: sudo apt-get install -y chromium)');
      console.warn('d2l-mcp:   npm run install-browser                    (try the download again)');
      console.warn('d2l-mcp:   export D2L_BROWSER_PATH=<path to Chrome>   (use a browser you already have)');
    }
  }
}
process.exit(0);

/** The old route, only on request: Playwright's own Chromium. */
function playwrightInstall() {
  let cli;
  try {
    const require = createRequire(import.meta.url);
    cli = join(dirname(require.resolve('playwright/package.json')), 'cli.js');
  } catch {
    console.warn('d2l-mcp: playwright is not installed yet; skipping the Chromium download.');
    return;
  }
  console.log("d2l-mcp: D2L_BROWSER_PATH=playwright, so downloading Playwright's Chromium.");
  const result = spawnSync(process.execPath, [cli, 'install', 'chromium'], { stdio: 'inherit' });
  if (result.status !== 0) {
    console.warn("d2l-mcp: WARNING: Playwright's Chromium download failed. Unset D2L_BROWSER_PATH and");
    console.warn('d2l-mcp: run `npm run install-browser` to use or download Chrome instead.');
  }
}
