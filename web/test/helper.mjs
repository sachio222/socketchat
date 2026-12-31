// The automatic helper: an owner writes its answers, a customer picks
// questions, and then writes to a person.
//
//   node web/test/helper.mjs [chrome|firefox|webkit] [folder for screenshots]
import { button, go, has, look, openChat, press, reply, ROOT, same, saysSent, sees, setUp, world, write } from './world.mjs';

const w = await world(process.argv[2] || 'chrome', process.argv[3], { port: 8835 });
const b = w.browser;

const guide = (p) => p.run(`[...${ROOT}.querySelectorAll('.guide .m')].map(e=>(e.classList.contains('me')?'me: ':'helper: ')+e.innerText)`);
const options = (p) => p.run(`[...${ROOT}.querySelectorAll('.opts button')].map(e=>e.innerText)`);
const offers = (p, n) => p.until(`${ROOT}?.querySelectorAll('.opts button').length===${n}`, `${n} choices`);
const pick = (p, t) => p.run(`[...${ROOT}.querySelectorAll('.opts button')].find(e=>e.innerText===${JSON.stringify(t)}).click()`);
const thinks = `!!${ROOT}?.querySelector('.guide .dots')`;
const fill = (p, at, text) => p.run(`(()=>{const i=document.querySelectorAll('.qa input,.qa textarea')[${at}];i.value=${JSON.stringify(text)};i.oninput()})()`);
const pasted = (p) => p.run('document.querySelector("pre").innerText');
const turn = (p) => p.run('document.getElementById("helper").click()');
const visit = async (ctx, name) => {
  const p = await b.open(ctx, w.SHOP, { name });
  await button(p);
  return p;
};
const FIELD = `${ROOT}.activeElement===${ROOT}.querySelector('form input')`;
const PERSON = 'Talk to a person';
const SIZE = 'Do you resize rings?';
const ODD = 'What\'s "18k" & <b>gold</b>?';

