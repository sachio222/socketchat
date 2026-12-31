// The owner's inbox and setup page. Each phone or computer that opens it is
// one device with a key of its own.
const app = document.getElementById('app');
const hash = location.hash.slice(1);
const setup = location.pathname === '/setup';
const DB = 'socketchat-inbox';

let tab = 'chats';
let filter = 'waiting';
let open = null;
let view = null;
let link = null;
let ask = null;
let started = false;
let wrongCode = false;
let refused = false;
/** The worker beside this page: `undefined` at first, `null` without one. */
let worker;
/** When a dead address was last replaced. */
let renewed = 0;
/** Replies begun and not sent, by chat. */
const drafts = new Map();
const types = typist((on) => ask('typing', open, on));
/** Opens a chat, or none, and leaves an unsent reply where it belongs. */
function choose(id) {
  if (id !== open) {
    types('');
    open = id;
    parts.input.value = drafts.get(id) || '';
  }
  draw();
}
/** The chat this tab last said it shows. */
let looking = null;
const thisTab = crypto.randomUUID();
/** An iPhone or iPad, outside the Home Screen. Macs have no touch screen. */
const iphone = navigator.standalone === false && navigator.maxTouchPoints > 0;
const store = {
  get: (k) => localStorage.getItem(k) || '',
  set: (k, v) => localStorage.setItem(k, v),
};

/** The helper's questions and answers, as pairs. */
const HELPER = { most: 6, question: 80, answer: 500 };
const written = () => JSON.parse(store.get('answers') || '[["",""]]');
const ready = () => (store.get('helper') ? written().filter((x) => x[0] && x[1]) : []);

const btn = (text, onclick, props = {}) => el('button', { type: 'button', class: 'btn', onclick, ...props }, text);
const quiet = (text, onclick, props = {}) => btn(text, onclick, { class: 'btn q', ...props });
const tip = (t) => el('p', { class: 'tip' }, t);
const title = (t) => t[0].toUpperCase() + t.slice(1);
/**
 * One choice out of a few. An empty value is the one most people need. No
 * drop-down list, because Safari styles those in a way this page forbids.
 */
function choice(id, label, options, changed) {
  const draw = () => all.forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.v === store.get(id))));
  const all = options.map(([value, text]) => el('button', { type: 'button', 'data-v': value, onclick: () => {
    store.set(id, value);
    draw();
    changed();
  } }, text));
  draw();
  return el('div', { class: 'choice' }, el('p', { id: `${id}-label` }, label),
    el('div', { class: 'seg', id, role: 'group', 'aria-labelledby': `${id}-label` }, ...all));
}

/** One message in the middle of the page, for everything but the inbox. */
function page(heading, body, ...rest) {
  app.className = 'one';
  app.replaceChildren(el('div', { class: 'card' }, el('h1', {}, heading), ...[body].flat().map(tip), ...rest));
}

const again = () =>
  quiet('Start again on this device', async () => {
    if (!confirm('This deletes the chats saved on this device. Chats on your other devices stay. Start again?')) return;
    await new Promise((ok) => {
      const r = indexedDB.deleteDatabase(DB);
      r.onsuccess = r.onerror = r.onblocked = ok;
    });
    store.set('alerts', '');
    location.reload();
  });

