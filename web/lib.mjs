// Release keys, the frozen loader, packing and signing. It needs Node and
// nothing else, so signing works on a computer without a network.
import { createECDH, createHash, createPrivateKey, createPublicKey, sign as signBytes } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { brotliCompressSync, constants } from 'node:zlib';

const web = dirname(fileURLToPath(import.meta.url));
export const src = (f) => readFileSync(join(web, 'src', f), 'utf8');
const json = (f) => JSON.parse(readFileSync(f, 'utf8'));
const hash = (b, as) => createHash('sha256').update(b).digest(as);
const sum = (b) => `sha256-${hash(b, 'base64')}`;
const DAY = 86400;

/**
 * The hash of the loader without its keys. Every pasted line pins the
 * loader, so once a shop has one, a change here breaks that shop's chat. A
 * loader that has to change gets a new address, /chat/2.js, beside this one.
 */
const FROZEN = '2c13c5d67b85825731379b0fbf4d8ee4a82d0451b055ed61030471732b26fc00';

/** Every mark has to be there, so a renamed file cannot ship half built. */
export function fill(text, values) {
  for (const [k, v] of Object.entries(values)) {
    if (!text.includes(k)) throw new Error(`${k} is missing`);
    text = text.replaceAll(k, () => v);
  }
  return text;
}

// ---- Keys ----

/** The public half, as the loader carries it. */
function publicOf(pem, passphrase) {
  const k = createPublicKey(createPrivateKey({ key: pem, passphrase }));
  return checkKey(k.export({ type: 'spki', format: 'der' }).toString('base64'), 'That key');
}

function checkKey(text, what) {
  let k;
  try {
    k = createPublicKey({ key: Buffer.from(text, 'base64'), format: 'der', type: 'spki' });
  } catch {}
  if (k?.asymmetricKeyDetails?.namedCurve !== 'prime256v1') throw new Error(`${what} is not a P-256 public key`);
  return text;
}

/** A test key's hash starts with 7e57, which one ordinary key in 65,536 does. */
export const isTestKey = (spki) => hash(Buffer.from(spki, 'base64'), 'hex').startsWith('7e57');

/** Two throwaway keys in `dir`, made once. Git ignores web/test-keys. */
export function makeTestKeys(dir) {
  const file = join(dir, 'public.json');
  if (!existsSync(file)) {
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    const pub = {};
    for (const name of ['current', 'spare']) {
      const { spki, pem } = testKey();
      writeFileSync(join(dir, `${name}.pem`), pem, { mode: 0o600 });
      pub[name] = spki;
    }
    writeFileSync(file, JSON.stringify(pub, null, 1));
  }
  const pub = json(file);
  return {
    public: [pub.current, pub.spare],
    private: ['current', 'spare'].map((n) => readFileSync(join(dir, `${n}.pem`), 'utf8')),
  };
}

function testKey() {
  const e = createECDH('prime256v1');
  const head = Buffer.from('3059301306072a8648ce3d020106082a8648ce3d030107034200', 'hex');
  for (;;) {
    const point = e.generateKeys();
    const spki = Buffer.concat([head, point]).toString('base64');
    if (!isTestKey(spki)) continue;
    const part = (b) => b.toString('base64url');
    const d = Buffer.concat([Buffer.alloc(32), e.getPrivateKey()]).subarray(-32);
    const jwk = { kty: 'EC', crv: 'P-256', x: part(point.subarray(1, 33)), y: part(point.subarray(33)), d: part(d) };
    return { spki, pem: createPrivateKey({ key: jwk, format: 'jwk' }).export({ type: 'pkcs8', format: 'pem' }) };
  }
}

/** The two public keys for a production build. It never falls back to others. */
export function readKeys(file) {
  if (!existsSync(file)) {
    throw new Error(`No release keys at ${file}. A production build needs both public keys in web/release-keys.json, as {"current": "...", "spare": "..."}.`);
  }
  const { current, spare } = json(file);
  for (const [k, what] of [[current, 'The current key'], [spare, 'The spare key']]) {
    checkKey(String(k), what);
    if (isTestKey(k)) {
      throw new Error(`${what} is a TEST key. A production build must not carry it, because its private half is on a developer's disk.`);
    }
  }
  if (current === spare) throw new Error('The current and the spare are the same key, so losing one would lose both.');
  return [current, spare];
}

// ---- Files that carry the keys ----

const carry = (text, keys) => fill(text, { __KEY_0__: keys[0], __KEY_1__: keys[1] });

export function loader(keys, change = (t) => t) {
  const text = change(fill(src('loader.js'), { '/*CHECK*/': src('check.js') }));
  if (hash(text, 'hex') !== FROZEN) {
    throw new Error('The loader is frozen, and web/src/loader.js or web/src/check.js changed. Pasted lines pin it by its hash, so this change would break every shop. Undo it, or give the new loader a new address.');
  }
  return carry(text, keys);
}

