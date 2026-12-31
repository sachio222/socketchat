// Drives Chrome, Firefox or WebKit for the tests, with one set of calls for
// all three and no packages from npm.
//
// Chrome and Firefox are the installed browsers, spoken to directly. WebKit
// is the build that Playwright keeps on this computer; PLAYWRIGHT names the
// folder of the playwright-core that came with it.
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const CHROME = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const FIREFOX = process.env.FIREFOX || '/Applications/Firefox.app/Contents/MacOS/firefox';
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const PHONE = { width: 390, height: 844 };
const DESK = { width: 1280, height: 820 };
// Copies end up where the test can read them, and questions get a yes.
const PRELOAD = 'if(navigator.clipboard)navigator.clipboard.writeText=async(t)=>{window.copied=t};window.confirm=()=>true;';
export const TEXT = '(document.body.innerText + " " + [...document.querySelectorAll("div")].filter(d=>d.shadowRoot).map(d=>[...d.shadowRoot.querySelectorAll(".panel:not([hidden])")].map(x=>x.innerText)).join(" ")).slice(0,900)';

const matches = (glob, url) => new RegExp(`^${glob.split('*').map((s) => s.replace(/[.?+^$()[\]{}|\\]/g, '\\$&')).join('.*')}$`).test(url);

/** What every browser's page can do. `swap` replaces files on their way in. */
class Page {
  constructor(b, ctx, { name, swap }) {
    Object.assign(this, { b, ctx, name, swaps: [swap].flat().filter(Boolean), requests: [], said: [] });
  }
  swapFor(url) {
    return this.swaps.find((s) => matches(s.url, url));
  }
  problem(text) {
    this.b.problems.push(`${this.name}: ${text}`);
  }
  async until(expression, what, ms = 15000) {
    const end = Date.now() + ms;
    let last;
    while (Date.now() < end) {
      last = await this.run(expression).catch((e) => void (last = e));
      if (last) return last;
      await sleep(40);
    }
    await this.shot('failure');
    throw new Error(`${this.name} waited for ${what}. On screen: ${await this.run(TEXT).catch((e) => e.message)}`);
  }
  async shot(name) {
    if (!this.b.shots) return;
    await sleep(250);
    writeFileSync(join(this.b.shots, `${name}.png`), await this.picture());
  }
}

/** Requests and their answers over a WebSocket, for both protocols. */
async function talk(url, onEvent) {
  const ws = new WebSocket(url);
  await new Promise((ok, no) => {
    ws.onopen = ok;
    ws.onerror = () => no(new Error('the browser did not answer'));
  });
  const calls = new Map();
  let n = 0;
  ws.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    const c = calls.get(m.id);
    if (!c) return onEvent(m);
    calls.delete(m.id);
    if (m.error) c.no(new Error(`${c.method}: ${m.error.message || m.message || m.error}`));
    else c.ok(m.result);
  };
  return (method, params = {}, more = {}) =>
    new Promise((ok, no) => {
      const id = ++n;
      calls.set(id, { ok, no, method });
      ws.send(JSON.stringify({ id, method, params, ...more }));
    });
}

const started = (child, pattern, name) =>
  new Promise((ok, no) => {
    let t = '';
    child.stderr.on('data', (d) => {
      t += d;
      const m = t.match(pattern);
      if (m) ok(m[0]);
    });
    child.once('exit', () => no(new Error(`${name} did not start`)));
  });

// ---- Chrome ----

