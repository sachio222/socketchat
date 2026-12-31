// Turns alerts on, writes as a customer, and counts what a push company
// would get. The browser's side of that company and the company itself are
// stand-ins here, so nothing leaves this computer:
//
//   cargo build --locked -p socketchat-web-server --example practice
//   node web/test/alerts.mjs [chrome|firefox|webkit] [folder for screenshots]
import { dirname, join } from 'node:path';
import { sleep } from './drive.mjs';
import { go, has, IPHONE, look, openChat, press, same, saysSent, setUp, web, world, write } from './world.mjs';

const kind = process.argv[2] || 'chrome';
const w = await world(kind, process.argv[3], { port: 8811, server: join(dirname(web), 'target/debug/examples/practice') });
const b = w.browser;

/** The browser's part of a push company. It outlives a reload. */
const PUSH = `(() => {
  if (!window.ServiceWorkerRegistration) return;
  const read = () => JSON.parse(localStorage.getItem('test-push') || '{"asked":0,"n":0,"permission":"default","answer":"granted"}');
  const set = (o) => { const s = { ...read(), ...o }; localStorage.setItem('test-push', JSON.stringify(s)); return s; };
  window.testPush = { read, set };
  const text = (b) => btoa(String.fromCharCode(...new Uint8Array(b)));
  const bytes = (t) => Uint8Array.from(atob(t), (c) => c.charCodeAt(0));
  const wrap = (s) => s && { endpoint: s.endpoint, options: { applicationServerKey: bytes(s.key).buffer }, unsubscribe: async () => { set({ sub: null }); return true; } };
  window.Notification = class {
    static get permission() { return read().permission; }
    static async requestPermission() { set({ asked: read().asked + 1 }); return read().permission; }
  };
  window.PushManager = class {};
  Object.defineProperty(ServiceWorkerRegistration.prototype, 'pushManager', { get: () => ({
    getSubscription: async () => wrap(read().sub),
    subscribe: async ({ userVisibleOnly, applicationServerKey }) => {
      const s = read();
      set({ asked: s.asked + 1, inPress: window.event?.type === 'click', visible: userVisibleOnly });
      if (s.permission !== 'granted') set({ permission: s.answer });
      if (read().permission !== 'granted') throw new DOMException('no', 'NotAllowedError');
      const key = text(applicationServerKey);
      if (s.sub && s.sub.key !== key) throw new DOMException('another key', 'InvalidStateError');
      return wrap(set({ n: s.n + 1, sub: { endpoint: 'https://fcm.googleapis.com/fcm/send/device-' + (s.n + 1), key } }).sub);
    },
  }) });
  // Without a screen, browsers hide a page once another one gets typing.
  document.hasFocus = () => !window.away;
  Object.defineProperty(document, 'hidden', { get: () => !!window.away });
})();`;
const push = (p) => p.run('testPush.read()');
const alerts = () => w.printed.split('\n').filter((l) => l.startsWith('ALERT ')).map((l) => l.split('/').pop());
/** Waits for alert number `n`, then a little longer for one too many. */
async function alerted(n, to) {
  const end = Date.now() + 5000;
  while (alerts().length < n && Date.now() < end) await sleep(40);
  await sleep(400);
  same(alerts().length, n);
  if (to) same(alerts().at(-1), to);
}
const leave = (p, away) => p.run(`(()=>{window.away=${away};dispatchEvent(new Event('${away ? 'blur' : 'focus'}'))})()`);

