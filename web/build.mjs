// Builds the chat's browser files into web/dist. It needs Rust with the
// wasm32-unknown-unknown target and wasm-bindgen 0.2.128, and no packages
// from npm.
//
//   node web/build.mjs                signed with throwaway test keys
//   node web/build.mjs --production   unsigned, for web/sign.mjs
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, renameSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { fill, loader, makeTestKeys, pack, readKeys, sign, src, worker } from './lib.mjs';

const web = dirname(fileURLToPath(import.meta.url));
const root = dirname(web);
const target = process.env.CARGO_TARGET_DIR || join(root, 'target');
const bindgen = process.env.WASM_BINDGEN || 'wasm-bindgen';
const hash = (b, how, as) => createHash(how).update(b).digest(as);
const next = join(web, 'dist.next');
const dist = join(web, 'dist');

const production = process.argv.includes('--production');
let keys;
let test;
try {
  if (production) keys = readKeys(process.env.RELEASE_KEYS || join(web, 'release-keys.json'));
  else {
    test = makeTestKeys(join(web, 'test-keys'));
    keys = test.public;
  }
} catch (e) {
  console.error(e.message);
  process.exit(1);
}

function core(feature) {
  const args = ['build', '--locked', '--release', '-p', 'socketchat-web-wasm', '--features', feature, '--target', 'wasm32-unknown-unknown'];
  // The remaps leave the builder's own folder names out of the published
  // file. The odd separator lets a folder name hold a space.
  const flags = ['--cfg', 'getrandom_backend="wasm_js"', `--remap-path-prefix=${process.env.HOME}=~`, `--remap-path-prefix=${root}=.`];
  execFileSync('cargo', args, {
    cwd: root,
    stdio: 'inherit',
    env: {
      ...process.env,
      CARGO_ENCODED_RUSTFLAGS: flags.join('\x1f'),
      CARGO_PROFILE_RELEASE_OPT_LEVEL: 'z',
      CARGO_PROFILE_RELEASE_PANIC: 'abort',
    },
  });
  const out = join(next, `.${feature}`);
  const built = join(target, 'wasm32-unknown-unknown/release/socketchat_web_wasm.wasm');
  execFileSync(bindgen, ['--target', 'no-modules', '--no-typescript', '--out-dir', out, '--out-name', 'core', built], { stdio: 'inherit' });
  const wasm = readFileSync(join(out, 'core_bg.wasm'));
  const glue = readFileSync(join(out, 'core.js'), 'utf8');
  rmSync(out, { recursive: true });
  return { wasm, glue };
}

const script = (...texts) => `(() => {\n'use strict';\n${texts.join('\n')}\n})();\n`;
const named = (kind, body, ext) => `/app/${kind}-${hash(body, 'sha256', 'hex').slice(0, 16)}.${ext}`;

rmSync(next, { recursive: true, force: true });
mkdirSync(next);
const c = core('customer');
const i = core('inbox');

const wasm = named('core', i.wasm, 'wasm');
const inbox = script(i.glue, src('shared.js'), fill(src('inbox.js'), {
  __WASM__: wasm,
  __WASM_SHA__: `sha256-${hash(i.wasm, 'sha256', 'base64')}`,
  __LOADER_SRI__: `sha384-${hash(loader(keys), 'sha384', 'base64')}`,
}));
const css = src('inbox.css');
const [js, style] = [named('inbox', inbox, 'js'), named('inbox', css, 'css')];
const html = fill(src('inbox.html'), { __JS__: js, __CSS__: style });
const font = (f) => readFileSync(join(web, 'fonts', f));

const sizes = pack(next, {
  start: script(fill(src('start.js'), { '/*CSS*/': src('chat.css').replaceAll('\n', '') })),
  chat: script(c.glue, src('shared.js'), src('chat.js')),
  core: c.wasm,
  worker: worker(keys),
  inbox: {
    '/inbox': html,
    '/setup': html,
    [js]: inbox,
    [style]: css,
    [wasm]: i.wasm,
    '/app/icon.svg': src('icon.svg'),
    '/app/icon-192.png': readFileSync(join(web, 'src/icon-192.png')),
    '/app/icon-512.png': readFileSync(join(web, 'src/icon-512.png')),
    // It names no start page: the Home Screen then keeps the address it was
    // added from, and with it the one-time link behind the #.
    '/app/inbox.webmanifest': src('inbox.webmanifest'),
    '/app/jost.woff2': font('jost.woff2'),
    '/app/bodoni-moda.woff2': font('bodoni-moda.woff2'),
  },
}, keys, dist);
if (test) sign(next, test.private[0], { version: Math.floor(Date.now() / 1000) });

rmSync(dist, { recursive: true, force: true });
renameSync(next, dist);
console.table(sizes);
console.log(test
  ? 'Signed with a TEST key, for this computer only.'
  : 'Not signed yet, so browsers refuse it. Sign it offline: node web/sign.mjs --key /path/to/key.pem --version N');