export const worker = (keys) =>
  carry(`(() => {\n'use strict';\n${fill(src('worker.js'), { '/*CHECK*/': src('check.js') })}\n})();\n`, keys);

// ---- Packing ----

const KINDS = [['start', 'js'], ['chat', 'js'], ['core', 'wasm']];
const place = (path) => (path.includes('.') ? path.slice(1) : `${path.slice(1)}.html`);

/**
 * Writes a release into `dir`, unsigned. `before` is the folder of the
 * release it follows: its chat files come along, because a page opened
 * before the update asks for them when someone presses the button.
 */
export function pack(dir, parts, keys, before) {
  const last = before && join(before, 'manifest.json');
  const old = last && existsSync(last) ? json(last).files : null;
  const kept = old ? KINDS.map(([k]) => [`chat/f/${old[k][0]}`, readFileSync(join(before, 'chat/f', old[k][0]))]) : [];
  rmSync(dir, { recursive: true, force: true });
  const sizes = [];
  const put = (path, body) => {
    const b = Buffer.from(body);
    const to = join(dir, path);
    mkdirSync(dirname(to), { recursive: true });
    writeFileSync(to, b);
    const params = {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_LGWIN]: 24,
      [constants.BROTLI_PARAM_SIZE_HINT]: b.length,
    };
    const br = brotliCompressSync(b, { params });
    writeFileSync(`${to}.br`, br);
    sizes.push({ file: path, bytes: b.length, brotli: br.length });
    return sum(b);
  };
  for (const [path, body] of kept) put(path, body);
  sizes.length = 0;
  put('chat/1.js', loader(keys));
  const files = {};
  for (const [kind, ext] of KINDS) {
    const name = `${kind}-${hash(parts[kind], 'hex').slice(0, 16)}.${ext}`;
    files[kind] = [name, put(`chat/f/${name}`, parts[kind])];
  }
  put('worker.js', parts.worker);
  files.inbox = Object.fromEntries(Object.entries(parts.inbox).map(([path, body]) => [path, put(place(path), body)]));
  writeFileSync(join(dir, 'manifest.json'), JSON.stringify({ test: keys.some(isTestKey), keys, files }, null, 1));
  return sizes;
}

/** Takes a packed release apart again, so a test can ship a changed one. */
export function unpack(dir) {
  const { files } = json(join(dir, 'manifest.json'));
  const parts = Object.fromEntries(KINDS.map(([k]) => [k, readFileSync(join(dir, 'chat/f', files[k][0]))]));
  parts.worker = readFileSync(join(dir, 'worker.js'));
  parts.inbox = Object.fromEntries(Object.keys(files.inbox).map((p) => [p, readFileSync(join(dir, place(p)))]));
  return parts;
}

// ---- Signing ----

/** Signs exact bytes, in the r and s form that browsers check. */
export function seal(body, key, pem, passphrase) {
  const b = Buffer.from(JSON.stringify(body));
  const sig = signBytes('sha256', b, { key: pem, passphrase, dsaEncoding: 'ieee-p1363' });
  return { key, sig: sig.toString('base64'), body: b.toString('base64') };
}

/** Signs the release in `dir`, after checking every file it names. */
export function sign(dir, pem, { version, days = 180, now = Math.floor(Date.now() / 1000), passphrase }) {
  if (!Number.isSafeInteger(version) || version < 1) throw new Error('The version has to be a whole number, 1 or higher.');
  if (!Number.isSafeInteger(days) || days < 1 || days > 400) throw new Error('A release can stay valid for 1 to 400 days.');
  const { keys, files } = json(join(dir, 'manifest.json'));
  const spki = publicOf(pem, passphrase);
  const key = keys.indexOf(spki);
  if (key < 0) throw new Error('The loader in this build does not carry that key, so browsers would refuse the release.');
  const named = [
    ...KINDS.map(([k]) => [join('chat/f', files[k][0]), files[k][1]]),
    ...Object.entries(files.inbox).map(([p, s]) => [place(p), s]),
    ['chat/1.js', sum(loader(keys))],
  ];
  for (const [path, want] of named) {
    if (sum(readFileSync(join(dir, path))) !== want) throw new Error(`${path} changed after the build, so nothing was signed.`);
  }
  const until = now + days * DAY;
  const r = seal({ version, issued: now, until, files }, key, pem, passphrase);
  writeFileSync(join(dir, 'chat/release.json'), JSON.stringify(r));
  return { version, until, key: ['current', 'spare'][key], test: isTestKey(spki) };
}
