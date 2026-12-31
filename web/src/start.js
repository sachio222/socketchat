// Draws the button on a shop's page. The chat, with its encryption, loads
// when someone opens it. The loader checked the release that names both.
const { me, site, home, release } = document.currentScript.socketchat;
const name = me.dataset.name || location.hostname.replace(/^www\./, '');
const color = /^#[0-9a-f]{6}$/i.test(me.dataset.color || '') ? me.dataset.color : '#17171b';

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
  host.style.setProperty('--accent', color);
  const b = document.createElement('button');
  b.className = 'launch';
  b.type = 'button';
  b.setAttribute('aria-label', `Chat with ${name}`);
  b.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 5h16v11H11l-4.5 4v-4H4z"/></svg>';
  root.append(b);
  document.body.append(host);
  const chat = { site, home, name, root, button: b, core: release.files.core, helper: me.dataset.helper, keep: me.dataset.keepHours };
  b.onclick = () => {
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
