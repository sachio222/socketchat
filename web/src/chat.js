// The chat window on a shop's page.
const chat = document.currentScript.socketchat;
const { site, home, name: shop, root, button } = chat;

let ask;
const types = typist((on) => ask?.('typing', on));
const say = el('input', { 'aria-label': 'Message', placeholder: 'Write a message', autocomplete: 'off', maxlength: 4000, enterkeyhint: 'send', oninput: () => types(say.value) });
const lines = el('div', { class: 'lines', role: 'log', 'aria-live': 'polite', 'aria-label': 'Messages' });
const typing = typingBox();
const note = el('div', { class: 'note', role: 'status' });
const helper = makeHelper(answers(chat.helper));
const only = el('p', { class: 'mid' }, `Only you and the people at ${shop} can read this.`);
const why = el('ul', { class: 'why', hidden: true },
  el('li', {}, 'Your browser locks each message before it leaves, and only the shop\'s own devices can open it.'),
  el('li', {}, 'The lock combines ML-KEM-768 with X25519, so a message recorded today should stay closed to a future quantum computer.'),
  el('li', {}, 'The chat server sees when you type, when you send and your internet address, because it has to pass messages along.'),
  el('li', {}, 'This website\'s own page runs beside the chat, so avoid typing card numbers here.'),
  el('li', {}, 'This chat erases itself, but your browser\'s history still shows this website. If you\'re planning a surprise, use a private window.'));
const more = el('button', { type: 'button', class: 'pq', 'aria-expanded': 'false', onclick: () => {
  why.hidden = !why.hidden;
  more.setAttribute('aria-expanded', String(!why.hidden));
} }, icon('lock'), 'Post-quantum encrypted', icon('down'));
const bar = keepBar();
const form = el('form', { onsubmit: (e) => { e.preventDefault(); submit(); } },
  say, el('button', { class: 'send', 'aria-label': 'Send' }, icon('up')));
const face = () => button.querySelector('svg').cloneNode(true);
const panel = el('section', { class: 'panel', role: 'dialog', 'aria-label': `Chat with ${shop}`, hidden: true },
  el('header', {}, el('span', { class: 'who' }, face()), el('div', { class: 'name' }, el('b', {}, shop), more),
    el('button', { type: 'button', class: 'x', 'aria-label': 'Close chat', onclick: () => shut() }, icon('close'))),
  why,
  el('div', { class: 'msgs' }, only, helper?.box, lines, typing, note), form, bar.box);
root.append(panel);
const scroll = panel.querySelector('.msgs');

/** The shop's ready answers, as pairs of a question and its answer. */
function answers(text) {
  if (!text) return [];
  try {
    return JSON.parse(text).filter((x) => x.length === 2 && x.every((t) => t && typeof t === 'string')).slice(0, 6);
  } catch {
    console.info('Socketchat left out the helper, because its answers are damaged. Copy the line again from your inbox.');
    return [];
  }
}

/**
 * Answers common questions before anyone writes. It runs only here: the
 * server and the shop never learn what was picked. The first real message
 * ends it.
 */
