/**
 * Records the TypeScript server's tool list, prompts and resource templates into
 * rust/src/catalog.json, which the Rust server serves. Run after `npm run build` whenever a
 * tool's description or schema changes:  node rust/scripts/record-tools.mjs
 *
 * A server's tools depend on three settings: "local" (files on this machine may be used),
 * "public" (an https address, for upload and download links) and "email". Each tool is
 * stored once per distinct definition, with the settings it applies to.
 */
import { writeFileSync } from 'node:fs';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import { createServer } from '../../dist/server.js';
import { driveExports } from '../../dist/tools/export.js';
import { mailUploads } from '../../dist/tools/upload.js';

async function connect({ local, hasPublic, email }) {
  process.env.D2L_EMAIL = email ? 'on' : 'off';
  const base = 'https://recorded.example';
  const server = createServer({
    enableDownload: local,
    exportTool: hasPublic ? driveExports(base).tool : undefined,
    uploads: hasPublic && email ? mailUploads(base) : undefined,
  });
  const [a, b] = InMemoryTransport.createLinkedPair();
  const client = new Client({ name: 'recorder', version: '0' });
  await Promise.all([server.connect(a), client.connect(b)]);
  return client;
}

const tools = [];
let extra;
// The fullest list first, so the merged list keeps the server's order.
for (const email of [true, false]) {
  for (const local of [true, false]) {
    for (const hasPublic of [true, false]) {
      const client = await connect({ local, hasPublic, email });
      const setting = [local && 'local', hasPublic && 'public', email && 'email'].filter(Boolean).join('+') || 'none';
      for (const tool of (await client.listTools()).tools) {
        const text = JSON.stringify(tool);
        const known = tools.find((t) => JSON.stringify(t.tool) === text);
        if (known) known.settings.push(setting);
        else {
          const at = tools.findLastIndex((t) => t.tool.name === tool.name);
          tools.splice(at < 0 ? tools.length : at + 1, 0, { settings: [setting], tool });
        }
      }
      extra ??= {
        prompts: (await client.listPrompts()).prompts,
        resourceTemplates: (await client.listResourceTemplates()).resourceTemplates,
      };
    }
  }
}
writeFileSync(new URL('../src/catalog.json', import.meta.url), JSON.stringify({ tools, ...extra }, null, 1) + '\n');
console.log(`${tools.length} tool definitions recorded`);
