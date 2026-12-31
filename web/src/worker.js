// Runs beside the inbox once a device has opened it. It answers every page
// and script of the inbox from a copy that carries a valid release
// signature, so a changed file on the server never runs here.
//
// Two things no browser lets this enforce. The first visit comes straight
// from the server. And the browser itself fetches newer versions of this
// file from the server, so whoever controls the server can replace it.
const home = location.origin;
const STATE = 'inbox-state';
/*CHECK*/
const KINDS = {
  js: 'text/javascript; charset=utf-8',
  css: 'text/css; charset=utf-8',
  wasm: 'application/wasm',
  svg: 'image/svg+xml',
  png: 'image/png',
  woff2: 'font/woff2',
  webmanifest: 'application/manifest+json',
};
/** The page rules are set here, because a signature covers only the body. */
const rules = (path) => ({
  'content-type': KINDS[path.split('.')[1]] || 'text/html; charset=utf-8',
  'content-security-policy': `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self' ${home.replace('http', 'ws')}; worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
  'x-content-type-options': 'nosniff',
  'x-frame-options': 'DENY',
  'referrer-policy': 'no-referrer',
  'cross-origin-opener-policy': 'same-origin',
});

const read = async () => (await (await caches.open(STATE)).match('/state'))?.json();
const write = async (s) => (await caches.open(STATE)).put('/state', new Response(JSON.stringify(s)));

/** No answer says nothing about the release, so it is no reason to warn. */
class Away extends Error {}
async function load(path) {
  const r = await get(path).catch(() => null);
  if (!r?.ok) throw new Away('the server did not answer');
  return r;
}

async function update() {
  const had = await read();
  // On a hotel's sign-in page this fails too, and also without a warning.
  const r = await (await load('/chat/release.json')).json();
  try {
    const release = await check(r, had?.version || 0);
    if (release.version !== had?.version) {
      const box = await caches.open(`inbox-${release.version}`);
      await Promise.all(Object.entries(release.files.inbox).map(async ([path, sum]) => {
        const body = await (await load(path)).arrayBuffer();
        const got = new Uint8Array(await crypto.subtle.digest('SHA-256', body));
        if (`sha256-${btoa(String.fromCharCode(...got))}` !== sum) throw new Error(`${path} was changed`);
        await box.put(path, new Response(body, { headers: rules(path) }));
      }));
    }
    const older = release.version === had?.version ? had.older : had?.version;
    await write({ version: release.version, older, refused: false });
    const keep = [STATE, `inbox-${release.version}`, `inbox-${older}`];
    for (const k of await caches.keys()) if (!keep.includes(k)) await caches.delete(k);
  } catch (e) {
    if (had && !(e instanceof Away)) await write({ ...had, refused: true });
    throw e;
  }
}

/** Gives a newer release three seconds, then opens with what is here. */
let busy = null;
async function newest() {
  busy ||= update()
    .catch((e) => console.info(`The inbox kept its own copy: ${e.message}`))
    .finally(() => (busy = null));
  let timer;
  await Promise.race([busy, new Promise((ok) => (timer = setTimeout(ok, 3000)))]);
  clearTimeout(timer);
}

async function answer(path, page) {
  if (path === '/') return Response.redirect(`${home}/inbox`);
  if (page) await newest();
  const s = await read();
  for (const v of s ? [s.version, s.older] : []) {
    const hit = v && (await (await caches.open(`inbox-${v}`)).match(path));
    if (hit) return hit;
  }
  return new Response('This page is not part of your inbox, so it stayed closed.', {
    status: 404,
    headers: { 'content-type': 'text/plain' },
  });
}

addEventListener('install', (e) => e.waitUntil(update()));
addEventListener('activate', (e) => e.waitUntil(clients.claim()));
addEventListener('fetch', (e) => {
  const u = new URL(e.request.url);
  const page = e.request.mode === 'navigate';
  if (u.origin !== home || (!page && u.pathname.startsWith('/chat/'))) return;
  e.respondWith(answer(u.pathname, page));
});

// An alert carries nothing, and whatever a server puts in one is ignored.
// So a phone on the counter shows no customer's words.
addEventListener('push', (e) => e.waitUntil(registration.showNotification('A customer wrote', {
  body: 'Press to open your inbox.',
  icon: '/app/icon-192.png',
  tag: 'customer',
  renotify: true,
})));
addEventListener('notificationclick', (e) => {
  e.notification.close();
  e.waitUntil((async () => {
    const all = await clients.matchAll({ type: 'window', includeUncontrolled: true });
    const inbox = all.find((c) => new URL(c.url).pathname === '/inbox');
    try {
      if (inbox) return await inbox.focus();
    } catch {
      // It may not come to the front, so a new one opens.
    }
    await clients.openWindow(`${home}/inbox`);
  })());
});
addEventListener('message', (e) => {
  if (e.data === 'refused?') e.waitUntil(read().then((s) => e.source.postMessage({ refused: !!s?.refused })));
});