function makeHelper(list) {
  if (!list.length) return null;
  const PERSON = 'Talk to a person';
  const said = el('div', { class: 'said', role: 'log', 'aria-live': 'polite', 'aria-label': 'Automatic helper' });
  const dots = typingBox();
  const opts = el('div', { class: 'opts', role: 'group', 'aria-label': 'Choose a question', tabindex: -1 });
  const box = el('div', { class: 'guide' }, said, dots, opts);
  const person = () => `Write below and it goes to a person. An answer can take a while, so ${bar.leaving() ? 'keep this tab open' : 'come back in this browser to read it'}. You don't need to give a name, an email or a phone number.`;
  const all = [...list, [PERSON, person]];
  let left = all;
  let state = 'new';
  let gone = false;
  let timer;
  let finish;

  /**
   * Puts the picked question at the top. When its answer is long, it scrolls
   * on to show the choices below, but never past the start of the answer.
   */
  const follow = (q, answer) => {
    // Its place in the layout, because a new message is still growing in.
    const from = (e) => e.offsetTop - scroll.offsetTop - scroll.scrollTop - 14;
    const end = scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop;
    scroll.scrollTop += answer ? Math.max(from(q), Math.min(from(answer), end)) : from(q);
  };
  const offer = () => opts.replaceChildren(...left.map((x) =>
    el('button', { type: 'button', class: x[0] === PERSON ? 'opt person' : 'opt', onclick: () => pick(x) }, x[0])));
  const speak = (text, from) => {
    showTyping(dots, 'The helper');
    finish = () => {
      clearTimeout(timer);
      finish = null;
      showTyping(dots, '');
      const m = el('div', { class: 'm them' }, text);
      said.append(m);
      if (state === 'on') offer();
      if (from) follow(from, m);
    };
    timer = setTimeout(() => finish(), Math.min(1800, 700 + text.length * 8));
  };
  const pick = (x) => {
    left = left.filter((y) => y !== x);
    // The pressed button goes away, and the keyboard must not lose its place.
    if (x[0] === PERSON) say.focus({ preventScroll: true });
    else opts.focus({ preventScroll: true });
    opts.replaceChildren();
    const q = el('div', { class: 'm me' }, x[0]);
    said.append(q);
    speak(x[1] === person ? person() : x[1], q);
    follow(q);
  };
  /** Forgets what was picked, because that can give away a surprise too. */
  const reset = () => {
    clearTimeout(timer);
    finish = null;
    showTyping(dots, '');
    said.replaceChildren();
    opts.replaceChildren();
    left = all;
    state = 'new';
    gone = false;
  };
  return {
    box,
    reset,
    active: () => state !== 'off' && opts,
    show(v, closed) {
      if (state === 'off' && !closed && !v.loading && !v.lines.length) reset();
      box.hidden = closed || gone;
      if (closed || v.loading || state === 'off') return;
      if (!v.lines.length) {
        if (state === 'new') {
          state = 'on';
          speak('Hi, I\'m the automatic helper. Pick a question for an answer right away, or talk to a person.');
        }
        return;
      }
      state = 'off';
      opts.replaceChildren();
      if (!said.firstChild) {
        clearTimeout(timer);
        if (root.activeElement === opts) say.focus({ preventScroll: true });
        gone = true;
        box.hidden = true;
        return;
      }
      finish?.();
      said.append(el('p', { class: 'mid' }, `A person at ${shop} answers from here. They can't see what you asked the helper, so ask again if you still need to know.`));
    },
  };
}

/**
 * Says when this browser forgets the chat, and lets the customer choose
 * sooner: on leaving, before anything is written, or now.
 */
function keepBar() {
  const box = el('div', { class: 'keep', hidden: true });
  const small = (text, onclick, name = 'b') => el('button', { type: 'button', class: name, onclick }, text);
  let sure = false;
  let v = null;
  let drawn = '';
  const count = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;
  const rest = () => {
    const secs = v.erases - now();
    if (secs <= 3600) return count(Math.max(1, Math.ceil(secs / 60)), 'minute');
    if (secs <= 48 * 3600) return count(Math.ceil(secs / 3600), 'hour');
    return count(Math.ceil(secs / 86400), 'day');
  };
  const turn = (on) => () => {
    sure = on;
    draw();
    // The question takes room, and the newest message should stay in view.
    scroll.scrollTop = scroll.scrollHeight;
  };
  const erase = async () => {
    sure = false;
    say.value = '';
    types('', true);
    await ask('erase');
    show(latest);
    panel.querySelector('.gone button')?.focus({ preventScroll: true });
  };
  const draw = () => {
    const some = v.lines.length > 0;
    if (!some) sure = false;
    // One thing at a time: no writing while the question is open.
    panel.classList.toggle('asking', sure);
    const end = `Gone ${v.leaving ? 'when you leave this website' : `in ${rest()}`}, so copy what you need.`;
    const kind = some ? (sure ? 'sure' : end) : v.can_leave ? `choose ${v.leaving}` : '';
    if (kind === drawn) return;
    drawn = kind;
    box.hidden = !kind;
    if (!some) {
      const had = root.activeElement?.type === 'checkbox';
      const c = el('input', { type: 'checkbox', onchange: () => ask('leaving', c.checked) });
      c.checked = v.leaving;
      box.replaceChildren(el('label', {}, c, 'Forget this chat when I leave'),
        v.leaving ? el('p', {}, 'Use this on a computer you share. Keep this tab open until you have your answer, because closing it erases the chat.') : '');
      if (had) c.focus();
    } else if (sure) {
      const no = small('Keep it', turn(false));
      box.replaceChildren(el('p', {}, el('b', {}, 'Erase this chat from your browser?')),
        el('p', {}, 'This clears your side of the chat, so the next person to use this browser won\'t see it. New replies won\'t show either, so get your answer first.'),
        el('div', { class: 'two' }, small('Erase chat', erase, 'b dark'), no));
      no.focus({ preventScroll: true });
    } else {
      box.replaceChildren(el('div', { class: 'one' }, el('p', {}, end), small('Erase', turn(true), 'erase')));
    }
  };
  return {
    box,
    leaving: () => !!v?.leaving,
    show(next, closed) {
      v = next;
      if (!closed && !v.loading) return draw();
      box.hidden = true;
      drawn = '';
      sure = false;
      panel.classList.remove('asking');
    },
  };
}

