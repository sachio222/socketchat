// Pastes one line, ships three later releases, and checks that the line
// still works and that every kind of wrong release is refused.
//
//   node web/test/updates.mjs [chrome|firefox|webkit] [folder for screenshots]
import { cpSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { makeTestKeys, pack, seal, sign, unpack } from '../lib.mjs';
import { button, go, has, inbox, look, openChat, ROOT, same, saysSent, setUp, web, world, write } from './world.mjs';
import { sleep } from './drive.mjs';

const kind = process.argv[2] || 'chrome';
const w = await world(kind, process.argv[3], { port: 8801 });
const b = w.browser;
const keys = makeTestKeys(join(web, 'test-keys'));
const strange = makeTestKeys(join(w.work, 'strange-keys'));
const DAY = 86400;
const folder = (n) => join(w.work, `release-${n}`);
const parts = unpack(join(web, 'dist'));

/** Release `n` differs from the others in every file a browser runs. */
function release(n, { key = 0, before, ...more } = {}) {
  const mark = (what) => Buffer.from(`\ndocument.documentElement.dataset.${what} = '${n}';\n`);
  // A custom section, which WebAssembly skips: name length 1, "r", then n.
  const core = Buffer.concat([parts.core, Buffer.from([0, 3, 1, 0x72, n])]);
  const js = Object.keys(parts.inbox).find((p) => /inbox-\w+\.js$/.test(p));
  const next = `/app/inbox-release${n}.js`;
  const files = Object.fromEntries(Object.entries(parts.inbox).map(([p, body]) => {
    if (p === js) return [next, Buffer.concat([body, mark('inbox')])];
    return [p, p.includes('.') ? body : Buffer.from(body.toString().replace(js, next))];
  }));
  pack(folder(n), {
    start: Buffer.concat([parts.start, mark('start')]),
    chat: Buffer.concat([parts.chat, mark('chat')]),
    core,
    worker: parts.worker,
    inbox: files,
  }, keys.public, before && folder(before));
  sign(folder(n), keys.private[key], { version: 100 + n, ...more });
}
const ship = async (n) => {
  await w.stopServer();
  await w.startServer(folder(n));
};
const served = (n) => JSON.parse(readFileSync(join(folder(n), 'chat/release.json'), 'utf8'));
const body = (r) => JSON.parse(Buffer.from(r.body, 'base64'));
const mark = (p, what) => p.run(`document.documentElement.dataset.${what} || ''`);
const customer = (ctx, name, more) => b.open(ctx, w.SHOP, { name, ...more });

/** The button has to stay away, and the page's console has to say why. */
async function hidden(p, why) {
  const end = Date.now() + 8000;
  while (!p.said.some((t) => t.includes('Socketchat is hidden')) && Date.now() < end) await sleep(40);
  same(await p.run(`!!${ROOT}`), false);
  const said = p.said.find((t) => t.includes('Socketchat is hidden')) || '';
  if (!said || !said.includes(why)) throw new Error(`the page said "${said}"`);
}

await w.finish(async () => {
  release(1);
  await w.startServer(folder(1));
  const [ownerCtx, custCtx] = [await b.context(), await b.context()];
  let owner;
  let cust;

  await w.step('release 1: the line is pasted once, and the chat works', async () => {
    const s = await setUp(w, ownerCtx);
    owner = s.owner;
    w.line = s.line;
    cust = await customer(custCtx, 'customer');
    await openChat(cust);
    same([await mark(cust, 'start'), await mark(cust, 'chat')], ['1', '1']);
    await write(cust, 'Written on release 1');
    await saysSent(cust);
    await owner.run('navigator.serviceWorker.ready.then(()=>true)');
  });

  for (const n of [2, 3, 4]) {
    await w.step(`release ${n}: the same line runs the new code, and the chat goes on`, async () => {
      // Opened before the update, with the chat still closed.
      const early = await customer(custCtx, 'a page from before the update');
      await button(early);
      // The spare key signs the last one, as if the first had been lost.
      release(n, { before: n - 1, key: n === 4 ? 1 : 0 });
      await ship(n);
      await early.run(`${ROOT}.querySelector('.launch').click()`);
      await early.until(`document.documentElement.dataset.chat==='${n - 1}'`, 'the code that page was opened with');
      await early.close();
      await cust.go(w.SHOP);
      await openChat(cust);
      same([await mark(cust, 'start'), await mark(cust, 'chat')], [String(n), String(n)]);
      await write(cust, `Written on release ${n}`);
      await saysSent(cust);
      await owner.go(`${w.HOME}/inbox`);
      same(await mark(owner, 'inbox'), String(n));
      await owner.until('!!document.querySelector(".item")', 'the chat');
      await owner.run('document.querySelector(".item").click()');
      await owner.until(has(`Written on release ${n}`), 'the newest message');
      same((await inbox(owner)).length, n);
    });
  }

  // ---- Refusals, on the page of someone who never came before ----

  const wrong = (name, why, swap) =>
    w.step(`refused: ${name}`, async () => {
      const before = b.problems.length;
      const p = await customer(await b.context(), name, { swap });
      await hidden(p, why);
      same(await mark(p, 'start'), '');
      await p.close();
      // The browser may report the refusal as an error, which is the point.
      b.problems.splice(before);
    });
  const instead = (r) => ({ url: '*/chat/release.json', type: 'application/json', body: JSON.stringify(r) });
  const good = served(4);
  await wrong('a signature from another release', 'does not match', instead({ ...good, sig: served(3).sig }));
  await wrong('no signature', '', instead({ key: good.key, body: good.body }));
  await wrong('a changed file list under a real signature', 'does not match', instead({ ...good, body: Buffer.from(JSON.stringify({ ...body(good), version: 999 })).toString('base64') }));
  await wrong('a key the line does not carry', 'does not match', instead(seal(body(good), 0, strange.private[0])));
  await wrong('a key number the line does not know', 'unknown key', instead({ ...good, key: 2 }));
  await wrong('an altered start script', 'missing or changed', { url: '*/chat/f/start-*.js', type: 'text/javascript', body: 'document.documentElement.dataset.start="evil"' });
  await wrong('a release past its end date', 'ran out', instead(seal({ ...body(good), until: Math.floor(Date.now() / 1000) - DAY }, 0, keys.private[0])));

  await w.step('refused: an altered chat script', async () => {
    const before = b.problems.length;
    const swap = { url: '*/chat/f/chat-*.js', type: 'text/javascript', body: 'document.documentElement.dataset.chat="evil"' };
    const p = await customer(await b.context(), 'altered chat', { swap });
    await button(p);
    await p.run(`${ROOT}.querySelector('.launch').click()`);
    await sleep(1200);
    same([await mark(p, 'chat'), await p.run(`!!${ROOT}.querySelector('.panel')`)], ['', false]);
    await p.close();
    b.problems.splice(before);
  });

  await w.step('refused: an older signed release, in a browser that ran a newer one', async () => {
    await ship(2);
    await cust.go(w.SHOP);
    await hidden(cust, 'older than what this browser already ran');
    await owner.go(`${w.HOME}/inbox`);
    same(await mark(owner, 'inbox'), '4');
  });

  await w.step('known limit: someone who never came before still gets that older release', async () => {
    const p = await customer(await b.context(), 'first-time visitor');
    await openChat(p);
    same(await mark(p, 'chat'), '2');
    await p.close();
  });

  // ---- The inbox, once a device has opened it ----

  await w.step('the installed inbox runs its own copy when the server\'s files were changed', async () => {
    cpSync(folder(4), folder('changed'), { recursive: true });
    const evil = 'document.documentElement.dataset.inbox="evil"';
    for (const f of ['app/inbox-release4.js', 'inbox.html']) {
      writeFileSync(join(folder('changed'), f), f.endsWith('.js') ? evil : `<!doctype html><script src="/app/inbox-release4.js"></script>`);
      rmSync(join(folder('changed'), `${f}.br`));
    }
    // A higher version with a signature that does not fit.
    writeFileSync(join(folder('changed'), 'chat/release.json'), JSON.stringify({ ...good, body: Buffer.from(JSON.stringify({ ...body(good), version: 200 })).toString('base64') }));
    await ship('changed');
    await owner.go(`${w.HOME}/inbox`);
    same(await mark(owner, 'inbox'), '4');
    await owner.until('!!document.querySelector("nav")', 'the inbox');
    await go(owner, 'devices');
    await owner.until(has('code without a valid signature'), 'the warning');
    await look(owner, 'u1-refused-update');
    // A new device has no copy yet. This is what no browser can prevent.
    const fresh = await b.open(await b.context(), `${w.HOME}/inbox`, { name: 'a new device' });
    same(await mark(fresh, 'inbox'), 'evil');
    await fresh.close();
  });

  await w.step('the installed inbox opens no page that is not part of it', async () => {
    const before = b.problems.length;
    const r = await owner.run(`fetch('/worker.js').then(r=>r.status)`);
    same(r, 404);
    await owner.go(`${w.HOME}/chat/1.js`);
    same(await owner.run('document.body.innerText'), 'This page is not part of your inbox, so it stayed closed.');
    b.problems.splice(before);
  });

  await w.step('with the server off, the installed inbox still opens and shows the chats', async () => {
    await w.stopServer();
    await owner.go(`${w.HOME}/inbox`);
    same(await mark(owner, 'inbox'), '4');
    await w.startServer(folder(4));
    await owner.until('!!document.querySelector(".item")', 'the chat', 40000);
    await cust.go(w.SHOP);
    await openChat(cust);
    same(await mark(cust, 'chat'), '4');
  });
});
