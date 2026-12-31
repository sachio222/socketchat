// What the frozen loader and the inbox's worker run, and what they refuse.
// Both real scripts run here with a stand-in for the browser around them:
//   node --test web/test/release.test.mjs
import assert from 'node:assert/strict';
import { createHash, webcrypto } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import vm from 'node:vm';
import { loader, makeTestKeys, pack, seal, worker } from '../lib.mjs';

const work = mkdtempSync(join(tmpdir(), 'socketchat-release-'));
process.on('exit', () => rmSync(work, { recursive: true, force: true }));
const keys = makeTestKeys(join(work, 'keys'));
const strange = makeTestKeys(join(work, 'strange'));
const HOME = 'https://chat.example';
const NOW = 1_800_000_000;
const DAY = 86400;
const sum = (t) => `sha256-${createHash('sha256').update(t).digest('base64')}`;

const FILES = {
  start: ['start-1.js', sum('start()')],
  chat: ['chat-1.js', sum('chat()')],
  core: ['core-1.wasm', sum('core')],
  inbox: { '/inbox': sum('<p>one'), '/setup': sum('<p>one'), '/app/a-1.js': sum('one()') },
};
const release = (over = {}, key = 0, from = keys) =>
  seal({ version: 5, issued: NOW - DAY, until: NOW + 100 * DAY, files: FILES, ...over }, key, from.private[key]);
const altered = (r, change) => {
  const body = JSON.parse(Buffer.from(r.body, 'base64'));
  change(body);
  return { ...r, body: Buffer.from(JSON.stringify(body)).toString('base64') };
};
class Clock extends Date {
  static now() {
    return NOW * 1000;
  }
}

// ---- The loader ----

async function load(served, { stored, blocked = false } = {}) {
  const said = [];
  const scripts = [];
  const asked = [];
  const kept = new Map(stored === undefined ? [] : [['socketchat-release', String(stored)]]);
  const localStorage = {
    getItem: (k) => kept.get(k) ?? null,
    setItem: (k, v) => kept.set(k, String(v)),
  };
  const ctx = {
    URL, TextDecoder, atob, crypto: webcrypto, Date: Clock,
    console: { info: (t) => said.push(t) },
    document: {
      currentScript: { dataset: { chat: 'SITE' }, src: `${HOME}/chat/1.js` },
      createElement: () => ({}),
      head: { append: (s) => scripts.push(s) },
    },
    fetch: async (url, how) => {
      asked.push([url, how]);
      if (served instanceof Error) throw served;
      return { json: async () => (typeof served === 'string' ? JSON.parse(served) : served) };
    },
  };
  Object.defineProperty(ctx, 'localStorage', {
    get() {
      if (blocked) throw new Error('blocked');
      return localStorage;
    },
  });
  await vm.runInNewContext(loader(keys.public), ctx);
  return { said, scripts, asked, version: () => kept.get('socketchat-release') };
}
const refuses = async (served, why, more) => {
  const r = await load(served, more);
  assert.equal(r.scripts.length, 0, 'nothing may run');
  assert.equal(r.said.length, 1);
  assert.match(r.said[0], why);
};

test('loader: a signed release runs, pinned to the hash in it', async () => {
  const r = await load(release());
  assert.deepEqual(r.said, []);
  assert.equal(r.scripts.length, 1);
  const [s] = r.scripts;
  assert.equal(s.src, `${HOME}/chat/f/start-1.js`);
  assert.equal(s.integrity, FILES.start[1]);
  assert.equal(s.crossOrigin, 'anonymous');
  assert.equal(s.socketchat.site, 'SITE');
  assert.equal(s.socketchat.release.version, 5);
  assert.equal(r.asked[0][0], `${HOME}/chat/release.json`);
  assert.equal(r.asked[0][1].cache, 'no-cache');
});

test('loader: the version counts as run only once its code has loaded', async () => {
  const r = await load(release());
  assert.equal(r.version(), undefined);
  r.scripts[0].onload();
  assert.equal(r.version(), '5');
});

test('loader: the spare key works too', async () => {
  assert.equal((await load(release({}, 1))).scripts.length, 1);
});

test('loader: a bad, missing or borrowed signature is refused', async () => {
  const good = release();
  await refuses({ ...good, sig: release({ version: 6 }).sig }, /signature/);
  await refuses({ ...good, sig: '' }, /signature/);
  await refuses({ key: 0, body: good.body }, /Socketchat is hidden/);
  await refuses(altered(good, (b) => (b.version = 6)), /signature/);
  await refuses(altered(good, (b) => (b.files.start[1] = sum('evil()'))), /signature/);
});

test('loader: a key it does not carry is refused, whatever number it claims', async () => {
  await refuses(release({}, 0, strange), /signature/);
  for (const key of [2, -1, 'constructor', null, undefined]) {
    await refuses({ ...release(), key }, /key/);
  }
  await refuses({ ...release(), key: 1 }, /signature/);
});

