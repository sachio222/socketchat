// What a visitor's browser forgets, and when: after a day, at once when
// asked, or on leaving. And the owner's closed chats after a month.
//
//   node web/test/erase.mjs [chrome|firefox|webkit] [folder for screenshots]
import { button, go, has, lines, look, openChat, reply, ROOT, same, saysSent, sees, setUp, world, write } from './world.mjs';
import { sleep } from './drive.mjs';

const w = await world(process.argv[2] || 'chrome', process.argv[3], { port: 8895 });
const b = w.browser;
const HOUR = 3600;

// Lets a test move a browser's clock ahead, and say whether a tab is on screen.
const preload = 'Object.defineProperty(Document.prototype,"hidden",{get:()=>!!window.testHidden});const real=Date.now.bind(Date);Date.now=()=>{let s=0;try{s=Number(localStorage.getItem("test-ahead"))||0}catch{}return real()+s*1000};';
const ahead = (p, secs) => p.run(`localStorage.setItem('test-ahead', '${secs}')`);
const visit = async (ctx, name) => {
  const p = await b.open(ctx, w.SHOP, { name, preload });
  await button(p);
  return p;
};
/** The names of what this browser holds of a chat, on disk and in the tab. */
const holds = (p) => p.run(`(async()=>{
  const name='socketchat-'+document.querySelector('script[data-chat]').dataset.chat, found=[];
  if(sessionStorage.getItem(name))found.push('tab');
  if(!(await indexedDB.databases()).some(d=>d.name===name))return found;
  const db=await new Promise(ok=>{const r=indexedDB.open(name);r.onsuccess=()=>ok(r.result)});
  if(!db.objectStoreNames.contains('r')){db.close();return found}
  const keys=await new Promise(ok=>{const r=db.transaction('r').objectStore('r').getAllKeys();r.onsuccess=()=>ok(r.result)});
  db.close();
  return [...found,...keys.filter(k=>k[0]!=='_')]})()`);
const waitHolds = async (p, want) => {
  for (let i = 0; i < 100; i++) {
    if (JSON.stringify(await holds(p)) === JSON.stringify(want)) return;
    await sleep(100);
  }
  same(await holds(p), want);
};
const bar = (t) => `(${ROOT}?.querySelector('.keep')?.innerText||'').includes(${JSON.stringify(t)})`;
const hit = (p, t) => p.run(`(()=>{[...${ROOT}.querySelectorAll('.keep button')].find(e=>e.innerText.trim()===${JSON.stringify(t)}).click();return true})()`);
const chooseLeave = async (p) => {
  await p.until(bar('Forget this chat when I leave'), 'the choice');
  await p.run(`${ROOT}.querySelector('.keep input').click()`);
};
const nothing = `${ROOT}.querySelectorAll('.lines>*').length===0`;
/** On a shared computer the words say to stay, not to come back. */
const saysStay = (p) => p.until(`${ROOT}.querySelector('.note').innerText.startsWith('Sent. Keep this tab open')`, 'Sent, and keep the tab open');
const openLatest = async (owner, text) => {
  const at = `[...document.querySelectorAll('.item')].find(e=>e.innerText.includes(${JSON.stringify(text)}))`;
  await owner.until(`!!${at}`, `"${text}" in the list`);
  await owner.run(`${at}.click()`);
};
/** Opens the "waiting" list again, which a reply empties. */
const show = (owner, f) => owner.run(`document.querySelector('[data-f=${f}]').click()`);
const RINGS = 'A diamond ring, for a surprise';

