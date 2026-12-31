# Website chat

Website chat puts an end-to-end encrypted chat window on your website. Customers write without an account, you answer from an inbox in your browser, and the server in between passes on messages it cannot read. It uses the same post-quantum group encryption as the Socketchat app.

This guide covers trying it on your own computer, running it for a real website, and keeping it up to date.

Website chat is new, and nobody outside the project has reviewed its security yet. It has been tested in Chrome, Firefox and WebKit, the engine Safari uses, on a Mac. It has not been tested on a real iPhone or on Shopify, WordPress or Squarespace. Read [what it does not protect](../SECURITY.md#website-chat) before you use it for anything sensitive.

## How the parts fit

- **Chat server.** One program, `socketchat-web`, with its data in one folder. It holds locked messages until every device of yours has them, for 7 days at most.
- **Chat window.** One `<script>` line you paste into your website. It loads the button, and the encryption only once a visitor opens the chat.
- **Inbox.** A page on your chat server, at `/inbox`. Your keys and chats live in that browser and nowhere else, so add a second device early.
- **Release keys.** You sign the browser files with a key that stays off the server. A visitor's browser runs only code signed with it, so files changed on the server do not run on your website.

## Try it on your own computer

You need the Rust toolchain from [rustup.rs](https://rustup.rs) and [Node.js](https://nodejs.org). It was tested with Node 26. On Linux, also run `sudo apt install build-essential pkg-config libssl-dev`.

Get the code and the two tools that build it for a browser:

```
git clone https://github.com/sachio222/socketchat
cd socketchat
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.128
```

Build it and start a test shop:

```
node web/build.mjs
cargo build --locked -p socketchat-web-server
node web/demo/start.mjs
```

The last command prints a setup link that makes your inbox, and the address of a test shop. Open the setup link, copy the line from the Website page, and paste it into the box on the test shop. A chat button appears there, and what you write arrives in the inbox. Ctrl-C stops both.

This build is signed with throwaway keys made on your computer. The server refuses to serve it on a public address.

## Run it for your website

You need a Linux server that stays online and an address for the chat, such as `chat.example.com`, that points to it. Visitors' browsers need HTTPS, so a web server such as [Caddy](https://caddyserver.com) sits in front.

### 1. Make release keys

Do this on your own computer, never on the server. Whoever holds a private key can put code on your website that every visitor's browser accepts.

```
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -aes-256-cbc -out current.pem
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -aes-256-cbc -out spare.pem
```

Each command asks for a passphrase. Keep the two files in different safe places. Every line you paste into a website carries both public keys, so the spare lets you go on if you lose the first one. Lose both, and every website needs a new line.

Write the public halves into `web/release-keys.json`:

```
pub() { openssl pkey -in "$1" -pubout -outform DER | openssl base64 -A; }
printf '{"current": "%s", "spare": "%s"}\n' "$(pub current.pem)" "$(pub spare.pem)" > web/release-keys.json
```

### 2. Build and sign the browser files

```
node web/build.mjs --production
node web/sign.mjs --key current.pem --version 1
```

A signature lasts 180 days unless you add `--days`, up to 400. After that date the chat button hides on your website until you sign again, so put the date in your calendar. The server prints a warning from 30 days before.

### 3. Install the server

Build the program on the server, or on a Linux machine with the same system and processor:

```
cargo build --release --locked -p socketchat-web-server
```

On the server, make an account for it and put the files in place. `web/dist` is the folder you signed in step 2:

```
sudo useradd --system --home-dir /var/lib/socketchat-web --shell /usr/sbin/nologin socketchat-web
sudo install -d -o socketchat-web -g socketchat-web -m 700 /var/lib/socketchat-web
sudo install -m 755 target/release/socketchat-web /usr/local/bin/socketchat-web
sudo mkdir -p /usr/local/share/socketchat-web
sudo cp -r web/dist /usr/local/share/socketchat-web/1
```

Save this as `/etc/systemd/system/socketchat-web.service`, with your own address:

```
[Unit]
Description=socketchat website chat
After=network-online.target
Wants=network-online.target

[Service]
User=socketchat-web
Group=socketchat-web
ExecStart=/usr/local/bin/socketchat-web --public https://chat.example.com --data /var/lib/socketchat-web --web /usr/local/share/socketchat-web/1 --behind-proxy
Restart=on-failure
KillSignal=SIGINT
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=/var/lib/socketchat-web

[Install]
WantedBy=multi-user.target
```

Add this to your Caddyfile, and Caddy gets the HTTPS certificate by itself:

```
chat.example.com {
	reverse_proxy 127.0.0.1:8780
}
```

`--behind-proxy` tells the server to take each visitor's address from Caddy, so that one busy visitor cannot use up everyone's speed limit. The server listens on this computer only and refuses any other address.

Start both, and read the setup link:

```
sudo systemctl daemon-reload
sudo systemctl enable --now socketchat-web
sudo systemctl reload caddy
sudo journalctl -u socketchat-web | grep setup
```

### 4. Paste the line

Open the setup link in the browser you will answer from. It works once, and whoever opens it first owns the inbox. Pick your shop's name and color, copy the line, and paste it into your website before `</body>`. The chat takes your page's font, and turns dark on a dark page, so there is nothing to style.

The first website that loads the line gets the chat. When another one tries, your inbox asks you first, so nobody can put your chat on their site.

Then open Devices in the inbox and add your phone or a second computer. Your chats exist only on your devices: lose the only one, and they are gone and your website needs a new line.

### 5. If your website has a Content Security Policy

A Content Security Policy is a header that lists what a page may load. If your website sends one, it blocks the chat until you add these to it:

| Directive | Add |
|---|---|
| `script-src` | `https://chat.example.com 'wasm-unsafe-eval'` |
| `connect-src` | `https://chat.example.com wss://chat.example.com` |

`'wasm-unsafe-eval'` lets the browser start the encryption, which is WebAssembly. It does not allow `eval` in scripts.

## What visitors keep, and for how long

A visitor's browser keeps the chat so they can come back for your answer. On a shared computer, that can give away a present, so the chat erases itself:

- 24 hours after they read your answer. You can pick 1 hour or 7 days under Website in the inbox.
- 7 days after their last message, when no answer came.
- At once, when they press Erase. The window then says "All gone", and stays quiet until they start a new chat or open it again.
- When they leave, if they ticked "Forget this chat when I leave" before writing.

A browser can only erase while a page of your website is open. An expired chat stays in the browser's files until the next visit, where someone with technical skill could find it. Your own copy stays in your inbox, and closed chats there are deleted after 30 days unless you change that under Devices.

## Answer common questions automatically

Under Website, the inbox has an automatic helper: up to 6 questions with your answers, which visitors pick from before they write to you. It runs in the visitor's browser and tells nobody what they picked. The answers sit in your website's code, where anyone can read them, so leave out private details. Paste the new line into your website after each change.

## Update

1. Get the new code and build the browser files again, as in step 2, with a version one higher: `node web/sign.mjs --key current.pem --version 2`. Browsers refuse a lower one.
2. Copy `web/dist` to a new folder, such as `/usr/local/share/socketchat-web/2`, and the new program over the old one.
3. Change `--web` in the service file, then run `sudo systemctl daemon-reload` and `sudo systemctl restart socketchat-web`.

The line on your website stays the same. To extend the end date without new code, sign the same files again with a higher version and copy them the same way.

To go back after a bad update, sign the older files with a version above the bad one. Putting the old folder back does not work for visitors who already ran the newer one.

## Back up

The data folder holds the database, `web.db` with its `-wal` and `-shm` files, and `alerts.key`, which phone alerts depend on. Stop the service, copy the whole folder, and start it again. The backup cannot open your chats, because their keys are on your devices. A second device in the inbox is the backup of your chats.

## One server for several websites

Each website can have its own chat and inbox. Stop the service and run the program once with `--new-site`:

```
sudo systemctl stop socketchat-web
sudo -u socketchat-web /usr/local/bin/socketchat-web --public https://chat.example.com --data /var/lib/socketchat-web --web /usr/local/share/socketchat-web/1 --behind-proxy --new-site
```

It prints a setup link. Press Ctrl-C, start the service again, and open the link. Use a separate browser profile for each inbox, because one browser holds one.

## Test it

```
cargo test -p socketchat-web -p socketchat-web-server --all-features
node --test web/test/release.test.mjs web/test/sign.test.mjs
```

The browser tests drive a real browser through whole chats, on a computer with Chrome:

```
node web/build.mjs
cargo build -p socketchat-web-server --bins --example practice
node web/test/browser.mjs chrome
node web/test/updates.mjs chrome
node web/test/alerts.mjs chrome
node web/test/helper.mjs chrome
node web/test/erase.mjs chrome
```

`firefox` and `webkit` work in place of `chrome`. WebKit also needs the `PLAYWRIGHT` variable set to a playwright-core folder.
