// Signs a built release. It needs Node and this folder, and no network, so
// run it on a computer that stays offline.
//
//   node web/sign.mjs --key /path/to/key.pem --version 12 [--days 180] [--dist web/dist]
//
// The version has to be higher than the last one: browsers refuse to go back.
// After --days the release stops working everywhere, so sign again before.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { sign } from './lib.mjs';

/** Asks without showing what is typed. */
function hidden(question) {
  if (!process.stdin.isTTY) return readFileSync(0, 'utf8').split('\n')[0];
  return new Promise((ok) => {
    process.stderr.write(question);
    process.stdin.setRawMode(true);
    process.stdin.resume();
    let t = '';
    process.stdin.on('data', (d) => {
      for (const c of d.toString()) {
        if (c === '\u0003') process.exit(130);
        if (c === '\r' || c === '\n') {
          process.stdin.setRawMode(false);
          process.stdin.pause();
          process.stderr.write('\n');
          return ok(t);
        }
        t = c === '\u007f' ? t.slice(0, -1) : t + c;
      }
    });
  });
}

let locked = false;
try {
  const { values: v } = parseArgs({
    options: {
      key: { type: 'string' },
      version: { type: 'string' },
      days: { type: 'string', default: '180' },
      dist: { type: 'string' },
    },
  });
  if (!v.key || !v.version) throw new Error('Give the key file and the version: --key /path/to/key.pem --version 12');
  const pem = readFileSync(v.key, 'utf8');
  locked = pem.includes('ENCRYPTED');
  const passphrase = locked ? await hidden('Passphrase of the key: ') : undefined;
  const dist = v.dist || join(dirname(fileURLToPath(import.meta.url)), 'dist');
  const r = sign(dist, pem, { version: Number(v.version), days: Number(v.days), passphrase });
  console.log(`Signed version ${r.version} with the ${r.key} key. It works until ${new Date(r.until * 1000).toISOString().slice(0, 10)}.`);
  if (r.test) console.log('This is a TEST key. Real shops must never get this build.');
} catch (e) {
  const wrong = locked && String(e.code).startsWith('ERR_OSSL');
  console.error(wrong ? 'That passphrase does not open the key.' : e.message);
  process.exit(1);
}
