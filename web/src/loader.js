// The one script a shop pastes. Pasted lines pin it by its hash, so it never
// changes: web/lib.mjs stops the build if it does. It runs only code signed
// with one of two release keys.
(async () => {
const me = document.currentScript;
const site = me?.dataset.chat;
if (!site || me.socketchat) return;
me.socketchat = true;
const home = new URL(me.src).origin;
const LAST = 'socketchat-release';
/*CHECK*/
const hidden = (why) => console.info(`Socketchat is hidden: ${why}`);
try {
  const r = await (await get('/chat/release.json')).json();
  // A shop's page may block storage. Then only the end date limits how old
  // the code can be.
  let last = 0;
  try {
    last = Number(localStorage.getItem(LAST)) || 0;
  } catch {}
  const release = await check(r, last);
  const s = document.createElement('script');
  s.src = `${home}/chat/f/${release.files.start[0]}`;
  s.integrity = release.files.start[1];
  s.crossOrigin = 'anonymous';
  s.socketchat = { me, site, home, release };
  s.onload = () => {
    try {
      localStorage.setItem(LAST, release.version);
    } catch {}
  };
  s.onerror = () => hidden('its code was missing or changed');
  document.head.append(s);
} catch (e) {
  hidden(e.message);
}
})();
