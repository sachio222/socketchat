// What the chat window and the inbox share: saved records, one connection,
// and one tab in charge.

const now = () => Math.floor(Date.now() / 1000);

function el(tag, props = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith('on')) e[k] = v;
    else if (v === true) e.setAttribute(k, '');
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  e.append(...kids.filter((k) => k != null && k !== false));
  return e;
}

const PATHS = {
  close: 'M6 6l12 12M18 6L6 18',
  send: 'M4 12l16-7-6 15-3-6z',
  check: 'M5 13l4 4 10-10',
  clock: 'M12 7v5l3 2M12 3a9 9 0 100 18 9 9 0 000-18z',
  lock: 'M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 017 0v3',
  down: 'M6 9l6 6 6-6',
  back: 'M15 5l-7 7 7 7',
  up: 'M12 19V5M6 11l6-6 6 6',
  warn: 'M12 4l9 16H3zM12 10v4M12 17v.5',
};

function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  s.setAttribute('viewBox', '0 0 24 24');
  s.setAttribute('aria-hidden', 'true');
  s.setAttribute('class', 'i');
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', PATHS[name]);
  s.append(p);
  return s;
}

/**
 * Three dots where the next message will appear. The box stays on the page,
 * because a screen reader only reads out a change in one it already knows.
 */
const typingBox = () => el('div', { class: 'typing', role: 'status' });
function showTyping(box, who) {
  if (!!box.firstChild === !!who) return;
  box.replaceChildren();
  if (who) box.append(el('div', { class: 'dots', role: 'img', 'aria-label': `${who} is typing` }, el('i'), el('i'), el('i')));
}

/**
 * Gives a function to call whenever the field changes. It passes on that
 * someone types at most every 3 seconds, and at once when they stop. A sent
 * message says so by itself.
 */
function typist(tell) {
  let last = 0;
  return (text, sent = false) => {
    const on = !!text.trim();
    if (on ? Date.now() - last < 3000 : !last) return;
    last = on ? Date.now() : 0;
    if (!sent) tell(on);
  };
}

/** Loads the encryption, after checking that it is the published file. */
async function loadCore(url, sum) {
  const bytes = await (await fetch(url, { credentials: 'omit' })).arrayBuffer();
  const h = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  if (`sha256-${btoa(String.fromCharCode(...h))}` !== sum) throw new Error('changed');
  await wasm_bindgen({ module_or_path: bytes });
}

/** The record that names the one tab that may save. */
const TAB = '_tab';
/** Another tab took over, so this one stops without a word. */
class Lost extends Error {}

class Records {
  static open(name) {
    return new Promise((ok, no) => {
      const r = indexedDB.open(name, 1);
      r.onupgradeneeded = () => r.result.createObjectStore('r');
      r.onsuccess = () => {
        // Lets "Start again" delete the records while another tab is open.
        r.result.onversionchange = () => r.result.close();
        ok(new this(r.result));
      };
      r.onerror = () => no(r.error);
    });
  }
  constructor(db) {
    this.db = db;
    this.tab = crypto.randomUUID();
  }
  /** Every record, after marking this tab as the only one that may save. */
  take() {
    return new Promise((ok, no) => {
      const found = [];
      const t = this.db.transaction('r', 'readwrite', { durability: 'strict' });
      const s = t.objectStore('r');
      s.put(this.tab, TAB);
      s.openCursor().onsuccess = (e) => {
        const c = e.target.result;
        if (!c) return;
        if (c.key !== TAB) found.push([c.key, c.value]);
        c.continue();
      };
      t.oncomplete = () => ok(found);
      t.onabort = t.onerror = () => no(t.error);
    });
  }
  /**
   * Saves everything or nothing, and waits until it is on the disk. A tab
   * that was frozen while another took over finds the other's mark here and
   * saves nothing, so it cannot put old keys back.
   */
  save(changes) {
    return new Promise((ok, no) => {
      const t = this.db.transaction('r', 'readwrite', { durability: 'strict' });
      const s = t.objectStore('r');
      let lost = false;
      s.get(TAB).onsuccess = (e) => {
        if (e.target.result !== this.tab) {
          lost = true;
          t.abort();
          return;
        }
        for (const [k, v] of changes) {
          if (v) s.put(v, k);
          else s.delete(k);
        }
      };
      t.oncomplete = () => ok();
      t.onabort = () => no(lost ? new Lost() : t.error || new Error('not saved'));
    });
  }
}