class ChromePage extends Page {
  static async open(b, ctx, url, more) {
    const { targetId } = await b.call('Target.createTarget', { url: 'about:blank', browserContextId: ctx.id });
    const { sessionId } = await b.call('Target.attachToTarget', { targetId, flatten: true });
    const p = new ChromePage(b, ctx, more);
    Object.assign(p, { targetId, sessionId });
    b.pages.set(sessionId, p);
    await Promise.all(['Page', 'Runtime', 'Network', 'Log'].map((d) => p.call(`${d}.enable`)));
    const size = ctx.phone ? { ...PHONE, deviceScaleFactor: 2, mobile: true } : { ...DESK, deviceScaleFactor: 1, mobile: false };
    await p.call('Emulation.setDeviceMetricsOverride', size);
    if (ctx.phone) await p.call('Emulation.setTouchEmulationEnabled', { enabled: true });
    if (p.swaps.length) await p.call('Fetch.enable', { patterns: p.swaps.map((s) => ({ urlPattern: s.url })) });
    await p.call('Page.addScriptToEvaluateOnNewDocument', { source: PRELOAD + (more.preload || '') });
    await p.go(url);
    return p;
  }
  call(m, p) {
    return this.b.call(m, p, { sessionId: this.sessionId });
  }
  async go(url) {
    // The same address with another # is not a new page, so leave first.
    await this.call('Page.navigate', { url: 'about:blank' });
    await this.call('Page.navigate', { url });
    await this.until('document.readyState === "complete"', 'the page to load');
  }
  event(m, p) {
    if (m === 'Runtime.exceptionThrown') this.problem(p.exceptionDetails.exception?.description || p.exceptionDetails.text);
    if (m === 'Log.entryAdded' && p.entry.level === 'error') this.problem(`${p.entry.text} ${p.entry.url || ''}`);
    if (m === 'Runtime.consoleAPICalled') this.said.push(p.args.map((a) => a.value ?? a.description).join(' '));
    if (m === 'Network.requestWillBeSent') this.requests.push(p.request.url);
    if (m === 'Network.webSocketFrameSent') this.b.sent.push(Buffer.from(p.response.payloadData, 'base64'));
    if (m === 'Fetch.requestPaused') {
      const s = this.swapFor(p.request.url);
      const responseHeaders = [{ name: 'access-control-allow-origin', value: '*' }, { name: 'content-type', value: s.type }];
      this.call('Fetch.fulfillRequest', { requestId: p.requestId, responseCode: 200, responseHeaders, body: Buffer.from(s.body).toString('base64') }).catch(() => {});
    }
  }
  async run(expression) {
    const r = await this.call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (r.exceptionDetails) throw new Error(`${this.name}: ${r.exceptionDetails.exception?.description}`);
    return r.result.value;
  }
  type(text) {
    return this.call('Input.insertText', { text });
  }
  async key(key) {
    const k = { Enter: { key, code: key, windowsVirtualKeyCode: 13, text: '\r' }, Escape: { key, code: key, windowsVirtualKeyCode: 27 } }[key];
    await this.call('Input.dispatchKeyEvent', { type: 'keyDown', ...k });
    await this.call('Input.dispatchKeyEvent', { type: 'keyUp', ...k });
  }
  async picture() {
    const { data } = await this.call('Page.captureScreenshot', { format: 'png' });
    return Buffer.from(data, 'base64');
  }
  async close() {
    await this.b.call('Target.closeTarget', { targetId: this.targetId });
  }
}

