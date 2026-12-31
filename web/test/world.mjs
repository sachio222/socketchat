// The real chat server, a shop, and what owners and customers do in a
// browser. The browser tests share it.
import { spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch, sleep } from './drive.mjs';

export const web = dirname(dirname(fileURLToPath(import.meta.url)));
const SERVER = process.env.SERVER || join(dirname(web), 'target/debug/socketchat-web');

/** Each run gets ports of its own, so browsers can go side by side. */
export async function world(kind, shots, { port: first, more, server = SERVER } = {}) {
  const port = first + { chrome: 0, firefox: 20, webkit: 40 }[kind];
  const HOME = `http://127.0.0.1:${port}`;
  const SHOP = `http://127.0.0.1:${port + 1}`;
  const work = mkdtempSync(join(tmpdir(), 'socketchat-web-'));
  if (shots) mkdirSync(shots, { recursive: true });
  const w = { HOME, SHOP, work, printed: '', results: [], line: null };

  w.startServer = async (dist = join(web, 'dist')) => {
    w.server = spawn(server, ['--listen', `127.0.0.1:${port}`, '--public', HOME, '--data', join(work, 'data'), '--web', dist]);
    let gone = false;
    w.server.once('exit', () => (gone = true));
    w.server.stdout.on('data', (d) => (w.printed += d));
    w.server.stderr.on('data', (d) => (w.printed += d));
    for (let i = 0; i < 100 && !gone; i++) {
      if (await fetch(`${HOME}/inbox`).then((r) => r.ok, () => false)) return;
      await sleep(50);
    }
    throw new Error(`the server did not start: ${w.printed}`);
  };
  w.stopServer = () =>
    new Promise((ok) => {
      if (!w.server || w.server.exitCode !== null) return ok();
      w.server.once('exit', ok);
      w.server.kill('SIGINT');
    });

  // Until a line is pasted, the shop shows the demo page that asks for one.
  const demo = readFileSync(join(web, 'demo/index.html'), 'utf8');
  const shop = createServer((q, r) => {
    r.setHeader('content-type', 'text/html; charset=utf-8');
    r.end(w.line ? `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Shop</title><body><h1>Rings</h1>${w.line}</body>` : demo);
  }).listen(port + 1, '127.0.0.1');

  const b = await launch(kind, work, shots, more);
  w.browser = b;

  w.step = async (name, f, needs) => {
    if (needs && !b.can[needs]) {
      w.results.push({ step: name, result: 'not run' });
      return console.log(`--    ${name}: not run in ${kind}`);
    }
    const t = performance.now();
    try {
      const said = await f();
      w.results.push({ step: name, result: 'ok', ms: Math.round(performance.now() - t), more: said || '' });
      console.log(`ok    ${name}${said ? `: ${said}` : ''}`);
    } catch (e) {
      w.results.push({ step: name, result: 'FAILED', more: e.message });
      console.log(`FAIL  ${name}: ${e.message}`);
      throw e;
    }
  };

  /** Runs the steps, then reports and stops everything it started. */
  w.finish = async (steps) => {
    let code = 0;
    try {
      await steps();
    } catch (e) {
      code = 1;
      if (!w.results.some((r) => r.result === 'FAILED')) console.log(e);
    }
    // A stopped server makes browsers log failed connections; that is expected.
    const real = b.problems.filter((p) => !/ERR_CONNECTION_REFUSED|favicon\.ico|WebSocket connection to|can.t establish a connection|Could not connect to|NetworkError when attempting|interrupted while the page was loading/.test(p));
    if (real.length) {
      code = 1;
      console.log(`\nProblems on the pages:\n${[...new Set(real)].join('\n')}`);
    }
    const count = (k) => w.results.filter((r) => r.result === k).length;
    console.log(`\n${kind}: ${count('ok')} steps passed, ${count('FAILED')} failed, ${count('not run')} not run here`);
    if (shots) writeFileSync(join(shots, 'results.json'), JSON.stringify({ kind, results: w.results, problems: real }, null, 1));
    await b.close();
    await w.stopServer();
    shop.close();
    shop.closeAllConnections();
    await sleep(300);
    rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    process.exit(code);
  };
  return w;
}

export const same = (a, b) => {
  if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`expected ${JSON.stringify(b)}, got ${JSON.stringify(a)}`);
};

export const ROOT = '[...document.querySelectorAll("body>div")].find(d=>d.shadowRoot)?.shadowRoot';
export const has = (t) => `document.body.innerText.includes(${JSON.stringify(t)})`;
export const press = (t) => `(()=>{const b=[...document.querySelectorAll("button")].find(b=>b.innerText.trim().startsWith(${JSON.stringify(t)})&&b.offsetParent);b?.click();return !!b})()`;