await w.finish(async () => {
  await w.startServer();
  const { owner, line } = await setUp(w, await b.context(), { preload });
  w.line = line;
  await go(owner, 'chats');

  const ctx = await b.context();
  let cust;
  await w.step('a visit without a chat leaves nothing in the browser', async () => {
    cust = await visit(ctx, 'customer');
    await sleep(300);
    same(await cust.run('indexedDB.databases().then(l=>l.length)'), 0);
  });

  await w.step('a chat says when it erases itself', async () => {
    await openChat(cust);
    await write(cust, RINGS);
    await saysSent(cust);
    await cust.until(bar('This chat will be erased in 7 days'), 'the week');
    same(await holds(cust), ['customer', 'until']);
    await openLatest(owner, RINGS);
    await reply(owner, 'We keep secrets well');
    await sees(cust, 'We keep secrets well');
    await cust.until(bar('This chat will be erased in 24 hours'), 'the day');
    await look(cust, 'e1-day');
  });

  await w.step('an answer that arrives behind a closed window counts as unread', async () => {
    await cust.run(`${ROOT}.querySelector('.x').click()`);
    await reply(owner, 'Shall I put one aside?');
    await cust.until(bar('This chat will be erased in 7 days'), 'the week');
    await openChat(cust);
    await cust.until(bar('This chat will be erased in 24 hours'), 'the day');
  });

  await w.step('an answer in a tab behind other tabs counts as unread until someone looks', async () => {
    const turn = (on) => cust.run(`(()=>{window.testHidden=${on};document.dispatchEvent(new Event('visibilitychange'));return true})()`);
    await turn(true);
    await reply(owner, 'It stays here until Friday');
    await sees(cust, 'It stays here until Friday');
    await cust.until(bar('This chat will be erased in 7 days'), 'the week');
    await turn(false);
    await cust.until(bar('This chat will be erased in 24 hours'), 'the day');
  });

  await w.step('a day later the shop\'s page erases it, though nobody opens the chat', async () => {
    await ahead(cust, 23 * HOUR);
    await cust.go(w.SHOP);
    await button(cust);
    await sleep(300);
    same(await holds(cust), ['customer', 'until']);
    await ahead(cust, 25 * HOUR);
    await cust.go(w.SHOP);
    await button(cust);
    await waitHolds(cust, []);
    await openChat(cust);
    await sleep(500);
    same(await lines(cust), []);
    await ahead(cust, 0);
  });

  await w.step('with the chat open, it goes at the hour and the shop sees it closed', async () => {
    const p = await visit(await b.context(), 'open window');
    await openChat(p);
    await write(p, 'Open all day');
    await saysSent(p);
    await openLatest(owner, 'Open all day');
    await reply(owner, 'So are we');
    await sees(p, 'So are we');
    await p.until(bar('This chat will be erased in 24 hours'), 'the day');
    await ahead(p, 24 * HOUR + 5);
    await p.until(nothing, 'an empty window');
    await waitHolds(p, []);
    await owner.until(has('This chat is closed'), 'the note');
    await p.close();
  });

  await w.step('Erase asks once, then empties this browser and tells the shop', async () => {
    await cust.go(w.SHOP);
    await openChat(cust);
    await write(cust, 'Delete me');
    await saysSent(cust);
    await openLatest(owner, 'Delete me');
    await hit(cust, 'Erase');
    await cust.until(bar('This clears your side of the chat'), 'the question');
    await look(cust, 'e2-sure');
    await hit(cust, 'Keep it');
    same((await lines(cust)).length, 1);
    await hit(cust, 'Erase');
    await hit(cust, 'Erase chat');
    await cust.until(nothing, 'an empty window');
    await cust.until(`${ROOT}.querySelector('.note').innerText.includes('history still shows')`, 'what is left');
    await waitHolds(cust, []);
    await look(cust, 'e3-erased');
    await owner.until(has('This chat is closed'), 'the note');
    same(await owner.run(has('Delete me')), true);
    await write(cust, 'Somebody new');
    await saysSent(cust);
    same(await lines(cust), ['me: Somebody new']);
    await cust.close();
  });

  // One address may open only a few chats a minute; a new server counts anew.
  await w.stopServer();
  await w.startServer();
  const shared = await b.context();
  await w.step('a chat that forgets on leaving is never on the disk, and follows to the next page', async () => {
    cust = await visit(shared, 'shared computer');
    await openChat(cust);
    await cust.until(bar('Forget this chat when I leave'), 'the choice');
    await look(cust, 'e4-choice');
    await chooseLeave(cust);
    await cust.until(bar('Keep this tab open until you have your answer'), 'the advice');
    await look(cust, 'e4-chosen');
    await write(cust, 'Not at home');
    await saysStay(cust);
    same(await holds(cust), ['tab']);
    await cust.until(bar('This chat will be erased when you close this tab'), 'the promise');
    await look(cust, 'e5-leaving');
    await cust.go(`${w.SHOP}/another`);
    await openChat(cust);
    await sees(cust, 'Not at home');
    await openLatest(owner, 'Not at home');
    await reply(owner, 'Understood');
    await sees(cust, 'Understood');
    await write(cust, 'Thanks');
    await owner.until('document.querySelectorAll(".lines>.m").length===3', 'all three messages');
    same(await holds(cust), ['tab']);
  });

  await w.step('a copy of that tab cannot use its old keys', async () => {
    const old = await cust.run('Object.entries(sessionStorage).filter(([k])=>!k.endsWith("-seen"))');
    await write(cust, 'One more');
    await owner.until('document.querySelectorAll(".lines>.m").length===4', 'the next message');
    await cust.go(w.SHOP);
    await button(cust);
    await cust.run(`(()=>{for(const [k,v] of ${JSON.stringify(old)})sessionStorage.setItem(k,v);return true})()`);
    await openChat(cust);
    await waitHolds(cust, []);
    same(await lines(cust), []);
  });

  await w.step('a new tab knows nothing of it, and coming back later finds it gone', async () => {
    await chooseLeave(cust);
    await write(cust, 'Second secret');
    await saysStay(cust);
    await cust.go('about:blank');
    await sleep(200);
    const other = await visit(shared, 'someone else');
    await openChat(other);
    await sleep(500);
    same(await lines(other), []);
    same(await holds(other), []);
    await ahead(other, 90);
    await other.close();
    await cust.go(w.SHOP);
    await button(cust);
    same(await holds(cust), []);
    await openChat(cust);
    await sleep(500);
    same(await lines(cust), []);
    await cust.close();
  });

  await w.step('the shop chooses an hour, and the line says so', async () => {
    await go(owner, 'website');
    await owner.run('document.querySelector("#keep-hours [data-v=\\"1\\"]").click()');
    w.line = await owner.run('document.querySelector("pre").innerText');
    same(w.line.includes('data-keep-hours="1"'), true);
    await look(owner, 'e6-owner');
    const p = await visit(await b.context({ phone: true }), 'phone');
    await openChat(p);
    await p.until(bar('Forget this chat when I leave'), 'the choice');
    await look(p, 'e7-phone-choice');
    const edges = await p.run(`(()=>{const r=(q)=>${ROOT}.querySelector(q).getBoundingClientRect();const f=r('form input'),c=r('.keep input'),t=r('.keep label');return [Math.round(c.left-f.left), t.bottom+8<=r('form').top]})()`);
    same(edges, [0, true]);
    await write(p, 'For one hour');
    await saysSent(p);
    await go(owner, 'chats');
    await openLatest(owner, 'For one hour');
    await reply(owner, 'Quick then');
    await sees(p, 'Quick then');
    await p.until(bar('This chat will be erased in 60 minutes'), 'the hour');
    await look(p, 'e8-phone-hour');
    await p.close();
  });

  await w.step('closed chats leave the inbox after a month, and open ones stay', async () => {
    const count = async () => {
      const n = [];
      for (const f of ['waiting', 'answered', 'closed']) {
        await show(owner, f);
        n.push(await owner.run('document.querySelectorAll(".item").length'));
      }
      return n;
    };
    const before = await count();
    if (!before[2]) throw new Error('no closed chat to test with');
    await go(owner, 'devices');
    await look(owner, 'e9-devices');
    await ahead(owner, 31 * 24 * HOUR);
    await owner.go(`${w.HOME}/inbox`);
    await owner.until('!!document.querySelector("nav")', 'the inbox');
    await sleep(500);
    same(await count(), [before[0], before[1], 0]);
  });
});