/** Phases a new connection cannot change. */
const FINAL = ['unsafe', 'wrong_site', 'old_version', 'removed', 'turned_away', 'link_used', 'link_expired'];

/**
 * Runs one engine: saves what it wants saved, then sends what it wants sent,
 * always in that order, so a crash can never use a key twice.
 */
class Line {
  constructor({ engine, records, url, show, view }) {
    Object.assign(this, { engine, records, url, show, view });
    this.tries = 0;
    this.chain = Promise.resolve();
    this.timer = setInterval(() => this.do((e) => e.tick(now())), 5000);
    this.online = () => this.soon(0);
    addEventListener('online', this.online);
    this.connect();
  }

  /**
   * Does something with the engine, then saves, sends and shows. Gives what
   * `f` gave, or `true`; and `undefined` when it could not be saved.
   */
  do(f) {
    if (this.dead) return Promise.resolve();
    let saved = false;
    const got = f(this.engine);
    const w = this.engine.take();
    const writes = [];
    for (let i = 0; i < w.writes; i++) writes.push([w.name(i), w.value(i)]);
    const frames = [];
    for (let i = 0; i < w.frames; i++) frames.push(w.frame(i));
    w.free();
    const ws = this.ws;
    this.chain = this.chain
      .then(async () => {
        if (this.dead) return;
        if (writes.length) await this.records.save(writes);
        saved = true;
        if (ws?.readyState === 1) for (const b of frames) ws.send(b);
        const v = this.view(this.engine);
        if (v.phase === 'ready') this.tries = 0;
        this.show(v);
        // The dots go away by themselves, so look again while there are any.
        clearTimeout(this.fade);
        if (v.typing || v.chats?.some((c) => c.typing)) this.fade = setTimeout(() => this.do(() => {}), 1000);
      })
      .catch((e) => this.stop(e));
    return this.chain.then(() => (saved ? got ?? true : undefined));
  }

  /** Nothing leaves this browser that it could not save first. */
  stop(e) {
    if (this.dead) return;
    this.dead = true;
    clearInterval(this.timer);
    clearTimeout(this.next);
    clearTimeout(this.fade);
    removeEventListener('online', this.online);
    this.ws?.close();
    this.records.db.close();
    if (e instanceof Lost) return;
    console.info('Socketchat stopped: this browser could not save the chat.', e);
    this.show({ phase: 'no_storage', lines: [], chats: [] });
  }

  connect() {
    if (this.dead || this.ws) return;
    const ws = new WebSocket(this.url);
    this.ws = ws;
    ws.binaryType = 'arraybuffer';
    ws.onmessage = (m) => {
      this.do((e) => {
        if (!e.receive(new Uint8Array(m.data), now())) ws.close();
      });
    };
    ws.onclose = async () => {
      this.ws = null;
      await this.do((e) => e.disconnected());
      const v = this.view(this.engine);
      if (this.dead || FINAL.includes(v.phase)) return;
      if (v.phase === 'busy') this.soon(v.wait);
      else if (v.phase === 'away') this.soon(60);
      else this.soon(Math.min(30, 2 ** this.tries++) * (0.5 + Math.random()));
    };
    this.do(() => {});
  }

  soon(secs) {
    clearTimeout(this.next);
    this.next = setTimeout(() => this.connect(), secs * 1000);
  }
}

/**
 * Two tabs with one key would break its chats, so one tab holds a lock and
 * does the work. The others show what it shows and pass on what is typed. A
 * tab lets go when the browser freezes it, because a frozen tab would keep
 * the lock and the records from everyone else. If one goes quiet without
 * warning, a tab that is on screen takes the lock away.
 */