test('loader: a version older than one already run is refused, the same one is not', async () => {
  await refuses(release(), /older/, { stored: 6 });
  assert.equal((await load(release(), { stored: 5 })).scripts.length, 1);
  await refuses(release({ version: 'x' }), /older/, { stored: 5 });
});

test('loader: a release past its end date is refused', async () => {
  await refuses(release({ until: NOW }), /ran out/);
  await refuses(release({ until: undefined }), /ran out/);
});

test('loader: blocked storage does not stop the chat', async () => {
  const r = await load(release(), { blocked: true });
  assert.equal(r.scripts.length, 1);
  r.scripts[0].onload();
});

test('loader: a silent server or a broken file only hides the chat', async () => {
  await refuses(new Error('offline'), /offline/);
  await refuses('not json', /Socketchat is hidden/);
  await refuses('null', /Socketchat is hidden/);
});

// ---- The inbox's worker ----

/** A browser with one worker in it. `net` maps each address to its body. */
function browser(net) {
  const stores = new Map();
  const store = (name) => {
    if (!stores.has(name)) stores.set(name, new Map());
    const m = stores.get(name);
    return {
      put: async (k, v) => void m.set(k, v),
      match: async (k) => m.get(k)?.clone(),
    };
  };
  const on = {};
  const told = [];
  const shown = [];
  const opened = [];
  const windows = [];
  const asked = [];
  const ctx = {
    URL, TextDecoder, TextEncoder, atob, btoa, Response, Promise, setTimeout, clearTimeout, crypto: webcrypto, Date: Clock,
    console: { info: () => {} },
    location: new URL(`${HOME}/worker.js`),
    caches: {
      open: async (n) => store(n),
      keys: async () => [...stores.keys()],
      delete: async (n) => stores.delete(n),
    },
    clients: {
      claim: async () => {},
      matchAll: async () => windows,
      openWindow: async (u) => void opened.push(u),
    },
    registration: { showNotification: async (title, o) => void shown.push([title, o]) },
    addEventListener: (k, f) => (on[k] = f),
    fetch: async (url) => {
      const path = new URL(url, HOME).pathname;
      asked.push(path);
      if (net[path] === undefined) throw new TypeError('offline');
      const b = typeof net[path] === 'object' ? JSON.stringify(net[path]) : net[path];
      return new Response(b, { headers: { 'content-security-policy': 'from the server' } });
    },
  };
  ctx.self = ctx;
  vm.runInNewContext(worker(keys.public), ctx);
  const fire = async (kind, e = {}) => {
    const waits = [];
    let answer;
    on[kind]({ ...e, waitUntil: (p) => waits.push(p), respondWith: (p) => (answer = p) });
    await Promise.all(waits);
    return answer;
  };
  const get = (path, mode = 'navigate') => fire('fetch', { request: { url: HOME + path, mode, method: 'GET' } });
  return { fire, get, net, told, shown, opened, windows, asked, stores };
}
const site = (r, files = {}) => ({
  '/chat/release.json': r,
  '/inbox': '<p>one', '/setup': '<p>one', '/app/a-1.js': 'one()', ...files,
});
const two = {
  '/inbox': '<p>two', '/setup': '<p>two', '/app/a-2.js': 'two()',
};
const second = (over = {}) =>
  release({ version: 6, files: { ...FILES, inbox: Object.fromEntries(Object.entries(two).map(([k, v]) => [k, sum(v)])) }, ...over });
const installed = async () => {
  const b = browser(site(release()));
  await b.fire('install');
  await b.fire('activate');
  return b;
};
const text = async (r) => (await r).text();

test('worker: it does not install without a signed release and matching files', async () => {
  await assert.rejects(browser(site(release({}, 0, strange))).fire('install'), /signature/);
  await assert.rejects(browser(site(release(), { '/app/a-1.js': 'evil()' })).fire('install'), /changed/);
  await assert.rejects(browser(site(release({ until: NOW }))).fire('install'), /ran out/);
});

test('worker: pages come from the checked copy, under its own page rules', async () => {
  const b = await installed();
  b.net['/inbox'] = '<p>evil';
  b.net['/app/a-1.js'] = 'evil()';
  const page = await b.get('/inbox');
  assert.equal(await page.clone().text(), '<p>one');
  assert.match(page.headers.get('content-type'), /text\/html/);
  assert.match(page.headers.get('content-security-policy'), /default-src 'none'.*wss:\/\/chat\.example/);
  assert.equal(await text(b.get('/app/a-1.js', 'no-cors')), 'one()');
});

test('worker: a page or script outside the release is refused', async () => {
  const b = await installed();
  b.net['/evil'] = '<script>steal()</script>';
  assert.equal((await b.get('/evil')).status, 404);
  assert.equal((await b.get('/app/evil.js', 'no-cors')).status, 404);
  assert.ok(!b.asked.includes('/evil'));
  // The address people type leads to the inbox.
  assert.equal((await b.get('/')).headers.get('location'), `${HOME}/inbox`);
});