const NOTES = {
  expired: 'A message waited too long to be fetched and was deleted.',
  unreadable: 'A message arrived damaged and could not be opened. Ask the shop to send it again.',
  new_chat: 'The earlier chat ended, so this is a new one. Mention your last question, because the shop may not see it here.',
  closed: 'The shop closed this chat. Write again to start a new one.',
};

function line(l) {
  if (NOTES[l.who]) return el('p', { class: 'mid' }, NOTES[l.who]);
  return el('div', { class: `m ${l.who}` }, l.text);
}

function status(v) {
  const own = v.lines.filter((l) => l.who === 'me');
  const last = v.lines.at(-1);
  if (v.lines.some((l) => l.mark === 'refused')) return ['warn', 'One message was too long to send. Try it in shorter parts.'];
  if (own.some((l) => l.mark === 'waiting')) {
    if (v.phase === 'busy') return ['clock', 'The chat is busy. Keep this page open and your message sends itself in a few minutes.'];
    if (v.phase === 'away') return ['clock', 'Not sent yet. Nobody has opened the shop\'s inbox for a while, so use the shop\'s contact page if this is urgent.'];
    if (v.phase === 'ready') return ['clock', 'Sending'];
    return ['clock', 'Not sent yet. Keep this page open and it sends itself when the connection is back.'];
  }
  // Nobody should leave while the answer is being written.
  if (last?.who === 'me' && !v.typing && v.leaving) return ['check', 'Sent. Keep this tab open until you have your answer, because closing it erases the chat.'];
  if (last?.who === 'me' && !v.typing) return ['check', 'Sent. You can close this, then come back in this browser to read the reply.'];
  return null;
}

let latest = null;
let readId = '';
/** An answer counts as read once it was on screen. */
function glance() {
  const id = latest?.lines.findLast((l) => l.who === 'them')?.id;
  if (!id || id === readId || panel.hidden || document.hidden || !ask) return;
  readId = id;
  ask('read');
}
document.addEventListener('visibilitychange', glance);

/**
 * A chat that was here and went, by hand or by the clock, ends in a quiet
 * screen. If the helper greeted again, it would look as if nothing was erased.
 */
let had = false;
let over = false;
function gone() {
  return el('div', { class: 'gone' }, face(), el('b', {}, 'All gone'),
    el('p', {}, 'This chat is cleared from your browser. Your history still shows this website, so clear that too if you share this device.'),
    el('button', { type: 'button', class: 'b', onclick: () => {
      over = false;
      show(latest);
      (helper?.active() || say).focus({ preventScroll: true });
    } }, 'Start a new chat'));
}

let told = '';
function show(v) {
  latest = v;
  const closed = {
    unsafe: ['Nothing was sent', `This chat couldn't prove that it belongs to ${shop}, so it stayed closed. Use the shop's contact page instead.`],
    wrong_site: ['The chat isn\'t open on this website', 'Use the shop\'s contact page instead.'],
    old_version: ['This page is out of date', 'Reload it to get the current chat.'],
    no_storage: ['This browser can\'t save a chat', 'Without saving, a reply could never reach you. Try a normal window instead of a private one.'],
    blocked: ['The chat didn\'t open', 'This browser or website blocked the encryption, and the chat won\'t run without it. Use the shop\'s contact page instead.'],
  }[v.phase];
  if (v.loading || closed) had = over = false;
  else if (v.lines.length) [had, over] = [true, false];
  else if (had) [had, over] = [false, true];
  const quiet = !!closed || over;
  form.hidden = quiet;
  only.hidden = quiet;
  more.hidden = !!closed;
  if (closed) why.hidden = true;
  // The helper keeps the picked question in view, so only real messages scroll.
  const end = v.lines.length > 0 && scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 60;
  bar.show(v, quiet);
  helper?.show(v, quiet);
  keep(lines, v.lines, line, (e, l) => e.classList.toggle('wait', l.mark === 'waiting'));
  showTyping(typing, !closed && v.typing && shop);
  const s = closed ? null : status(v);
  const text = JSON.stringify([closed, s, v.lines.length > 0, over]);
  if (text !== told) {
    told = text;
    note.replaceChildren(
      closed ? el('div', { class: 'shut' }, el('b', {}, closed[0]), el('p', {}, closed[1]))
        : s ? el('p', { class: 'st' }, icon(s[0]), el('span', {}, s[1]))
          : over ? gone()
          : v.lines.length || helper ? '' : el('p', { class: 'hint' }, 'Ask away. You don\'t need to give a name, an email or a phone number.'));
  }
  if (end) scroll.scrollTop = scroll.scrollHeight;
  panel.dataset.phase = v.phase;
  glance();
}