await w.finish(async () => {
  await w.startServer();
  let owner;
  let plain;

  await w.step('without a helper the line and the chat stay as they were', async () => {
    ({ owner, line: plain } = await setUp(w, await b.context()));
    same(plain.includes('data-helper'), false);
    w.line = plain;
    const p = await visit(await b.context(), 'no helper');
    await openChat(p);
    await p.until(`!!${ROOT}.querySelector('.hint')`, 'the hint');
    same(await p.run(`!!${ROOT}.querySelector('.guide')`), false);
    await p.close();
  });

  await w.step('the owner turns the helper on and its answers join the line', async () => {
    await turn(owner);
    await fill(owner, 0, SIZE);
    same((await pasted(owner)).includes('data-helper'), false);
    await fill(owner, 1, 'Yes, free in the first year.');
    await owner.run(press('Add a question'));
    await fill(owner, 2, ODD);
    await fill(owner, 3, 'Gold that\'s 75% pure.');
    await look(owner, 'h1-owner');
    w.line = await pasted(owner);
    same(w.line.includes('data-helper'), true);
    await owner.go(`${w.HOME}/inbox`);
    await owner.until('!!document.querySelector("nav")', 'the inbox');
    await go(owner, 'website');
    same(await pasted(owner), w.line);
    await turn(owner);
    same(await pasted(owner), plain);
    await turn(owner);
    same(await pasted(owner), w.line);
  });

  const ctx = await b.context();
  let cust;
  await w.step('the helper types, says that it is automatic and offers choices', async () => {
    cust = await visit(ctx, 'customer');
    await openChat(cust);
    await cust.until(thinks, 'the helper typing');
    same(await cust.run(`${ROOT}.querySelector('.guide .dots').getAttribute('aria-label')`), 'The helper is typing');
    await offers(cust, 3);
    same((await guide(cust))[0].includes('automatic'), true);
    same(await options(cust), [SIZE, ODD, PERSON]);
    same(await cust.run(thinks), false);
    await look(cust, 'h2-choices');
  });

  await w.step('a picked question gets its answer after the dots, as plain text', async () => {
    const sent = b.sent.length;
    await pick(cust, ODD);
    await cust.until(thinks, 'the helper typing');
    same(await options(cust), []);
    await cust.shot('h3-typing');
    await offers(cust, 2);
    same((await guide(cust)).slice(1), [`me: ${ODD}`, 'helper: Gold that\'s 75% pure.']);
    same(await options(cust), [SIZE, PERSON]);
    await look(cust, 'h4-answer');
    if (b.can.frames) same(b.sent.length, sent);
    await go(owner, 'chats');
    same(await owner.run('document.querySelectorAll(".item").length'), 0);
  });

  await w.step('asking for a person puts the cursor in the message field', async () => {
    await pick(cust, PERSON);
    same(await cust.run(FIELD), true);
    await offers(cust, 1);
    same(await options(cust), [SIZE]);
    await look(cust, 'h5-person');
  });

  await w.step('the first real message ends the helper, and a person answers', async () => {
    await write(cust, 'Can I visit on Saturday?');
    await saysSent(cust);
    same(await options(cust), []);
    same(await cust.run(`${ROOT}.querySelector('.guide').innerText.includes('Marlowe Rings answers from here')`), true);
    await owner.until(has('Can I visit on Saturday?'), 'the message');
    await owner.run('document.querySelector(".item").click()');
    await owner.until('document.querySelectorAll(".lines>.m").length===1', 'only the real message');
    await reply(owner, 'Yes, from 10 to 6.');
    await sees(cust, 'Yes, from 10 to 6.');
    await look(cust, 'h6-real');
  });

  await w.step('someone who comes back sees their chat, without the helper', async () => {
    await cust.go(w.SHOP);
    await openChat(cust);
    await sees(cust, 'Yes, from 10 to 6.');
    same(await guide(cust), []);
    same(await options(cust), []);
    same(await cust.run(thinks), false);
    same(await cust.run(FIELD), true);
    await cust.close();
  });

  await w.step('writing while the helper types skips the wait', async () => {
    const p = await visit(await b.context({ phone: true }), 'phone');
    await openChat(p);
    await offers(p, 3);
    await look(p, 'h7-phone');
    // A phone's keyboard would cover the choices.
    same(await p.run(FIELD), false);
    await pick(p, SIZE);
    await write(p, 'Never mind');
    await saysSent(p);
    same((await guide(p)).slice(1), [`me: ${SIZE}`, 'helper: Yes, free in the first year.']);
    same(await options(p), []);
    await look(p, 'h8-phone-real');
    await p.close();
  });

  await w.step('erasing the chat also takes the picked questions off the screen', async () => {
    const p = await visit(await b.context(), 'erased');
    await openChat(p);
    await offers(p, 3);
    await pick(p, SIZE);
    await offers(p, 2);
    await write(p, 'A secret');
    await saysSent(p);
    const hit = (t) => p.run(`(()=>{[...${ROOT}.querySelectorAll('.keep button')].find(e=>e.innerText===${JSON.stringify(t)}).click();return true})()`);
    await hit('Erase');
    await hit('Erase chat');
    await p.until(`${ROOT}.querySelectorAll('.lines>*').length===0`, 'an empty window');
    await offers(p, 3);
    same((await guide(p)).length, 1);
    await p.close();
  });

  await w.step('Escape still closes the chat after a choice', async () => {
    const p = await visit(await b.context(), 'keyboard');
    await openChat(p);
    await offers(p, 3);
    await p.run(`${ROOT}.querySelector('.opts button').focus()`);
    await p.key('Enter');
    await p.until(thinks, 'the helper typing');
    await p.key('Escape');
    same(await p.run(`${ROOT}.querySelector('.panel').hidden`), true);
    await p.close();
  });

  await w.step('a line with a broken helper gives the plain chat', async () => {
    w.line = plain.replace(' data-chat=', ' data-helper="[[broken" data-chat=');
    const p = await visit(await b.context(), 'broken');
    await openChat(p);
    await p.until(`!!${ROOT}.querySelector('.hint')`, 'the hint');
    same(await p.run(`!!${ROOT}.querySelector('.guide')`), false);
    await write(p, 'Still works');
    await saysSent(p);
    await p.close();
  });
});