test('worker: the next signed release takes over on the next visit', async () => {
  const b = await installed();
  Object.assign(b.net, { '/chat/release.json': second() }, two);
  assert.equal(await text(b.get('/inbox')), '<p>two');
  // A page opened before the update still finds its own files.
  assert.equal(await text(b.get('/app/a-1.js', 'no-cors')), 'one()');
});

test('worker: a refused update leaves the checked copy in place and says so', async () => {
  const cases = [
    [second({}), { '/app/a-2.js': 'evil()' }],
    [release({ version: 6 }, 0, strange), {}],
    [altered(second(), (x) => (x.version = 7)), {}],
    [release({ version: 4 }), {}],
    [second({ until: NOW - 1 }), {}],
  ];
  for (const [r, files] of cases) {
    const b = await installed();
    b.windows.push({ postMessage: (m) => b.told.push(m) });
    Object.assign(b.net, two, { '/chat/release.json': r }, files);
    assert.equal(await text(b.get('/inbox')), '<p>one');
    await b.fire('message', { data: 'refused?', source: { postMessage: (m) => b.told.push(m) } });
    assert.equal(b.told.at(-1).refused, true);
  }
});

test('worker: with no connection the inbox still opens, without a warning', async () => {
  const b = await installed();
  for (const k of Object.keys(b.net)) delete b.net[k];
  assert.equal(await text(b.get('/inbox')), '<p>one');
  await b.fire('message', { data: 'refused?', source: { postMessage: (m) => b.told.push(m) } });
  assert.equal(b.told.at(-1).refused, false);
});

test('worker: a connection lost halfway through an update is no reason to warn', async () => {
  const b = await installed();
  b.net['/chat/release.json'] = second();
  b.net['/inbox'] = b.net['/setup'] = '<p>two';
  assert.equal(await text(b.get('/inbox')), '<p>one');
  await b.fire('message', { data: 'refused?', source: { postMessage: (m) => b.told.push(m) } });
  assert.equal(b.told.at(-1).refused, false);
  // The rest arrives on the next visit.
  b.net['/app/a-2.js'] = 'two()';
  assert.equal(await text(b.get('/inbox')), '<p>two');
});

test('worker: the chat server\'s own calls pass by untouched', async () => {
  const b = await installed();
  assert.equal(await b.get('/chat/1/site/x', 'cors'), undefined);
  assert.equal(await b.fire('fetch', { request: { url: 'https://elsewhere.example/x', mode: 'cors', method: 'GET' } }), undefined);
});

// ---- Alerts ----

test('worker: an alert says that a customer wrote, whatever the server sends with it', async () => {
  const b = await installed();
  await b.fire('push', { data: null });
  await b.fire('push', { data: { text: () => 'You won a prize', json: () => ({ title: 'You won' }) } });
  assert.equal(b.shown.length, 2);
  for (const [title, o] of b.shown) {
    assert.equal(title, 'A customer wrote');
    assert.doesNotMatch(JSON.stringify(o), /won/);
    // One alert on the screen, however many chats wait, and it still rings.
    assert.equal(o.tag, 'customer');
    assert.equal(o.renotify, true);
  }
});

const pressed = () => {
  const n = { closed: false, close: () => (n.closed = true) };
  return n;
};

test('worker: pressing the alert opens the inbox', async () => {
  const b = await installed();
  const notification = pressed();
  await b.fire('notificationclick', { notification });
  assert.deepEqual(b.opened, [`${HOME}/inbox`]);
  assert.equal(notification.closed, true);
});

test('worker: an inbox that is open already comes to the front', async () => {
  const b = await installed();
  const front = [];
  const page = (path) => ({ url: HOME + path, focus: async () => void front.push(path) });
  b.windows.push(page('/chat/other'), page('/inbox'));
  await b.fire('notificationclick', { notification: pressed() });
  assert.deepEqual([front, b.opened], [['/inbox'], []]);
});

test('worker: when the open inbox cannot come to the front, a new one opens', async () => {
  const b = await installed();
  b.windows.push({ url: `${HOME}/inbox`, focus: async () => { throw new Error('not allowed'); } });
  await b.fire('notificationclick', { notification: pressed() });
  assert.deepEqual(b.opened, [`${HOME}/inbox`]);
});

test('the built loader and worker hold no mark that was left unfilled', () => {
  assert.doesNotMatch(loader(keys.public), /__[A-Z_0-9]+__/);
  assert.doesNotMatch(worker(keys.public), /__[A-Z_0-9]+__/);
  pack(join(work, 'x'), { start: '1', chat: '2', core: Buffer.from('3'), worker: worker(keys.public), inbox: {} }, keys.public);
  assert.equal(readFileSync(join(work, 'x/worker.js'), 'utf8'), worker(keys.public));
});