async function chrome(b, work) {
  const args = ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${join(work, 'chrome')}`, '--no-first-run', '--disable-component-update', ...(b.online ? [] : ['--disable-background-networking']), 'about:blank'];
  if (b.preferences) {
    mkdirSync(join(work, 'chrome/Default'), { recursive: true });
    writeFileSync(join(work, 'chrome/Default/Preferences'), JSON.stringify(b.preferences));
  }
  const child = spawn(CHROME, args);
  const url = await started(child, /ws:\/\/\S+/, 'Chrome');
  b.pages = new Map();
  b.call = await talk(url, (m) => {
    b.pages.get(m.sessionId)?.event(m.method, m.params);
    b.onEvent?.(m);
  });
  b.context = async ({ phone = false } = {}) => ({ id: (await b.call('Target.createBrowserContext')).browserContextId, phone });
  b.open = (ctx, u, more = {}) => ChromePage.open(b, ctx, u, more);
  b.close = () => b.call('Browser.close').catch(() => {});
  b.can = { freeze: true, slow: true, frames: true, touch: true, push: true };
}

// ---- Firefox ----

class FirefoxPage extends Page {
  static async open(b, ctx, url, more) {
    const { context } = await b.call('browsingContext.create', { type: 'window', userContext: ctx.id });
    const p = new FirefoxPage(b, ctx, more);
    p.id = context;
    b.pages.set(context, p);
    const size = ctx.phone ? { viewport: PHONE, devicePixelRatio: 2 } : { viewport: DESK };
    await b.call('browsingContext.setViewport', { context, ...size });
    if (p.swaps.length) await b.call('network.addIntercept', { phases: ['beforeRequestSent'], contexts: [context] });
    await b.call('script.addPreloadScript', { functionDeclaration: `()=>{${PRELOAD}${more.preload || ''}}`, contexts: [context] });
    await p.go(url);
    return p;
  }
  async go(url) {
    await this.b.call('browsingContext.navigate', { context: this.id, url: 'about:blank', wait: 'complete' });
    await this.b.call('browsingContext.navigate', { context: this.id, url, wait: 'complete' });
  }
  event(m, p) {
    if (m === 'log.entryAdded') {
      if (p.level === 'error') this.problem(p.text);
      else this.said.push(p.text);
    }
    if (m !== 'network.beforeRequestSent') return;
    this.requests.push(p.request.url);
    if (!p.isBlocked) return;
    const request = p.request.request;
    const s = this.swapFor(p.request.url);
    const say = (name, value) => ({ name, value: { type: 'string', value } });
    const headers = s && [say('access-control-allow-origin', '*'), say('content-type', s.type)];
    const done = s
      ? this.b.call('network.provideResponse', { request, statusCode: 200, reasonPhrase: 'OK', headers, body: { type: 'base64', value: Buffer.from(s.body).toString('base64') } })
      : this.b.call('network.continueRequest', { request });
    done.catch(() => {});
  }
  async run(expression) {
    const r = await this.b.call('script.evaluate', {
      expression: `(async()=>JSON.stringify(await (${expression.replace(/;$/, '')})))()`,
      target: { context: this.id },
      awaitPromise: true,
      userActivation: true,
    });
    if (r.type === 'exception') throw new Error(`${this.name}: ${r.exceptionDetails.text}`);
    return r.result.type === 'string' ? JSON.parse(r.result.value) : undefined;
  }
  press(values) {
    const actions = values.flatMap((value) => [{ type: 'keyDown', value }, { type: 'keyUp', value }]);
    return this.b.call('input.performActions', { context: this.id, actions: [{ type: 'key', id: 'keys', actions }] });
  }
  type(text) {
    return this.press([...text]);
  }
  key(key) {
    return this.press([{ Enter: '\uE007', Escape: '\uE00C' }[key]]);
  }
  async picture() {
    const { data } = await this.b.call('browsingContext.captureScreenshot', { context: this.id });
    return Buffer.from(data, 'base64');
  }
  async close() {
    await this.b.call('browsingContext.close', { context: this.id });
  }
}

async function firefox(b, work) {
  const profile = join(work, 'firefox');
  mkdirSync(profile, { recursive: true });
  // Nothing of this profile leaves the computer.
  const prefs = {
    'app.update.enabled': false, 'datareporting.policy.dataSubmissionEnabled': false,
    'toolkit.telemetry.reportingpolicy.firstRun': false, 'app.normandy.enabled': false,
    'browser.shell.checkDefaultBrowser': false, 'network.captive-portal-service.enabled': false,
    'network.connectivity-service.enabled': false, 'services.settings.server': 'data:,',
    'browser.aboutwelcome.enabled': false, 'dom.push.connection.enabled': false,
    ...b.prefs,
  };
  writeFileSync(join(profile, 'user.js'), Object.entries(prefs).map(([k, v]) => `user_pref(${JSON.stringify(k)}, ${JSON.stringify(v)});\n`).join(''));
  b.child = spawn(FIREFOX, ['--headless', '--no-remote', '--profile', profile, '--remote-debugging-port=0', 'about:blank']);
  const url = await started(b.child, /ws:\/\/[\d.:]+/, 'Firefox');
  b.pages = new Map();
  b.call = await talk(`${url}/session`, (m) => {
    const id = m.params?.context ?? m.params?.source?.context;
    b.pages.get(id)?.event(m.method, m.params);
  });
  await b.call('session.new', { capabilities: {} });
  await b.call('session.subscribe', { events: ['log.entryAdded', 'network.beforeRequestSent'] });
  b.context = async ({ phone = false } = {}) => ({ id: (await b.call('browser.createUserContext')).userContext, phone });
  b.open = (ctx, u, more = {}) => FirefoxPage.open(b, ctx, u, more);
  b.close = async () => {
    const gone = new Promise((ok) => b.child.once('exit', ok));
    await b.call('browser.close').catch(() => {});
    await Promise.race([gone, sleep(5000).then(() => b.child.kill())]);
  };
  b.can = {};
}

// ---- WebKit ----

class WebkitPage extends Page {
  static async open(b, ctx, url, more) {
    const p = new WebkitPage(b, ctx, more);
    p.page = await ctx.real.newPage();
    p.page.setDefaultTimeout(15000);
    p.page.on('request', (r) => p.requests.push(r.url()));
    p.page.on('pageerror', (e) => p.problem(e.message));
    p.page.on('console', (m) => {
      if (m.type() !== 'error') return p.said.push(m.text());
      if (!(p.posing && m.text().startsWith('Refused to apply a stylesheet'))) p.problem(m.text());
    });
    p.page.on('websocket', (w) => w.on('framesent', (f) => b.sent.push(Buffer.from(f.payload))));
    await p.page.addInitScript(PRELOAD + (more.preload || ''));
    for (const s of p.swaps) {
      await p.page.route((u) => matches(s.url, String(u)), (r) =>
        r.fulfill({ status: 200, contentType: s.type, headers: { 'access-control-allow-origin': '*' }, body: Buffer.from(s.body) }));
    }
    await p.go(url);
    return p;
  }
  async go(url) {
    await this.page.goto('about:blank');
    await this.page.goto(url, { waitUntil: 'load' });
  }
  run(expression) {
    return this.page.evaluate(expression);
  }
  type(text) {
    return this.page.keyboard.insertText(text);
  }
  key(key) {
    return this.page.keyboard.press(key);
  }
  async picture() {
    // Playwright adds a style for each picture, and the page's rules refuse
    // it. Only its own message is left out, and only now.
    this.posing = true;
    const png = await this.page.screenshot();
    await sleep(50);
    this.posing = false;
    return png;
  }
  close() {
    return this.page.close();
  }
}

async function webkit(b) {
  if (!process.env.PLAYWRIGHT) throw new Error('PLAYWRIGHT has to name a playwright-core folder that matches the WebKit on this computer.');
  const { webkit: w } = createRequire(import.meta.url)(process.env.PLAYWRIGHT);
  const real = await w.launch();
  b.version = real.version();
  b.context = async ({ phone = false } = {}) => {
    const size = phone ? { viewport: PHONE, deviceScaleFactor: 2, isMobile: true, hasTouch: true } : { viewport: DESK };
    return { real: await real.newContext(size), phone };
  };
  b.open = (ctx, u, more = {}) => WebkitPage.open(b, ctx, u, more);
  b.close = () => real.close();
  b.can = { frames: true, touch: true };
}

/** Starts one browser. `problems` and `sent` fill up as its pages run. */
export async function launch(kind, work, shots, more = {}) {
  const b = { kind, shots, problems: [], sent: [], ...more };
  await { chrome, firefox, webkit }[kind](b, work);
  return b;
}
