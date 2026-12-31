// Starts the chat server and a test shop on this computer only.
//
//   node web/demo/start.mjs [folder for the server's data]
//
// SHOP_PORT=8801 picks another port for the shop.
import { spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const web = dirname(dirname(fileURLToPath(import.meta.url)));
const server = process.env.SERVER || join(dirname(web), 'target/debug/socketchat-web');
const data = process.argv[2] || join(homedir(), '.socketchat-web-demo');
for (const [file, how] of [[join(web, 'dist'), 'node web/build.mjs'], [server, 'cargo build -p socketchat-web-server']]) {
  if (!existsSync(file)) {
    console.error(`Run this first: ${how}`);
    process.exit(1);
  }
}

const port = Number(process.env.SHOP_PORT || 8795);
const page = readFileSync(join(web, 'demo/index.html'));
const shop = createServer((q, r) => {
  r.setHeader('content-type', 'text/html; charset=utf-8');
  r.end(page);
});
await new Promise((ok) => {
  shop.once('error', () => {
    console.error(`Another program uses port ${port}. Pick a free one: SHOP_PORT=${port + 1} node web/demo/start.mjs`);
    process.exit(1);
  });
  shop.listen(port, '127.0.0.1', ok);
});

const args = ['--listen', '127.0.0.1:8780', '--public', 'http://127.0.0.1:8780', '--data', data, '--web', join(web, 'dist')];
const child = spawn(server, args, { stdio: 'inherit' });
child.on('exit', (code) => process.exit(code ?? 0));
console.log(`Your inbox: http://127.0.0.1:8780/inbox
The test shop: http://127.0.0.1:${port}
Paste the line from your inbox into the box on the shop, then write to yourself there.
Press Ctrl and C to stop both.
`);
