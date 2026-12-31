// Keys, building and signing, without a browser: node --test web/test/sign.test.mjs
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createPublicKey, generateKeyPairSync, verify } from 'node:crypto';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { isTestKey, loader, makeTestKeys, pack, readKeys, sign } from '../lib.mjs';

const web = dirname(dirname(fileURLToPath(import.meta.url)));
const work = mkdtempSync(join(tmpdir(), 'socketchat-sign-'));
process.on('exit', () => rmSync(work, { recursive: true, force: true }));
const dir = (n) => join(work, n);
const parts = {
  start: 'start()',
  chat: 'chat()',
  core: Buffer.from([0, 97, 115, 109]),
  worker: 'worker()',
  inbox: { '/inbox': '<p>inbox', '/app/a.js': 'a()' },
};
const pem = (k) => k.privateKey.export({ type: 'pkcs8', format: 'pem' });
const spki = (k) => createPublicKey(k.privateKey).export({ type: 'spki', format: 'der' }).toString('base64');
const real = () => generateKeyPairSync('ec', { namedCurve: 'P-256' });
const body = (d) =>
  JSON.parse(Buffer.from(JSON.parse(readFileSync(join(d, 'chat/release.json'), 'utf8')).body, 'base64'));

const keys = makeTestKeys(dir('keys'));

test('test keys are known by sight, and ordinary keys are not taken for them', () => {
  assert.equal(keys.public.length, 2);
  assert.notEqual(keys.public[0], keys.public[1]);
  assert.ok(keys.public.every(isTestKey));
  assert.equal(isTestKey(spki(real())), false);
});

test('a production build stops without release keys, and with test keys', () => {
  const file = dir('release-keys.json');
  assert.throws(() => readKeys(dir('none.json')), /release-keys\.json/);
  const put = (current, spare) => writeFileSync(file, JSON.stringify({ current, spare }));
  const [a, b] = [spki(real()), spki(real())];
  put(a, keys.public[1]);
  assert.throws(() => readKeys(file), /TEST key/);
  put(a, a);
  assert.throws(() => readKeys(file), /same key/);
  put(a, 'AAAA');
  assert.throws(() => readKeys(file), /not a P-256/);
  put(a, b);
  assert.deepEqual(readKeys(file), [a, b]);
});

test('the build command itself stops, with an error code, before it builds', () => {
  const r = spawnSync(process.execPath, [join(web, 'build.mjs'), '--production'], {
    encoding: 'utf8',
    env: { ...process.env, RELEASE_KEYS: join(dir('keys'), 'public.json') },
  });
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /TEST key/);
});

test('the loader depends on the keys and on nothing in a release', () => {
  pack(dir('a'), parts, keys.public);
  pack(dir('b'), { ...parts, start: 'start(2)', chat: 'chat(2)' }, keys.public);
  const [a, b] = ['a', 'b'].map((d) => readFileSync(join(dir(d), 'chat/1.js'), 'utf8'));
  assert.equal(a, b);
  assert.equal(a, loader(keys.public));
  assert.ok(keys.public.every((k) => a.includes(k)));
});

test('a changed loader source stops the build, because pasted lines pin it', () => {
  assert.throws(() => loader(keys.public, (t) => `${t} `), /frozen/);
});

test('a release names every file, and the signature covers its exact bytes', () => {
  pack(dir('c'), parts, keys.public);
  sign(dir('c'), keys.private[0], { version: 7, days: 10, now: 1000 });
  const r = JSON.parse(readFileSync(join(dir('c'), 'chat/release.json'), 'utf8'));
  const b = body(dir('c'));
  assert.equal(r.key, 0);
  assert.deepEqual([b.version, b.issued, b.until], [7, 1000, 1000 + 10 * 86400]);
  assert.deepEqual(Object.keys(b.files).sort(), ['chat', 'core', 'inbox', 'start']);
  const k = createPublicKey({ key: Buffer.from(keys.public[0], 'base64'), format: 'der', type: 'spki' });
  const ok = (bytes) =>
    verify('sha256', bytes, { key: k, dsaEncoding: 'ieee-p1363' }, Buffer.from(r.sig, 'base64'));
  assert.equal(ok(Buffer.from(r.body, 'base64')), true);
  assert.equal(ok(Buffer.concat([Buffer.from(r.body, 'base64'), Buffer.from(' ')])), false);
});