function oneTab(name, { lead, show }) {
  const QUIET = 4000;
  const bus = new BroadcastChannel(name);
  const asks = new Map();
  const done = new Map();
  let act = null;
  let held = false;
  let last = null;
  let heard = Date.now();
  let queued = null;
  let release = null;
  let resting = false;

  const tell = (v) => {
    if (!held) return;
    last = v;
    show(v);
    bus.postMessage({ view: v });
  };
  const finish = (id, v) => {
    asks.get(id)?.ok(v);
    asks.delete(id);
  };
  const send = (id, { name, args }) => {
    if (act) act.run(name, args).then((v) => v !== undefined && finish(id, v));
    else if (!held) bus.postMessage({ ask: id, name, args });
  };
  bus.onmessage = async ({ data }) => {
    if (resting) return;
    if (held) {
      if (data.hello) bus.postMessage({ here: true, view: last });
      if (data.ask && act) {
        // Asked again before the answer came: the same answer, once.
        if (!done.has(data.ask)) done.set(data.ask, act.run(data.name, data.args));
        const value = await done.get(data.ask);
        // Not saved here, so the next tab in charge gets asked.
        if (value !== undefined) bus.postMessage({ answer: data.ask, value });
      }
      return;
    }
    if (data.here || data.view || data.answer) heard = Date.now();
    if (data.view) show(data.view);
    if (data.answer) finish(data.answer, data.value);
  };
  const run = (steal) => {
    queued?.abort();
    queued = steal ? null : new AbortController();
    const mine = queued;
    navigator.locks
      .request(name, steal ? { steal } : { signal: mine.signal }, async () => {
        held = true;
        const gone = new Promise((ok) => (release = ok));
        const mine = await lead(tell);
        if (resting) return mine?.stop();
        act = mine;
        for (const [id, a] of asks) send(id, a);
        await gone;
      })
      .catch(() => {
        if (resting || (mine?.signal.aborted && !held)) return;
        // Another tab took the lock.
        act?.stop();
        act = null;
        held = false;
        heard = Date.now();
        run(false);
      });
  };
  const rest = () => {
    if (resting) return;
    resting = true;
    queued?.abort();
    act?.stop();
    act = null;
    held = false;
    release?.();
  };
  const wake = () => {
    if (!resting) return;
    resting = false;
    heard = Date.now();
    run(false);
  };
  document.addEventListener('freeze', rest);
  document.addEventListener('resume', wake);
  addEventListener('pagehide', rest);
  addEventListener('pageshow', wake);
  run(false);
  setInterval(() => {
    if (held || resting) return;
    if (document.visibilityState !== 'visible') {
      heard = Date.now();
      return;
    }
    const stuck = [...asks.values()].some((a) => Date.now() - a.at > 2 * QUIET);
    if (stuck || Date.now() - heard > QUIET) {
      heard = Date.now();
      for (const a of asks.values()) a.at = heard;
      run(true);
      return;
    }
    bus.postMessage({ hello: true });
    for (const [id, a] of asks) send(id, a);
  }, 1000);
  bus.postMessage({ hello: true });
  /** Does it here, or asks the tab in charge until that tab answers. */
  return (name, ...args) =>
    new Promise((ok) => {
      const id = crypto.randomUUID();
      asks.set(id, { name, args, ok, at: Date.now() });
      send(id, asks.get(id));
    });
}

/** Keeps a list on the page in step without redrawing what did not change. */
function keep(box, items, make, update) {
  const old = new Map([...box.children].map((c) => [c.dataset.key, c]));
  let at = box.firstElementChild;
  for (const it of items) {
    let e = old.get(it.id);
    if (e) old.delete(it.id);
    else {
      e = make(it);
      e.dataset.key = it.id;
    }
    update?.(e, it);
    if (e === at) at = at.nextElementSibling;
    else box.insertBefore(e, at);
  }
  for (const e of old.values()) e.remove();
}

const time = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
const day = new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short' });
function when(unix) {
  const d = new Date(unix * 1000);
  return new Date().toDateString() === d.toDateString() ? time.format(d) : day.format(d);
}
function ago(unix) {
  const m = Math.max(0, Math.floor((now() - unix) / 60));
  const n = (x, w) => `${x} ${w}${x === 1 ? '' : 's'}`;
  if (m < 1) return 'less than a minute';
  if (m < 60) return n(m, 'minute');
  if (m < 48 * 60) return n(Math.floor(m / 60), 'hour');
  return n(Math.floor(m / 1440), 'day');
}
