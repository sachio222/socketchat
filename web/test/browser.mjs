// The whole chat in a real browser: an owner, a phone and customers, each
// with storage of their own, against the real server.
//
//   node web/test/browser.mjs [chrome|firefox|webkit] [folder for screenshots]
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { sleep } from './drive.mjs';
import { customerTypes, draft, go, has, inbox, IPHONE, lines, look, openChat, press, reply, ROOT, same, saysSent, sees, setUp, shopTypes, web, world, write } from './world.mjs';

const kind = process.argv[2] || 'chrome';
const w = await world(kind, process.argv[3], { port: 8871 });
const b = w.browser;
let line;

/** Opens the shop, and pastes the line on its first visit. */
const shopPage = async (ctx, name, more = {}) => {
  const p = await b.open(ctx, w.SHOP, { name, ...more });
  if (await p.run('!document.getElementById("f").hidden')) {
    await p.run(`(()=>{document.getElementById('t').value=${JSON.stringify(line)};document.getElementById('f').requestSubmit()})()`);
    await p.until('document.getElementById("f")?.hidden', 'the shop to take the line');
  }
  return p;
};

await w.finish(async () => {
  await w.startServer();
  const [ownerCtx, phoneCtx, custCtx] = [await b.context(), await b.context({ phone: true }), await b.context()];
  let owner;
  let phone;
  let cust;

  await w.step('the setup link makes an inbox and leaves the address bar', async () => {
    ({ owner, line } = await setUp(w, ownerCtx));
    same(await owner.run('location.hash'), '');
    await look(owner, '01-setup');
  });

  await w.step('the pasted line shows a button, and the chat loads only when opened', async () => {
    cust = await shopPage(custCtx, 'customer');
    await cust.until(`!!${ROOT}?.querySelector('.launch')`, 'the chat button');
    const chatFiles = () => cust.requests.filter((u) => u.includes('/chat/f/')).length;
    same(chatFiles(), 1);
    await look(cust, '02-shop');
    const t = await cust.run('performance.now()');
    await openChat(cust);
    const ms = Math.round((await cust.run('performance.now()')) - t);
    await cust.until(`${ROOT}.querySelector('.panel').dataset.phase==='ready'`, 'the connection');
    const ready = Math.round((await cust.run('performance.now()')) - t);
    same(chatFiles(), 3);
    await look(cust, '03-chat-open');
    return `window in ${ms} ms, connected in ${ready} ms`;
  });

  await w.step('the inbox says the chat is on for that website', () => owner.until(has(`Chat is on for ${new URL(w.SHOP).host}`), 'the home website'));

  await w.step('a question reaches the inbox and the answer comes back', async () => {
    const t = performance.now();
    await write(cust, 'Can you make the oval in a size 6?');
    await saysSent(cust);
    const ms = Math.round(performance.now() - t);
    await go(owner, 'chats');
    await owner.until(has('Visitor 1'), 'the new chat');
    await owner.run('document.querySelector(".item").click()');
    await owner.until(has('Post-quantum encrypted'), 'the encryption mark');
    same(await cust.run(shopTypes), false);
    await draft(owner, 'We can. When do you need it?');
    await cust.until(shopTypes, 'the shop typing');
    same(await cust.run(`${ROOT}.querySelector('.dots').getAttribute('aria-label')`), 'Marlowe Rings is typing');
    same(await cust.run(`${ROOT}.querySelector('.note').innerText`), '');
    await look(cust, '04-shop-typing');
    await owner.key('Enter');
    await sees(cust, 'We can. When do you need it?');
    same(await cust.run(shopTypes), false);
    await look(cust, '04-chat-answered');
    await look(owner, '05-inbox');
    return `first message stored ${ms} ms after Enter`;
  });

  await w.step('the owner sees a customer typing, until the field is empty or nothing more comes', async () => {
    await owner.run(press('Answered'));
    await draft(cust, 'It is for');
    await owner.until(customerTypes, 'the customer typing');
    same(await owner.run('document.querySelector(".item p").innerText'), 'Typing…');
    same(await owner.run('document.querySelector(".chat .dots").getAttribute("aria-label")'), 'Visitor 1 is typing');
    await look(owner, '05-customer-typing');
    await draft(cust, '');
    await owner.until(`!(${customerTypes})`, 'the end of it', 2000);
    await draft(cust, 'It is');
    await owner.until(customerTypes, 'the customer typing again');
    const t = performance.now();
    await owner.until(`!(${customerTypes})`, 'the end of it', 9000);
    const quiet = Math.round((performance.now() - t) / 100) / 10;
    await draft(cust, ' for');
    await owner.until(customerTypes, 'the customer going on');
    await draft(cust, '');
    await owner.until(`!(${customerTypes})`, 'the end of it', 2000);
    same(await inbox(owner), ['them: Can you make the oval in a size 6?', 'me: We can. When do you need it?']);
    return `gone ${quiet} s after the last key`;
  });

  await w.step('the dots hold still for someone who turned motion off', async () => {
    const moves = `getComputedStyle(${ROOT}.querySelector('.dots i')).animationName!=='none'`;
    await draft(owner, 'Just');
    await cust.until(shopTypes, 'the shop typing');
    same(await cust.run(moves), true);
    await cust.call('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
    same(await cust.run(moves), false);
    await cust.call('Emulation.setEmulatedMedia', { features: [] });
    await draft(owner, '');
    await cust.until(`!(${shopTypes})`, 'the end of it', 2000);
  }, 'slow');

  await w.step('a page reload keeps the chat', async () => {
    await cust.go(w.SHOP);
    await openChat(cust);
    await sees(cust, 'We can. When do you need it?');
    same(await lines(cust), ['me: Can you make the oval in a size 6?', 'them: We can. When do you need it?']);
  });

  let second;
  await w.step('two tabs show one chat, and each can write once', async () => {
    second = await shopPage(custCtx, 'second tab');
    await openChat(second);
    await sees(second, 'We can. When do you need it?');
    await draft(second, 'June 12th');
    await owner.until(customerTypes, 'typing in the second tab');
    await second.key('Enter');
    await sees(cust, 'June 12th');
    await write(cust, 'It is a surprise');
    await sees(second, 'It is a surprise');
    await owner.until(has('It is a surprise'), 'both messages');
    same((await inbox(owner)).slice(-2), ['them: June 12th', 'them: It is a surprise']);
  });

  await w.step('when the tab in charge freezes, the other takes over and nothing is sent twice', async () => {
    await cust.call('Page.setWebLifecycleState', { state: 'frozen' });
    await write(second, 'Sent while the first tab sleeps');
    await owner.until(has('Sent while the first tab sleeps'), 'the message', 20000);
    await cust.call('Page.setWebLifecycleState', { state: 'active' });
    await sleep(1500);
    await write(cust, 'And from the first tab again');
    await owner.until(has('And from the first tab again'), 'the message after waking', 20000);
    const all = await inbox(owner);
    same(all.length, new Set(all).size);
    same(all.length, 6);
  }, 'freeze');
  await second.close();

  await w.step('a phone joins with the link once the numbers match', async () => {
    await go(owner, 'devices');
    await owner.until(press('Add a phone'), 'the button');
    await owner.until('!!document.querySelector(".qr path")', 'the QR code');
    await look(owner, '06-add-device');
    await owner.run(press('Copy the link'));
    const url = await owner.until('window.copied', 'the link');
    phone = await b.open(phoneCtx, url, { name: 'phone', preload: IPHONE });
    await phone.until(has('Open your inbox here?'), 'the choice of place');
    same(await phone.run(has('Add to Home Screen')), true);
    await look(phone, '07-phone-link');
    await phone.run(press('Stay in this browser'));
    const num = await phone.until('document.querySelector(".num")?.innerText', 'the number');
    await look(phone, '08-phone-waiting');
    await owner.until(`document.querySelector(".alert .num")?.innerText===${JSON.stringify(num)}`, 'the same number');
    await look(owner, '09-allow-device');
    await owner.run(press('Allow'));
    await phone.until('!!document.querySelector("nav")', 'the inbox');
    same(await phone.run('location.hash'), '');
    const again = await b.open(await b.context(), url, { name: 'someone with a photo of the code' });
    await again.until(press('Open it here'), 'the button');
    await again.until(has('already used'), 'the refusal');
    await look(again, '10-link-used');
    await again.close();
  });

  await w.step('the phone gets the next message and can answer', async () => {
    await write(cust, 'Do you ship abroad?');
    await phone.until(has('Do you ship abroad?'), 'the message', 20000);
    await look(phone, '11-phone-list');
    await phone.run('document.querySelector(".item").click()');
    await reply(phone, 'Not yet, sorry.');
    await sees(cust, 'Not yet, sorry.');
    await draft(cust, 'Never');
    await phone.until(customerTypes, 'the customer typing');
    await look(phone, '12-phone-chat');
    await draft(cust, '');
    await phone.run('document.querySelector(".back").click()');
    for (const t of ['website', 'devices']) {
      await go(phone, t);
      await look(phone, `12-phone-${t}`);
    }
    const margin = await phone.run('document.querySelector(".wrap h1").getBoundingClientRect().left');
    same(margin, 10);
    await go(phone, 'chats');
    await go(owner, 'chats');
    await owner.run(press('Answered'));
    await owner.run('document.querySelector(".item").click()');
    await owner.until(has('Not yet, sorry.'), 'the other device\'s answer');
  });

  await w.step('a removed phone gets nothing more', async () => {
    await go(owner, 'devices');
    await owner.run(press('Remove'));
    await phone.until(has('This device was removed'), 'the removal', 20000);
    await look(phone, '13-phone-removed');
    await write(cust, 'After the phone was removed');
    await saysSent(cust);
    await go(owner, 'chats');
    await owner.run(press('Waiting'));
    await owner.run('document.querySelector(".item").click()');
    await owner.until(has('After the phone was removed'), 'the message');
    same(await phone.run(has('After the phone was removed')), false);
  });

  await w.step('with the server stopped, messages wait and then arrive once', async () => {
    const held = (await inbox(owner)).length;
    await w.stopServer();
    await owner.until(has('Not connected'), 'the notice');
    await write(cust, 'Written with the server off');
    await cust.until(`${ROOT}.querySelector('.note').innerText.startsWith('Not sent yet')`, 'Not sent yet');
    await look(cust, '14-offline');
    const before = b.problems.length;
    const other = await b.open(await b.context(), w.SHOP, { name: 'new visitor' });
    await other.run(`(()=>{document.getElementById('t').value=${JSON.stringify(line)};document.getElementById('f').requestSubmit()})()`);
    await sleep(800);
    same(await other.run(`!!${ROOT}`), false);
    await other.close();
    // Its pasted line found no server, which browsers report.
    b.problems.splice(before);
    await w.startServer();
    await owner.until(has('Written with the server off'), 'the message', 40000);
    await saysSent(cust, 40000);
    same((await inbox(owner)).length, held + 1);
  });

  await w.step('a closed chat says so, and the next message starts a new one', async () => {
    await owner.run(press('Close chat'));
    await cust.until(`${ROOT}.querySelector('.lines').innerText.includes('The shop closed this chat')`, 'the note');
    await write(cust, 'One more thing');
    await owner.run(press('Waiting'));
    await owner.until(has('Visitor 2'), 'the new chat');
  });

  await w.step('markup in a message or a shop name is shown as text', async () => {
    const x = '<img src=x onerror="window.hacked=1"><b>bold</b>';
    await write(cust, x);
    await owner.until('!!document.querySelector(".item")', 'the chat');
    await owner.run('document.querySelector(".item").click()');
    await owner.until(has(x), 'the text itself');
    same(await owner.run('window.hacked===undefined'), true);
    same(await cust.run('window.hacked===undefined'), true);
  });

  await w.step('keyboard: Escape closes the chat and returns to the button', async () => {
    await cust.run(`${ROOT}.querySelector('form input').focus()`);
    await cust.key('Escape');
    same(await cust.run(`${ROOT}.querySelector('.panel').hidden && ${ROOT}.activeElement===${ROOT}.querySelector('.launch')`), true);
  });

  await w.step('altered chat code does not run', async () => {
    const before = b.problems.length;
    const swap = { url: '*/chat/f/chat-*.js', type: 'text/javascript', body: 'window.hacked=1' };
    const p = await shopPage(await b.context(), 'altered script', { swap });
    await p.until(`!!${ROOT}?.querySelector('.launch')`, 'the button');
    await p.run(`${ROOT}.querySelector('.launch').click()`);
    await sleep(1200);
    same(await p.run('window.hacked===undefined'), true);
    same(await p.run(`!!${ROOT}.querySelector('.panel')`), false);
    await p.close();
    // Chrome reports the refusal as an error, which is the point here.
    b.problems.splice(before);
  });

  await w.step('altered encryption does not run, and the customer is told', async () => {
    const before = b.sent.length;
    const { files } = JSON.parse(readFileSync(join(web, 'dist/manifest.json'), 'utf8'));
    const wasm = readFileSync(join(web, 'dist/chat/f', files.core[0]));
    wasm[wasm.length - 50] ^= 1;
    const p = await shopPage(await b.context(), 'altered encryption', { swap: { url: '*/chat/f/core-*.wasm', type: 'application/wasm', body: wasm } });
    await openChat(p);
    await p.until(`${ROOT}.querySelector('.note').innerText.includes('The chat didn\\'t open')`, 'the refusal');
    same(await p.run(`${ROOT}.querySelector('form').hidden`), true);
    same(b.sent.length, before);
    await look(p, '15-altered');
    await p.close();
  });

  await w.step('the chat fits a small phone', async () => {
    const p = await shopPage(await b.context({ phone: true }), 'customer on a phone');
    await look(p, '16-shop-phone');
    await openChat(p);
    await write(p, 'Are you open on Saturday?');
    await saysSent(p);
    await p.run(`${ROOT}.querySelector('.pq').click()`);
    await look(p, '17-chat-phone');
    await p.close();
  });

  await w.step('a reply half written for one customer stays in that chat', async () => {
    const field = 'document.querySelector(".chat form input").value';
    const pick = (n) => owner.run(`[...document.querySelectorAll('.item')].find(i=>i.innerText.includes('Visitor ${n}')).click()`);
    await owner.until('document.querySelectorAll(".item").length===2', 'two waiting chats');
    await pick(2);
    await draft(owner, 'Your ring is ready');
    await cust.until(shopTypes, 'the shop typing');
    await pick(3);
    same(await owner.run(field), '');
    await cust.until(`!(${shopTypes})`, 'the end of it', 2000);
    await go(owner, 'devices');
    await go(owner, 'chats');
    await pick(2);
    same(await owner.run(field), 'Your ring is ready');
    await draft(owner, '');
  });

  await w.step('on a processor slowed 6 times and a 1.6 Mbit/s line', async () => {
    const p = await shopPage(await b.context({ phone: true }), 'slow customer');
    await p.call('Network.setCacheDisabled', { cacheDisabled: true });
    await p.call('Emulation.setCPUThrottlingRate', { rate: 6 });
    await p.call('Network.emulateNetworkConditions', { offline: false, latency: 150, downloadThroughput: 200000, uploadThroughput: 93750 });
    await p.go(w.SHOP);
    await p.until(`!!${ROOT}?.querySelector('.launch')`, 'the button', 30000);
    const t = performance.now();
    await p.run(`${ROOT}.querySelector('.launch').click()`);
    await p.until(`!!${ROOT}.querySelector('.panel')&&!${ROOT}.querySelector('.panel').hidden`, 'the window', 30000);
    const shown = Math.round(performance.now() - t);
    await p.until(`${ROOT}.querySelector('.panel').dataset.phase==='ready'`, 'the connection', 60000);
    const ready = Math.round(performance.now() - t);
    const before = performance.now();
    await write(p, 'Is this quick enough?');
    await saysSent(p, 30000);
    const stored = Math.round(performance.now() - before);
    await p.close();
    return `window ${shown} ms, ready ${ready} ms, first message stored ${stored} ms`;
  }, 'slow');

  await w.step('no words left any browser unlocked', () => {
    const words = ['size 6', 'surprise', 'June 12th', 'ship abroad', 'server off', 'When do you need', '/rings', 'Marlowe'];
    const all = Buffer.concat(b.sent);
    for (const w of words) if (all.includes(w)) throw new Error(`"${w}" was sent in the clear`);
    return `${b.sent.length} frames, ${all.length} bytes checked`;
  }, 'frames');

  await w.step('pages asked only the chat server and the shop for anything', () => {
    const away = [owner, cust, phone].flatMap((p) => p.requests).filter((u) => ![w.HOME, w.SHOP, 'data:', 'about:', 'blob:'].some((x) => u.startsWith(x)));
    same(away, []);
  });
});