const PAGES = {
  connecting: () => page('Connecting', 'If this takes more than a minute, check that your chat server is running.'),
  no_storage: () =>
    page('This browser can\'t save your chats', 'Your key has to stay on this device, or you could not read a chat tomorrow. Use a normal window instead of a private one.'),
  blocked: () =>
    page('The inbox didn\'t start', 'This browser blocked the encryption, or the file was changed on its way here. Update the browser, then reload.'),
  removed: () =>
    page('This device was removed', 'It no longer gets new messages. To use it again, make a new inbox link on a device you still have.', again()),
  turned_away: () =>
    page('This device wasn\'t let in', 'Someone chose Refuse on your other device. If that was a mistake, make a new link there.', again()),
  link_used: () =>
    page('This link was already used', 'Each link lets in one device, so a photo of it is worthless later. Make a new link on a device that has your inbox. If you didn\'t use this one yourself, check your list of devices.', again()),
  link_expired: () =>
    page('This link has expired', 'Links last a day, which limits the harm if one leaks. Make a new link on a device that has your inbox.', again()),
  unsafe: () =>
    page('Your inbox stayed closed', 'The server sent something your own key didn\'t sign, so this device stopped before it shared anything. Someone may have changed your server, so check it before you try again.'),
  old_version: () => page('This page is out of date', 'Reload it to get the current inbox.', btn('Reload', () => location.reload())),
  busy: (v) => page('The server is busy', `It asked this device to wait ${v.wait} seconds. Leave the page open and it tries again by itself.`),
  waiting: (v) =>
    page('Allow this device', [
      'Look at a device that already has your inbox. If it shows the same number, press Allow there.',
      'If the number is different, someone else is using your link, so press Refuse.',
    ], el('p', { class: 'num' }, v.code)),
  setup: () => {
    const code = el('input', { 'aria-label': 'Setup code', autocomplete: 'off', spellcheck: 'false' });
    const send = (e) => {
      e.preventDefault();
      ask('code', code.value.trim().split('#').pop());
    };
    page('Use a new setup link',
      wrongCode
        ? 'That code is wrong or was already used. Each one makes one website\'s chat, and your server prints a new one when you start it with --new-site. Paste the part after the # here.'
        : 'Your server prints a setup link when it starts. Paste the part after the # here.',
      el('form', { class: 'row', onsubmit: send }, code, el('button', { class: 'btn' }, 'Set up')));
  },
};

const NOTICES = {
  try_again: 'Another device changed the list at the same moment. Try once more.',
  list_full: 'Your list of devices is full. Remove one you no longer use first.',
  not_saved: 'The server could not save that. Try again.',
};

function toast(t) {
  document.querySelector('.toast')?.remove();
  const e = el('p', { class: 'toast', role: 'status' }, t);
  document.body.append(e);
  setTimeout(() => e.remove(), 6000);
}

const visitor = (c) => `Visitor ${c.number}`;
const kind = (c) => (c.stop ? 'closed' : c.waiting ? 'waiting' : 'answered');
const parts = {};

function frame() {
  if (app.className === 'inbox') return;
  app.className = 'inbox';
  parts.nav = el('nav', { 'aria-label': 'Inbox' }, ...['chats', 'website', 'devices'].map((t) =>
    el('button', { type: 'button', 'data-t': t, onclick: () => {
      tab = t;
      link = null;
      draw();
    } }, title(t))));
  parts.body = el('div', { class: 'body' });
  app.replaceChildren(parts.nav, parts.body);
  parts.shown = null;
}

function draw() {
  if (!view) return;
  if (view.notice === 'wrong_code') wrongCode = true;
  // A lost connection keeps the inbox on screen; everything else says why.
  const stays = view.phase === 'ready' || (started && view.phase === 'connecting');
  if (!stays) {
    const key = JSON.stringify([view.phase, view.wait, view.code, wrongCode]);
    if (parts.shown !== key) {
      PAGES[view.phase](view);
      parts.shown = key;
    }
    return;
  }
  if (NOTICES[view.notice]) toast(NOTICES[view.notice]);
  frame();
  const waiting = view.chats.filter((c) => kind(c) === 'waiting').length;
  document.title = waiting ? `(${waiting}) Inbox` : 'Inbox';
  const counts = { chats: waiting, website: view.asking.length, devices: view.requests.length + Number(refused) };
  for (const b of parts.nav.children) {
    b.setAttribute('aria-current', String(b.dataset.t === tab));
    b.dataset.n = counts[b.dataset.t] || '';
  }
  if (parts.shown !== tab) {
    parts.shown = tab;
    TABS[tab].make();
  }
  glance();
}

/** What changes when the owner looks at the page, or away from it. */
function glance() {
  if (!view || app.className !== 'inbox') return;
  TABS[tab].draw();
  watch();
}

const EMPTY = {
  waiting: 'Nobody is waiting. Whoever waits longest will be at the top here.',
  answered: 'Chats move here after you reply.',
  closed: 'Close a chat when it is finished, and the list stays short on a busy day.',
};