/** Text that runs out of its box, and boxes that overlap a neighbour. */
const LAYOUT = `(()=>{
  const bad=[];
  const roots=[document,...[...document.querySelectorAll('*')].filter(e=>e.shadowRoot).map(e=>e.shadowRoot)];
  for(const r of roots)for(const e of r.querySelectorAll('*')){
    if(!e.getClientRects().length||['STYLE','SCRIPT','path','svg'].includes(e.tagName))continue;
    const s=getComputedStyle(e);
    const cut=s.textOverflow==='ellipsis'||s.overflowX==='auto';
    if(e.scrollWidth>e.clientWidth+1&&e.clientWidth&&!cut&&s.display!=='inline')bad.push('too wide: '+e.tagName+'.'+e.className);
    if(e.scrollHeight>e.clientHeight+1&&e.clientHeight&&s.overflowY!=='auto'&&s.display!=='inline'&&!['HTML','BODY','H1'].includes(e.tagName))bad.push('too tall: '+e.tagName+'.'+e.className);
    const kids=[...e.children].filter(k=>k.getClientRects().length&&!['fixed','absolute'].includes(getComputedStyle(k).position)&&getComputedStyle(k).display!=='inline');
    for(let i=1;i<kids.length;i++){const a=kids[i-1].getBoundingClientRect(),b=kids[i].getBoundingClientRect();
      if(a.right>b.left+1&&b.right>a.left+1&&a.bottom>b.top+1&&b.bottom>a.top+1)bad.push('overlap: '+kids[i-1].tagName+'.'+kids[i-1].className+' and '+kids[i].tagName+'.'+kids[i].className)}
  }
  if(document.documentElement.scrollWidth>innerWidth)bad.push('the page scrolls sideways');
  return bad})()`;
export async function look(p, name) {
  await p.shot(name);
  const bad = await p.run(LAYOUT);
  if (bad.length) p.problem(`layout, ${name}: ${bad.slice(0, 4).join('; ')}`);
}

// ---- What a customer does ----

export const button = (p) => p.until(`!!${ROOT}?.querySelector('.launch')`, 'the chat button');
export const openChat = async (p) => {
  await button(p);
  await p.run(`${ROOT}.querySelector('.launch').click()`);
  await p.until(`${ROOT}.querySelector('.panel') && !${ROOT}.querySelector('.panel').hidden`, 'the chat window');
};
export const write = async (p, text) => {
  await p.run(`${ROOT}.querySelector('form input').focus()`);
  await p.type(text);
  await p.key('Enter');
};
export const saysSent = (p, ms) => p.until(`${ROOT}.querySelector('.note').innerText.startsWith('Sent.')`, 'Sent', ms);
export const lines = (p) => p.run(`[...${ROOT}.querySelectorAll('.lines>*')].map(e=>(e.classList.contains('m')?(e.classList.contains('me')?'me: ':'them: '):'note: ')+e.innerText)`);
export const sees = (p, text) => p.until(`[...(${ROOT}?.querySelectorAll('.lines>*')||[])].some(e=>e.innerText===${JSON.stringify(text)})`, `the message "${text}"`);

/** What a customer's window and the owner's open chat say about typing. */
export const shopTypes = `!!${ROOT}?.querySelector('.dots')`;
export const customerTypes = '!!document.querySelector(".chat .dots")';
/** Puts words in the field without sending them, or empties it. */
export const draft = async (p, text) => {
  const field = `(${ROOT}||document).querySelector('form input')`;
  await p.run(`${field}.focus()`);
  if (text) return p.type(text);
  await p.run(`(()=>{const i=${field};i.value='';i.dispatchEvent(new InputEvent('input',{bubbles:true}))})()`);
};

// ---- What the owner does ----

/** Safari on an iPhone, outside the Home Screen, says this about itself. */
export const IPHONE = 'Object.defineProperty(navigator,"standalone",{value:false,configurable:true});Object.defineProperty(navigator,"maxTouchPoints",{value:5,configurable:true});';

export const go = (p, t) => p.run(`document.querySelector('nav [data-t=${t}]').click()`);
export const inbox = (p) => p.run(`[...document.querySelectorAll('.lines>.m')].map(e=>(e.classList.contains('me')?'me: ':'them: ')+e.firstChild.innerText)`);
export const reply = async (p, text) => {
  await p.run(`document.querySelector('.chat form input').focus()`);
  await p.type(text);
  await p.key('Enter');
};
/** Sets up the inbox with the link the server printed, and gives the line. */
export const setUp = async (w, ctx, more = {}) => {
  const owner = await w.browser.open(ctx, w.printed.match(/http\S+\/setup#\S+/)[0], { name: 'owner', ...more });
  await owner.until(has('Waiting for your site'), 'the website page');
  await owner.run(`(()=>{const i=document.getElementById('shop');i.value='Marlowe Rings';i.oninput()})()`);
  return { owner, line: await owner.run('document.querySelector("pre").innerText') };
};
