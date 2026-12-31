// Checks a release before any of it runs. The loader on shops' pages and the
// inbox's worker both carry this text.
const KEYS = ['__KEY_0__', '__KEY_1__'];
const bytes = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
const get = (path) => fetch(home + path, { cache: 'no-cache', credentials: 'omit' });

async function check(r, last) {
  const spki = Number.isInteger(r.key) && KEYS[r.key];
  if (!spki) throw new Error('its code was signed with an unknown key');
  const body = bytes(r.body);
  const key = await crypto.subtle.importKey('spki', bytes(spki), { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify']);
  if (!(await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, bytes(r.sig), body))) {
    throw new Error('the signature on its code does not match');
  }
  const release = JSON.parse(new TextDecoder().decode(body));
  if (!(release.version >= last)) throw new Error('its code is older than what this browser already ran');
  if (!(release.until > Date.now() / 1000)) throw new Error('the signature on its code ran out');
  return release;
}
