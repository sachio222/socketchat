// Draws the button on a shop's page. The chat, with its encryption, loads
// when someone opens it. The loader checked the release that names both.
const { me, site, home, release } = document.currentScript.socketchat;
const name = me.dataset.name || location.hostname.replace(/^www\./, '');
const color = /^#[0-9a-f]{6}$/i.test(me.dataset.color || '') ? me.dataset.color : '#17171b';

/** How light a colour is, from 0 to 1, or null when it is see-through. */
function light(css) {
  const c = css.match(/^rgba?\((\d+), (\d+), (\d+)(?:, ([\d.]+))?\)$/);
  if (!c || Number(c[4] ?? 1) < 0.5) return null;
  const [r, g, b] = c.slice(1, 4).map((v) => (v / 255) ** 2.2);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Fits the chat to the page: dark on a dark page, and in the page's font. */
function dress(host) {
  const page = getComputedStyle(document.body);
  const back = light(page.backgroundColor) ?? light(getComputedStyle(document.documentElement).backgroundColor) ?? 1;
  const dark = back < 0.18;
  const own = light(`rgb(${[1, 3, 5].map((i) => parseInt(color.slice(i, i + 2), 16)).join(', ')})`);
  // A near-black button would vanish on a dark page.
  const accent = dark && own < 0.04 ? '#f4f2ee' : color;
  host.classList.toggle('dark', dark);
  host.style.setProperty('--accent', accent);
  // Above this, dark words are easier to read on the colour than white ones.
  host.style.setProperty('--on', (accent === color ? own : 1) > 0.18 ? '#17171b' : '#fff');
  // Times is what a browser uses when the page chose nothing.
  if (!/^"?Times( New Roman)?"?$/.test(page.fontFamily)) host.style.setProperty('--font', page.fontFamily);
}

/**
 * Erases a chat whose time has come, on every page of the shop, because the
 * chat itself only loads when someone opens it.
 */
function forget() {
  const at = `socketchat-${site}`;
  try {
    // A chat that ends on leaving, in a tab that left over a minute ago.
    const away = Date.now() - Number(sessionStorage.getItem(`${at}-seen`));
    if (away > 60e3) for (const k of [at, `${at}-seen`]) sessionStorage.removeItem(k);
  } catch {}
  try {
    const r = indexedDB.open(at, 1);
    // No chat was ever here, so nothing should say that one was.
    r.onupgradeneeded = () => r.transaction.abort();
    r.onerror = (e) => e.preventDefault();
    r.onsuccess = () => {
      const t = r.result.transaction('r', 'readwrite');
      const s = t.objectStore('r');
      s.get('until').onsuccess = ({ target }) => {
        const now = Math.floor(Date.now() / 1000);
        const until = target.result && Number(new TextDecoder().decode(target.result));
        if (until && until <= now) for (const k of ['customer', 'until']) s.delete(k);
        if (until) return;
        // From before chats erased themselves: a week from now.
        const week = new TextEncoder().encode(String(now + 7 * 86400));
        s.getKey('customer').onsuccess = (e) => e.target.result && s.put(week, 'until');
      };
      t.oncomplete = t.onabort = () => r.result.close();
    };
  } catch {}
}

async function start() {
  // No button without a server behind it: a message nobody can receive is
  // worse than no chat.
  let r;
  try {
    r = await (await fetch(`${home}/chat/1/site/${site}`, { credentials: 'omit' })).json();
  } catch {
    r = { why: 'unreachable' };
  }
  if (!r.ok) {
    const why = {
      away: 'nobody opened the inbox for 30 days. Open it once and the button returns.',
      no_site: 'the server does not know this line. Copy the line again from your inbox.',
      other_site: 'this website is not allowed yet. Open your inbox to allow it.',
      busy: 'the server is busy. Try again in a minute.',
      unreachable: 'the chat server did not answer.',
    }[r.why];
    return console.info(`Socketchat is hidden: ${why}`);
  }
  const host = document.createElement('div');
  const root = host.attachShadow({ mode: 'open' });
  const css = new CSSStyleSheet();
  css.replaceSync(`/*CSS*/`);
  root.adoptedStyleSheets = [css];
  dress(host);
  const b = document.createElement('button');
  b.className = 'launch';
  b.type = 'button';
  b.setAttribute('aria-label', `Chat with ${name}`);
  b.innerHTML = '<svg class="face" viewBox="0 0 32 32" aria-hidden="true"><path class="bubble" d="M16 5c7 0 12 4.3 12 10s-5 10-12 10c-1.3 0-2.5-.1-3.7-.4L6.5 28l1.3-5.3C5.4 20.9 4 18.2 4 15 4 9.3 9 5 16 5z"/><path class="eye" d="M12.3 11.8v2.2"/><path class="eye wink" d="M19.7 11.8v2.2"/><path class="smile" d="M11.5 17.6q4.5 3.6 9 0"/></svg>';
  root.append(b);
  document.body.append(host);
  const chat = { site, home, name, root, button: b, core: release.files.core, helper: me.dataset.helper, keep: me.dataset.keepHours };
  b.onclick = () => {
    dress(host);
    if (chat.open) return chat.open();
    if (b.getAttribute('aria-busy')) return;
    b.setAttribute('aria-busy', 'true');
    const s = document.createElement('script');
    s.src = `${home}/chat/f/${release.files.chat[0]}`;
    s.integrity = release.files.chat[1];
    s.crossOrigin = 'anonymous';
    s.socketchat = chat;
    s.onload = () => chat.open?.();
    s.onerror = () => {
      s.remove();
      b.removeAttribute('aria-busy');
      console.info('Socketchat did not open: its code was missing or changed.');
    };
    document.head.append(s);
  };
}
forget();
if (document.body) start();
else addEventListener('DOMContentLoaded', start);