await w.finish(async () => {
  await w.startServer();
  const [ownerCtx, custCtx] = [await b.context(), await b.context()];
  let owner;
  let cust;
  const say = async (text) => {
    await write(cust, text);
    await saysSent(cust);
  };
  const inbox = async (more = {}) => {
    const p = await b.open(ownerCtx, `${w.HOME}/inbox`, { name: 'owner', preload: PUSH, ...more });
    await p.until('!!document.querySelector("nav")', 'the inbox');
    return p;
  };

  await w.step('nothing asks for permission until the button is pressed', async () => {
    ({ owner, line: w.line } = await setUp(w, ownerCtx, { preload: PUSH }));
    await go(owner, 'devices');
    await owner.until('!!document.querySelector(".alerts .btn:not([disabled])")', 'the button');
    same((await push(owner)).asked, 0);
    same(await owner.run(has('answer while they are still there')), true);
    await look(owner, 'a1-off');
  });

  await w.step('the button turns alerts on, inside the press itself', async () => {
    await owner.run(press('Turn on alerts'));
    await owner.until(has('Alerts are on'), 'the confirmation');
    const s = await push(owner);
    same([s.asked, s.inPress, s.visible, atob(s.sub.key).length], [1, true, true, 65]);
    await look(owner, 'a2-on');
  });

  await w.step('one alert for a new chat, and no more until it is opened', async () => {
    cust = await b.open(custCtx, w.SHOP, { name: 'customer' });
    await openChat(cust);
    await say('hi');
    await alerted(1, 'device-1');
    await say('are you there?');
    await alerted(1);
  });

  await w.step('no alert for the chat on screen, and one after the owner looks away', async () => {
    await go(owner, 'chats');
    await owner.run('document.querySelector(".item").click()');
    await owner.until(has('Post-quantum encrypted'), 'the chat');
    await sleep(300);
    await say('you see this one');
    await alerted(1);
    await leave(owner, true);
    await sleep(300);
    await say('and not this one');
    await alerted(2);
    await leave(owner, false);
    await sleep(300);
    await go(owner, 'devices');
    await sleep(300);
    await say('on another page');
    await alerted(3);
  });

  await w.step('a reload keeps alerts on and asks for nothing', async () => {
    await owner.go(`${w.HOME}/inbox`);
    await owner.until('!!document.querySelector("nav")', 'the inbox');
    await go(owner, 'devices');
    await owner.until(has('Alerts are on'), 'the setting');
    await sleep(500);
    same((await push(owner)).asked, 1);
  });

  await w.step('with the inbox closed, a customer still reaches the owner', async () => {
    await go(owner, 'chats');
    await owner.run('document.querySelector(".item").click()');
    await sleep(400);
    await owner.close();
    await sleep(400);
    await say('is anyone there?');
    await alerted(4, 'device-1');
  });

  await w.step('an address made for another server key is replaced without a press', async () => {
    const p = await inbox({ preload: `${PUSH}if(location.pathname==='/inbox'&&!sessionStorage.x){sessionStorage.x=1;testPush.set({sub:{...testPush.read().sub,key:btoa('x'.repeat(65))}})}` });
    await p.until('testPush.read().n===2', 'the new address');
    same(atob((await push(p)).sub.key).length, 65);
    await p.run('document.querySelector(".item").click()');
    await sleep(500);
    await p.close();
    await say('after the new key');
    await alerted(5, 'device-2');
  });

  await w.step('when the push company drops an address, the inbox gets a new one', async () => {
    owner = await inbox({ preload: `${PUSH}if(location.pathname==='/inbox'&&!sessionStorage.x){sessionStorage.x=1;const s=testPush.read().sub;testPush.set({sub:{...s,endpoint:s.endpoint+'-gone'}})}` });
    await owner.run('document.querySelector(".item").click()');
    await sleep(500);
    await go(owner, 'devices');
    await sleep(400);
    await say('to an address that died');
    // Three tries, because a new address can be called gone at first.
    await alerted(8, 'device-2-gone');
    await owner.until('testPush.read().n===3', 'the new address');
    await owner.until(has('Alerts are on'), 'the setting');
    await go(owner, 'chats');
    await owner.run('document.querySelector(".item").click()');
    await sleep(400);
    await go(owner, 'devices');
    await sleep(400);
    await say('to the new one');
    await alerted(9, 'device-3');
  });

  await w.step('Turn off stops them', async () => {
    await go(owner, 'chats');
    await owner.run('document.querySelector(".item").click()');
    await sleep(300);
    await go(owner, 'devices');
    await owner.run(press('Turn off'));
    await owner.until(press('Turn on alerts').replace('b?.click();', ''), 'the button');
    same((await push(owner)).sub, null);
    await say('nobody hears this');
    await alerted(9);
    same((await push(owner)).n, 3);
  });

  await w.step('a blocked, an old and an iPhone browser say what to do', async () => {
    await owner.run('testPush.set({permission:"default",answer:"denied"})');
    await owner.run(press('Turn on alerts'));
    await owner.until(has('allow notifications'), 'the advice for a blocked page');
    same(await owner.run('!!document.querySelector(".alerts .btn")'), false);
    await look(owner, 'a3-blocked');
    await owner.close();
    for (const [name, preload, text] of [
      ['a4-unsupported', `${PUSH}delete window.PushManager;`, 'keep this page open'],
      ['a5-iphone', PUSH + IPHONE, 'Add to Home Screen'],
    ]) {
      const p = await inbox({ preload });
      await go(p, 'devices');
      await p.until(has(text), 'the advice');
      same(await p.run('!!document.querySelector(".alerts .btn")'), false);
      await look(p, name);
      await p.close();
    }
  });

  await w.step('the alerts box fits a phone', async () => {
    const other = await b.context({ phone: true });
    const p = await inbox();
    await go(p, 'devices');
    await p.until(press('Add a phone'), 'the button');
    await p.until('!!document.querySelector(".qr path")', 'the code');
    await p.run(press('Copy the link'));
    const phone = await b.open(other, await p.until('window.copied', 'the link'), { name: 'phone', preload: PUSH });
    await phone.run(press('Open it here'));
    await p.until(press('Allow'), 'the question');
    await phone.until('!!document.querySelector("nav")', 'the inbox');
    await go(phone, 'devices');
    await phone.until('!!document.querySelector(".alerts .btn:not([disabled])")', 'the button');
    await phone.run('document.querySelector(".alerts").scrollIntoView({block:"center"})');
    await look(phone, 'a6-phone-off');
    await phone.run(press('Turn on alerts'));
    await phone.until(has('Alerts are on'), 'the confirmation');
    await phone.run('document.querySelector(".alerts").scrollIntoView({block:"center"})');
    await look(phone, 'a7-phone-on');
    // Removing the device removes its address with it.
    const before = alerts().length;
    await p.run(press('Remove'));
    await phone.until(has('This device was removed'), 'the removal');
    await go(p, 'chats');
    await p.run('document.querySelector(".item").click()');
    await sleep(300);
    await go(p, 'devices');
    await sleep(300);
    await say('after the removal');
    await alerted(before);
  });
});