test('the spare key signs as the spare', () => {
  pack(dir('d'), parts, keys.public);
  sign(dir('d'), keys.private[1], { version: 1 });
  assert.equal(JSON.parse(readFileSync(join(dir('d'), 'chat/release.json'), 'utf8')).key, 1);
});

test('signing refuses a key the loader does not know, a changed file and a bad version', () => {
  pack(dir('e'), parts, keys.public);
  assert.throws(() => sign(dir('e'), pem(real()), { version: 1 }), /does not carry/);
  assert.throws(() => sign(dir('e'), keys.private[0], { version: 0 }), /version/);
  assert.throws(() => sign(dir('e'), keys.private[0], { version: 1.5 }), /version/);
  const m = JSON.parse(readFileSync(join(dir('e'), 'manifest.json'), 'utf8'));
  writeFileSync(join(dir('e'), 'chat/f', m.files.chat[0]), 'evil()');
  assert.throws(() => sign(dir('e'), keys.private[0], { version: 1 }), /changed/);
});

test('signing refuses a changed inbox file', () => {
  pack(dir('f'), parts, keys.public);
  writeFileSync(join(dir('f'), 'inbox.html'), 'evil');
  assert.throws(() => sign(dir('f'), keys.private[0], { version: 1 }), /changed/);
});

test('the command reads the key from a path, and never prints it', () => {
  pack(dir('g'), parts, keys.public);
  const key = join(dir('keys'), 'current.pem');
  const run = (...a) =>
    execFileSync(process.execPath, [join(web, 'sign.mjs'), ...a], { encoding: 'utf8', stdio: 'pipe' });
  const said = run('--key', key, '--version', '3', '--dist', dir('g'));
  assert.equal(body(dir('g')).version, 3);
  assert.ok(!said.includes(readFileSync(key, 'utf8').split('\n')[1]));
  assert.match(said, /TEST key/);
  assert.throws(() => run('--version', '4', '--dist', dir('g')), /--key/);
});

test('a key locked with a passphrase signs, and a wrong passphrase does not', () => {
  pack(dir('h'), parts, keys.public);
  const locked = join(work, 'locked.pem');
  execFileSync('openssl', [
    'pkcs8', '-topk8', '-v2', 'aes-256-cbc',
    '-in', join(dir('keys'), 'current.pem'), '-out', locked, '-passout', 'pass:open sesame',
  ]);
  const go = (input) =>
    spawnSync(process.execPath, [join(web, 'sign.mjs'), '--key', locked, '--version', '3', '--dist', dir('h')], {
      input,
      encoding: 'utf8',
    });
  assert.notEqual(go('wrong\n').status, 0);
  const r = go('open sesame\n');
  assert.equal(r.status, 0, r.stderr);
  assert.ok(!(r.stdout + r.stderr).includes('open sesame'));
});

test('files of the release before stay, so a page open during an update still opens its chat', () => {
  const chat = (d) => JSON.parse(readFileSync(join(d, 'manifest.json'), 'utf8')).files.chat[0];
  pack(dir('r1'), parts, keys.public);
  pack(dir('r2'), { ...parts, chat: 'chat(2)' }, keys.public, dir('r1'));
  pack(dir('r3'), { ...parts, chat: 'chat(3)' }, keys.public, dir('r2'));
  assert.equal(readFileSync(join(dir('r3'), 'chat/f', chat(dir('r2'))), 'utf8'), 'chat(2)');
  assert.throws(() => readFileSync(join(dir('r3'), 'chat/f', chat(dir('r1')))));
});

test('the same files always make the same names', () => {
  pack(dir('i'), parts, keys.public);
  cpSync(join(dir('i'), 'manifest.json'), dir('first.json'));
  pack(dir('i'), parts, keys.public);
  assert.equal(readFileSync(dir('first.json'), 'utf8'), readFileSync(join(dir('i'), 'manifest.json'), 'utf8'));
});
