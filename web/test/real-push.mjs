// One real alert, from the real server through Google to Chrome on this
// computer. It needs the internet, so run it by hand:
//
//   node web/test/real-push.mjs [folder for screenshots]
import { sleep } from './drive.mjs';
import { go, has, openChat, press, same, saysSent, setUp, world, write } from './world.mjs';

// The permission is stored the way a press on Allow stores it. One lent by
// the debugger does not hold once the inbox is closed.
const ALLOWED = { profile: { content_settings: { exceptions: { notifications: { 'http://127.0.0.1:8821,*': { setting: 1 } } } } } };
const w = await world('chrome', process.argv[2], { port: 8821, more: { online: true, preferences: ALLOWED } });
const b = w.browser;

await w.finish(async () => {
  await w.startServer();
  // Private windows take no alerts, so the owner uses the normal profile.
  const ownerCtx = { phone: false };
  const record = [];
  let owner;

  await w.step('Chrome gets an address from Google', async () => {
    ({ owner, line: w.line } = await setUp(w, ownerCtx));
    // Chrome's own record of what arrived and what the worker showed. The
    // list a page can ask for depends on macOS, which gives a Chrome
    // without windows no room on the screen.
    const blank = await b.open(ownerCtx, 'about:blank', { name: 'blank' });
    b.onEvent = (m) => m.method === 'BackgroundService.backgroundServiceEventReceived' && record.push(m.params.backgroundServiceEvent);
    for (const service of ['pushMessaging', 'notifications']) {
      await blank.call('BackgroundService.startObserving', { service });
      await blank.call('BackgroundService.setRecording', { service, shouldRecord: true });
    }
    await go(owner, 'devices');
    await owner.until('!!document.querySelector(".alerts .btn:not([disabled])")', 'the button');
    await owner.run(press('Turn on alerts'));
    await owner.until(has('Alerts are on'), 'the confirmation', 40000);
    return owner.run('navigator.serviceWorker.ready.then((r) => r.pushManager.getSubscription()).then((s) => new URL(s.endpoint).host)');
  });

  await w.step('with the inbox closed, the alert arrives and says only that a customer wrote', async () => {
    await owner.close();
    const cust = await b.open(await b.context(), w.SHOP, { name: 'customer' });
    await openChat(cust);
    await write(cust, 'Is the oval still there?');
    await saysSent(cust);
    const t = performance.now();
    // Google can take a minute to know a new address, and the server's
    // third try comes after that.
    const end = Date.now() + 90000;
    const shown = () => record.find((e) => e.eventName === 'Notification displayed');
    while (!shown() && Date.now() < end) await sleep(50);
    const ms = Math.round(performance.now() - t);
    same(record.slice(0, 3).map((e) => e.eventName), ['Push message received', 'Push event dispatched', 'Notification displayed']);
    const said = Object.fromEntries(shown().eventMetadata.map((m) => [m.key, m.value]));
    same([said.Title, said.Body], ['A customer wrote', 'Press to open your inbox.']);
    return `shown ${ms} ms after the message was stored`;
  });
});