async function submit() {
  const text = say.value.trim();
  if (!text || !ask) return;
  say.value = '';
  types('', true);
  if (!(await ask('say', text))) say.value = text;
  scroll.scrollTop = scroll.scrollHeight;
}

function shut() {
  types('');
  panel.hidden = true;
  button.hidden = false;
  button.focus({ preventScroll: true });
}
chat.open = () => {
  button.removeAttribute('aria-busy');
  button.hidden = true;
  panel.hidden = false;
  // Someone who opens it again wants a chat, not the end of the last one.
  if (over) {
    over = false;
    show(latest);
  }
  // Not the field while there are choices, or a phone's keyboard covers them.
  (helper?.active() || say).focus({ preventScroll: true });
  scroll.scrollTop = scroll.scrollHeight;
  glance();
};
panel.addEventListener('keydown', (e) => {
  // The shop page's own shortcuts must not fire while someone types here.
  e.stopPropagation();
  if (e.key === 'Escape') shut();
});

const text64 = (b) => btoa(Array.from(b, (c) => String.fromCharCode(c)).join(''));
const bytes64 = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));

/**
 * The chat's record on the disk, or in this tab alone when the customer
 * wants it forgotten on leaving. Then the disk holds only a random mark that
 * changes with every save. A copy of the tab has an older mark, so it never
 * goes on with keys that were used since.
 */
class Kept extends Records {
  leaving = false;
  static canLeave() {
    try {
      sessionStorage.setItem('socketchat-try', '1');
      sessionStorage.removeItem('socketchat-try');
      return true;
    } catch {
      return false;
    }
  }
  clear() {
    for (const k of ['', '-seen']) sessionStorage.removeItem(this.db.name + k);
  }
  /** Says that this tab is still here. */
  beat() {
    if (this.leaving && sessionStorage.getItem(this.db.name)) sessionStorage.setItem(`${this.db.name}-seen`, Date.now());
  }
  async customer() {
    const all = new Map(await this.take());
    if (Kept.canLeave()) {
      const here = JSON.parse(sessionStorage.getItem(this.db.name));
      const away = Date.now() - Number(sessionStorage.getItem(`${this.db.name}-seen`));
      if (here && away < 60e3 && here.mark === all.get('_mark')) {
        this.leaving = true;
        return bytes64(here.data);
      }
      this.clear();
    }
    return all.get('customer');
  }
  async save(changes) {
    if (!this.leaving) return super.save(changes);
    const mark = crypto.randomUUID();
    await super.save([['_mark', mark]]);
    const data = changes.find(([k]) => k === 'customer')[1];
    if (!data) return this.clear();
    sessionStorage.setItem(this.db.name, JSON.stringify({ mark, data: text64(data) }));
    this.beat();
  }
}
let kept = null;
// Going back must not show the chat either, so the page empties itself.
addEventListener('pagehide', () => {
  if (!latest?.leaving) return;
  kept?.beat();
  helper?.reset();
  show({ phase: 'connecting', lines: [], loading: true });
});

async function lead(tell) {
  try {
    await loadCore(`${home}/chat/f/${chat.core[0]}`, chat.core[1]);
  } catch (e) {
    console.info('Socketchat could not start its encryption.', e);
    return tell({ phase: 'blocked', lines: [] });
  }
  let records;
  let saved;
  try {
    records = await Kept.open(`socketchat-${site}`);
    saved = await records.customer();
    kept = records;
  } catch {
    return tell({ phase: 'no_storage', lines: [] });
  }
  const hours = [1, 24, 168].find((h) => h === Number(chat.keep)) || 24;
  const engine = wasm_bindgen.Window.open(site, location.pathname.slice(0, 200), saved, hours * 3600, now());
  if (!engine) return tell({ phase: 'unsafe', lines: [] });
  const conn = new Line({
    engine,
    records,
    url: `${home.replace(/^http/, 'ws')}/chat/1/ws?site=${site}`,
    view: (e) => ({ ...JSON.parse(e.view(now())), leaving: records.leaving, can_leave: Kept.canLeave() }),
    show: tell,
  });
  const acts = {
    say: (e, t) => e.say(t, now()),
    typing: (e, on) => e.typing(on),
    read: (e) => e.read(now()),
    erase: (e) => e.erase(),
    // Only before anything is written, so nothing has to leave the disk.
    leaving: (e, on) => {
      if (!JSON.parse(e.view(now())).lines.length) records.leaving = on;
    },
  };
  const pulse = setInterval(() => records.beat(), 5000);
  return {
    run: async (name, args) => acts[name] && conn.do((e) => acts[name](e, ...args)),
    stop: () => {
      clearInterval(pulse);
      conn.stop(new Lost());
    },
  };
}
show({ phase: 'connecting', lines: [], loading: true });
ask = oneTab(`socketchat-${site}`, { lead, show });