const NOTES = {
  expired: 'A message waited more than 7 days and was deleted. Open the inbox at least once a week to get them all.',
  unreadable: 'A message arrived damaged and could not be opened. Ask the customer to send it again.',
  new_chat: 'A new chat starts here.',
  closed: 'This chat is closed. The customer may have erased their copy, and can always start a new one.',
};

const TABS = {
  chats: {
    make() {
      parts.filters = el('div', { class: 'seg', role: 'group', 'aria-label': 'Show' }, ...['waiting', 'answered', 'closed'].map((f) =>
        el('button', { type: 'button', 'data-f': f, onclick: () => {
          filter = f;
          draw();
        } }, title(f))));
      parts.off = el('p', { class: 'off', role: 'status', hidden: true }, 'Not connected. You can keep writing, and replies go out when the server answers again.');
      parts.list = el('div', { class: 'list' });
      parts.none = el('p', { class: 'center' });
      const written = () => {
        drafts.set(open, parts.input.value);
        types(parts.input.value);
      };
      parts.input = el('input', { 'aria-label': 'Reply', placeholder: 'Reply', autocomplete: 'off', maxlength: 4000, enterkeyhint: 'send', oninput: written });
      parts.input.value = drafts.get(open) || '';
      parts.title = el('b', {});
      parts.from = el('small', {});
      parts.acts = el('div', { class: 'acts' });
      parts.lines = el('div', { class: 'lines', role: 'log', 'aria-label': 'Messages' });
      parts.typing = typingBox();
      parts.scroll = el('div', { class: 'msgs' }, parts.lines, parts.typing);
      parts.at = null;
      const send = async (e) => {
        e.preventDefault();
        const text = parts.input.value.trim();
        if (!text || !open) return;
        const to = open;
        parts.input.value = '';
        drafts.delete(to);
        types('', true);
        if (await ask('say', to, text)) return;
        drafts.set(to, text);
        if (open === to) parts.input.value = text;
      };
      parts.form = el('form', { onsubmit: send }, parts.input, el('button', { class: 'send', 'aria-label': 'Send' }, icon('send')));
      const back = () => choose(null);
      parts.chat = el('section', { class: 'chat', 'aria-label': 'Chat', hidden: true },
        el('header', {},
          el('button', { type: 'button', class: 'x back', 'aria-label': 'Back to chats', onclick: back }, icon('back')),
          el('div', {}, parts.title, parts.from), parts.acts),
        parts.scroll, parts.form);
      parts.pick = el('p', { class: 'center pick' });
      parts.body.className = 'body chats';
      parts.body.replaceChildren(el('div', { class: 'side' }, parts.off, parts.filters, parts.list, parts.none), parts.chat, parts.pick);
    },

    draw() {
      const all = view.chats;
      parts.off.hidden = view.phase === 'ready';
      for (const b of parts.filters.children) {
        b.setAttribute('aria-pressed', String(b.dataset.f === filter));
        b.dataset.n = b.dataset.f === 'waiting' ? all.filter((c) => kind(c) === 'waiting').length || '' : '';
      }
      const rows = all.filter((c) => kind(c) === filter);
      const row = (c) =>
        el('button', { type: 'button', class: 'item', onclick: () => {
          choose(c.id);
          parts.input.focus({ preventScroll: true });
        } }, el('b', {}), el('small', {}), el('p', {}));
      keep(parts.list, rows, row, (e, c) => {
        e.children[0].textContent = visitor(c);
        e.children[1].textContent = kind(c) === 'waiting' ? `Waiting ${ago(c.waiting)}` : when(c.last);
        e.children[2].textContent = c.typing ? 'Typing…' : c.text;
        e.children[2].classList.toggle('now', c.typing);
        e.setAttribute('aria-current', String(c.id === open));
      });
      parts.none.hidden = rows.length > 0;
      parts.none.textContent = all.length ? EMPTY[filter] : 'Open your website and send yourself a message, so you know a customer can reach you.';
      const c = all.find((x) => x.id === open);
      parts.body.classList.toggle('reading', !!c);
      parts.chat.hidden = !c;
      parts.pick.hidden = !!c;
      parts.pick.textContent = all.length ? 'Start with the chat at the top, because that customer has waited longest.' : '';
      if (c) this.chat(c, view.full[c.id]);
    },

    chat(c, full) {
      parts.title.textContent = visitor(c);
      parts.from.textContent = [c.page && `Writing from ${c.page}`, full.post_quantum && 'Post-quantum encrypted'].filter(Boolean).join(' · ');
      const key = `${c.id} ${c.stop}`;
      if (parts.acts.dataset.key !== key) {
        parts.acts.dataset.key = key;
        const forget = () => {
          if (!confirm('Delete this chat from this device? Your other devices keep theirs.')) return;
          choose(null);
          drafts.delete(c.id);
          ask('forget', c.id);
        };
        parts.acts.replaceChildren(c.stop ? quiet('Delete from this device', forget) : quiet('Close chat', () => ask('close', c.id)));
      }
      parts.form.hidden = !!c.stop;
      const fresh = parts.at !== c.id;
      const end = fresh || parts.scroll.scrollHeight - parts.scroll.scrollTop - parts.scroll.clientHeight < 60;
      if (fresh) parts.lines.replaceChildren();
      parts.at = c.id;
      const make = (l) => (NOTES[l.who] ? el('p', { class: 'mid' }, NOTES[l.who]) : el('div', { class: `m ${l.who}` }, el('span', {}, l.text), el('small', {})));
      keep(parts.lines, full.lines, make, (e, l) => {
        if (NOTES[l.who]) return;
        e.classList.toggle('wait', l.mark === 'waiting');
        e.lastChild.textContent = { waiting: 'Not sent yet', refused: 'Too long to send' }[l.mark] || when(l.at);
      });
      if (fresh) showTyping(parts.typing, '');
      showTyping(parts.typing, c.typing && visitor(c));
      if (end) parts.scroll.scrollTop = parts.scroll.scrollHeight;
    },
  },

  website: {
    make() {
      const safe = (s) => s.replace(/[&"'<>]/g, (c) => ({ '&': '&amp;', '"': '&quot;', '\'': '&#39;', '<': '&lt;', '>': '&gt;' })[c]);
      const helper = () => JSON.stringify(ready()).replace(/[&'<>]/g, safe);
      const line = () =>
        [
          `<script async src="${location.origin}/chat/1.js"`,
          '  integrity="__LOADER_SRI__"',
          `  crossorigin="anonymous" data-chat="${view.site}"`,
          ...(ready().length ? [`  data-helper='${helper()}'`] : []),
          ...(store.get('keep-hours') ? [`  data-keep-hours="${store.get('keep-hours')}"`] : []),
          `  data-name="${safe(store.get('shop') || 'Our shop')}"`,
          `  data-color="${store.get('color') || '#17171b'}"></` + 'script>',
        ].join('\n');
      const pre = el('pre', { tabindex: 0 }, line());
      const field = (id, props) => {
        const i = el('input', { id, ...props, oninput: () => {
          store.set(id, i.value.trim());
          pre.textContent = line();
        } });
        i.value = store.get(id) || (id === 'color' ? '#17171b' : '');
        return i;
      };
      const keepFor = choice('keep-hours', 'Erase the customer\'s copy after', [['1', '1 hour'], ['', '24 hours'], ['168', '7 days']], () => (pre.textContent = line()));
      const copy = btn('Copy', async () => {
        try {
          await navigator.clipboard.writeText(pre.textContent);
          copy.textContent = 'Copied';
          setTimeout(() => (copy.textContent = 'Copy'), 2500);
        } catch {
          getSelection().selectAllChildren(pre);
          toast('Your browser blocked copying. The line is selected, so press Ctrl or Command and C.');
        }
      });
      const rows = el('div', { class: 'rows' });
      const drawRows = () => {
        const all = written();
        const keepRows = (next) => {
          store.set('answers', JSON.stringify(next.length ? next : [['', '']]));
          pre.textContent = line();
        };
        const box = (tag, i, at, props) => {
          const e = el(tag, { ...props, oninput: () => {
            all[i][at] = e.value.trim();
            keepRows(all);
          } });
          e.value = all[i][at];
          return e;
        };
        rows.hidden = !store.get('helper');
        rows.replaceChildren(...[...all.map((x, i) => el('div', { class: 'qa' },
          el('label', {}, 'Question', box('input', i, 0, { maxlength: HELPER.question, placeholder: 'How long does delivery take?' })),
          el('label', {}, 'Answer', box('textarea', i, 1, { maxlength: HELPER.answer, rows: 3 })),
          all.length > 1 && quiet('Remove', () => {
            keepRows(all.filter((y) => y !== x));
            drawRows();
          }))), all.length < HELPER.most && quiet('Add a question', () => {
          keepRows([...all, ['', '']]);
          drawRows();
          [...rows.querySelectorAll('input')].at(-1).focus();
        })].filter(Boolean));
      };
      const on = el('input', { id: 'helper', type: 'checkbox', onchange: () => {
        store.set('helper', on.checked ? '1' : '');
        pre.textContent = line();
        drawRows();
      } });
      on.checked = !!store.get('helper');
      drawRows();
      parts.homes = el('div', { class: 'homes', role: 'status' });
      parts.asking = el('div', { class: 'stack' });
      parts.body.className = 'body pane';
      parts.body.replaceChildren(el('div', { class: 'wrap' },
        el('h1', {}, 'Your website'), parts.asking, parts.homes,
        el('h2', {}, 'The line for your site'),
        el('div', { class: 'fields' },
          el('label', { for: 'shop' }, 'Shop name', field('shop', { maxlength: 40, autocomplete: 'organization' })),
          el('label', { for: 'color' }, 'Color', field('color', { type: 'color' }))),
        tip('Use the name customers know you by, because they look for it before they write something private. A dark color keeps the white text on it readable.'),
        keepFor,
        tip('Customers often share a computer with the person they\'re buying for. A short time protects the surprise. A longer one lets you write again later, because nothing reaches them once the chat is erased. The time starts when they read your answer, and an unanswered question waits 7 days.'),
        el('label', { class: 'switch', for: 'helper' }, on, 'Automatic helper'),
        tip('Quick answers keep people on your site while you\'re busy, and they can still ask for you. Start with what customers ask most, such as price and delivery. Anyone can read these answers, so leave out private details.'),
        rows,
        el('div', { class: 'code' }, pre, copy),
        tip('Paste it just before </body>, so your page appears first and the chat button follows. After you change anything here, paste the new line over the old one.')));
    },

    draw() {
      const { homes, asking } = view;
      const key = JSON.stringify(homes);
      if (parts.homes.dataset.key !== key) {
        parts.homes.dataset.key = key;
        parts.homes.replaceChildren(homes.length
          ? el('p', { class: 'good' }, icon('check'), `Chat is on for ${homes.join(', ')}`)
          : el('p', { class: 'wait' }, icon('clock'), 'Waiting for your site to load the line. The first website that does becomes its home, so paste it on the real one first.'));
      }
      keep(parts.asking, asking.map((h) => ({ id: h })), ({ id }) =>
        el('div', { class: 'alert' },
          el('b', {}, `Your line was opened on ${id}`),
          tip('Allow it if this is your own preview or second shop. On a site you don\'t know, a stranger could collect questions meant for you.'),
          el('div', { class: 'row' }, btn('Allow', () => ask('host', id, true)), quiet('Not mine', () => ask('host', id, false)))));
    },
  },

  devices: {
    make() {
      parts.requests = el('div', { class: 'stack' });
      parts.refused = el('div', { class: 'stack', hidden: true }, el('div', { class: 'alert' },
        el('b', {}, 'Your server sent code without a valid signature'),
        tip('This device keeps using its own checked copy. If you didn\'t expect this, find out who can change your server before you add a device, because a new one has no copy of its own yet.')));
      parts.devices = el('div', { class: 'stack' });
      parts.link = el('div', { class: 'add' });
      parts.linked = undefined;
      parts.alerts = el('div', { class: 'alerts' });
      parts.body.className = 'body pane';
      parts.body.replaceChildren(el('div', { class: 'wrap' },
        el('h1', {}, 'Your devices'), parts.refused, parts.requests,
        tip('Keep your inbox on two devices. If you lose the only one, its chats are gone and you need a new line.'),
        parts.devices, parts.link, parts.alerts,
        el('h2', {}, 'Old chats on this device'),
        choice('tidy', 'Delete closed chats after', [['7', '7 days'], ['', '30 days'], ['90', '90 days'], ['0', 'Never']], () => ask('tidy')),
        tip('Whoever picks up this device can read every chat still on it, so keep them only as long as you look things up in them. Open chats stay.')));
    },

    draw() {
      parts.refused.hidden = !refused;
      const reply = (key, yes) => {
        link = null;
        ask('answer', key, yes);
      };
      keep(parts.requests, view.requests.map((r) => ({ id: r.key, ...r })), (r) =>
        el('div', { class: 'alert' },
          el('b', {}, 'A device wants to open your inbox'),
          el('p', { class: 'num' }, r.code),
          tip('Allow it only if the device in your hand shows this number. It will read every new chat and can answer as you.'),
          el('div', { class: 'row' }, btn('Allow', () => reply(r.key, true)), quiet('Refuse', () => reply(r.key, false)))));
      const remove = (d) => {
        if (confirm('Remove this device? It stops getting messages. If it was stolen while unlocked, also make a new line, because it held your key.')) ask('remove', d.key);
      };
      keep(parts.devices, view.devices.map((d) => ({ id: d.key, ...d })), (d) =>
        el('div', { class: 'dev' },
          el('div', {}, el('b', {}, d.me ? 'This device' : 'Another device'), el('small', {}, `Added ${when(d.added)}`)),
          !d.me && quiet('Remove', () => remove(d))));
      const state = alertState();
      if (parts.alerts.dataset.state !== state) {
        parts.alerts.dataset.state = state;
        parts.alerts.replaceChildren(...(state ? [el('h2', {}, 'Alerts on this device'), ...ALERTS[state]()] : []));
      }
      if (parts.linked === link) return;
      parts.linked = link;
      if (link) parts.link.replaceChildren(qrBox());
      else {
        parts.link.replaceChildren(btn('Add a phone or computer', async () => {
          link = (await ask('link')) || null;
          if (!link) toast('No link was made. Check your connection, then try again.');
          draw();
        }));
      }
    },
  },
};

function qrBox() {
  const url = `${location.origin}/inbox#${link.text}`;
  const copy = quiet('Copy the link instead', async () => {
    try {
      await navigator.clipboard.writeText(url);
      copy.textContent = 'Copied';
    } catch {
      toast('Your browser blocked copying. Scan the code instead.');
    }
  });
  return el('div', { class: 'qrbox' }, qrImage(link.qr),
    el('div', {}, el('b', {}, 'Point your phone\'s camera here'),
      tip('The link works once and for a day. Don\'t send it to anyone, because whoever opens it can ask to answer as you.'),
      copy));
}

function qrImage(bits) {
  const n = Math.sqrt(bits.length);
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  s.setAttribute('viewBox', `0 0 ${n + 8} ${n + 8}`);
  s.setAttribute('class', 'qr');
  s.setAttribute('role', 'img');
  s.setAttribute('aria-label', 'QR code with your inbox link');
  const p = document.createElementNS(ns, 'path');
  let d = '';
  for (let i = 0; i < bits.length; i++) {
    if (bits[i] === '1') d += `M${(i % n) + 4} ${Math.floor(i / n) + 4}h1v1h-1z`;
  }
  p.setAttribute('d', d);
  s.append(p);
  return s;
}

// ---- Alerts ----

const offer = (props) => [
  tip('Someone who asks a question may leave your site within minutes. An alert helps you answer while they are still there.'),
  btn('Turn on alerts', turnOn, props),
];
const ALERTS = {
  off: () => offer(),
  starting: () => offer({ disabled: true }),
  on: () => [
    tip('Alerts are on. They say only "A customer wrote", so a phone on the counter gives nothing away. Each chat alerts you once until you open it.'),
    quiet('Turn off', turnOff),
  ],
  blocked: () => [tip(`This browser blocks alerts from your inbox, so a customer could wait without you knowing. In the browser's settings, allow notifications for ${location.host}, then come back here.`)],
  none: () => [tip('This browser can\'t show alerts, so keep this page open while your shop is. To get them, open your inbox in a normal window of an up-to-date Chrome, Edge, Firefox or Safari.')],
  old: () => [tip('Alerts need iOS 16.4 or later. Update this device, then open your inbox again.')],
  iphone: () => [
    tip('On an iPhone or iPad, alerts only reach an inbox on the Home Screen. Press "Add a phone or computer" above, copy the link and open it in Safari. Then choose Share, then Add to Home Screen, and open your inbox from the new icon.'),
    tip('The icon counts as a new device, so allow it here when it asks, and turn on its alerts there.'),
  ],
};

function alertState() {
  if (!view.alert_key) return '';
  if (iphone) return 'iphone';
  if (worker === null || !('PushManager' in window && 'Notification' in window)) return navigator.standalone ? 'old' : 'none';
  if (Notification.permission === 'denied') return 'blocked';
  if (view.alerts && Notification.permission === 'granted') return 'on';
  return worker ? 'off' : 'starting';
}

const keyOf = (sub) =>
  btoa(String.fromCharCode(...new Uint8Array(sub.options.applicationServerKey))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=/g, '');
const subscribe = () =>
  worker.pushManager.subscribe({
    userVisibleOnly: true,
    applicationServerKey: Uint8Array.from(atob(view.alert_key.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0)),
  });
function give(sub) {
  store.set('alerts', 'on');
  store.set('alert-at', sub.endpoint);
  return ask('alert', sub.endpoint);
}

/** Safari asks for permission only when this is the first call of a press. */
async function turnOn() {
  try {
    await give(await subscribe());
  } catch (e) {
    console.info('Alerts stayed off.', e);
    if (Notification.permission === 'default') toast('Alerts stayed off. Press the button again and choose Allow to get them.');
    if (Notification.permission === 'granted') toast('Your browser could not reach its alert service. Check your connection, then try again.');
  }
  glance();
}

async function turnOff() {
  store.set('alerts', '');
  await ask('alert', undefined);
  await (await worker.pushManager.getSubscription())?.unsubscribe();
}

/**
 * Keeps alerts working without a press: after the browser changed the
 * address, the server got another key, or the push company dropped the old
 * address. A dead one is replaced at most once an hour.
 */
async function keepAlerts() {
  if (!worker || !view.alert_key || store.get('alerts') !== 'on' || !('PushManager' in window && 'Notification' in window)) return;
  if (Notification.permission !== 'granted') {
    if (view.alerts) await ask('alert', undefined);
    return;
  }
  await navigator.locks.request('socketchat-alerts', { ifAvailable: true }, async (mine) => {
    if (!mine) return;
    let sub = await worker.pushManager.getSubscription();
    const died = !view.alerts && sub?.endpoint === store.get('alert-at');
    if (died) {
      if (Date.now() - renewed < 3600e3) return;
      renewed = Date.now();
    }
    if (sub && (died || keyOf(sub) !== view.alert_key)) {
      await sub.unsubscribe();
      sub = null;
    }
    sub ||= await subscribe();
    if (!view.alerts || sub.endpoint !== store.get('alert-at')) await give(sub);
  }).catch((e) => console.info('Alerts could not be renewed.', e));
}

/** Tells the server which chat is on screen, so that one stays quiet. */
function watch() {
  const seen = tab === 'chats' && !document.hidden && document.hasFocus() && view.chats.some((c) => c.id === open && !c.stop) ? open : null;
  // Another tab may have taken over, and it starts without knowing.
  if (seen === looking && !(seen && !view.seen)) return;
  looking = seen;
  ask('viewing', seen, thisTab);
}
addEventListener('focus', glance);
addEventListener('blur', glance);
document.addEventListener('visibilitychange', glance);

/**
 * From the next visit on, this device runs only signed code. A browser
 * without workers, such as a private window, keeps loading it unchecked.
 */
function keepCode() {
  const sw = navigator.serviceWorker;
  const found = (r) => {
    worker = r;
    glance();
    keepAlerts();
  };
  if (!sw) return found(null);
  sw.ready.then(found);
  sw.addEventListener('message', ({ data }) => {
    refused = !!data.refused;
    draw();
  });
  sw.register('/worker.js', { updateViaCache: 'none' })
    .catch(async (e) => {
      console.info(`This inbox keeps no checked copy of its code: ${e.message}`);
      // One from an earlier visit still works.
      if (!(await sw.getRegistration())?.active) found(null);
    });
  sw.controller?.postMessage('refused?');
}

function show(v) {
  const dropped = view?.alerts && !v.alerts && v.phase === 'ready';
  view = v;
  if (v.phase === 'ready' && !started) {
    started = true;
    keepCode();
    if (setup) tab = 'website';
  }
  draw();
  if (dropped) keepAlerts();
}

async function lead(tell) {
  try {
    await loadCore('__WASM__', '__WASM_SHA__');
  } catch (e) {
    console.info('The inbox could not start its encryption.', e);
    tell({ phase: 'blocked' });
    return null;
  }
  let records;
  let saved;
  try {
    records = await Records.open(DB);
    saved = await records.take();
  } catch {
    tell({ phase: 'no_storage' });
    return null;
  }
  let engine;
  let seen = null;
  if (saved.length) {
    engine = wasm_bindgen.Inbox.saved();
    for (const [k, v] of saved) engine.load(k, v);
    if (!engine.ready()) {
      page('Your saved inbox didn\'t open', 'Something on this device damaged it. Your other devices still have their chats, so start again here and add this device with a new link.', again());
      return null;
    }
  } else if (setup && hash) engine = wasm_bindgen.Inbox.make(hash);
  else if (hash) engine = wasm_bindgen.Inbox.link(hash, now());
  if (!engine) {
    page('Open your inbox link', setup
      ? 'Your server prints a setup link when it starts. Open that whole link here, with the part after the #.'
      : 'On a device that has your inbox, go to Devices and press "Add a phone or computer". Then scan the code with this one.');
    return null;
  }
  const conn = new Line({
    engine,
    records,
    url: `${location.origin.replace(/^http/, 'ws')}/chat/1/ws?site=${engine.site()}`,
    view: (e) => {
      const v = JSON.parse(e.view(now()));
      v.seen = !!seen;
      v.full = Object.fromEntries(v.chats.map((c) => [c.id, JSON.parse(e.chat(c.id))]));
      return v;
    },
    show: (v) => {
      // Saved by now, so the secret can leave the address bar.
      if (location.hash && !saved.length) history.replaceState(null, '', location.pathname);
      tell(v);
    },
  });
  const tidy = (e) => {
    const days = Number(store.get('tidy') || 30);
    if (days) e.tidy(days, now());
  };
  conn.do(tidy);
  const hourly = setInterval(() => conn.do(tidy), 3600e3);
  const acts = {
    tidy,
    code: (e, c) => e.setup_code(c, now()),
    say: (e, id, t) => e.say(id, t, now()),
    typing: (e, id, on) => e.typing(id, on),
    close: (e, id) => e.close(id),
    forget: (e, id) => e.forget(id),
    answer: (e, k, yes) => e.answer(k, yes, now()),
    remove: (e, k) => e.remove(k, now()),
    host: (e, h, yes) => e.answer_host(h, yes),
    alert: (e, address) => e.alert_at(address),
    // One tab goes blank as another comes to the front, in either order.
    viewing: (e, id, who) => {
      if (id) seen = who;
      else if (seen === who) seen = null;
      else return;
      e.viewing(id || undefined);
    },
    link: (e) => {
      const text = e.new_link(now());
      return !!text && { text, qr: wasm_bindgen.qr(`${location.origin}/inbox#${text}`) };
    },
  };
  return {
    run: async (name, args) => acts[name] && conn.do((e) => acts[name](e, ...args)),
    stop: () => {
      clearInterval(hourly);
      conn.stop(new Lost());
    },
  };
}

function begin() {
  ask = oneTab(DB, { lead, show });
}

/** The first place that opens a link uses it up, so this asks first. */
async function first() {
  const known = (await indexedDB.databases?.())?.some((d) => d.name === DB);
  if (known || setup || !hash) return begin();
  page('Open your inbox here?', iphone
    ? [
        'To keep it as an app, first choose Share, then Add to Home Screen, and open it from the new icon. The Home Screen keeps its own storage, and this link works in one place only.',
        'Or stay in this browser and bookmark the page.',
      ]
    : 'The link works on one device only. Open it on the one you will answer customers from.',
  btn(iphone ? 'Stay in this browser' : 'Open it here', begin));
}
first();
