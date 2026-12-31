//! Real browsers' code and the real server, joined without a network, so a
//! test can cut a line, lose an answer or be the server that cheats.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::IpAddr;

use socketchat_web::customer::Customer;
use socketchat_web::device::Device;
use socketchat_web::link::InboxLink;
use socketchat_web::session::Out;
use socketchat_web::wire::{decode, encode, ToBrowser};
use socketchat_web::{Key, RoomId};
use socketchat_web_server::alerts::Alert;
use socketchat_web_server::hub::{Deliver, Entrance, Hub, Limits, SessionId};

pub const SHOP: &str = "marlowe.example";

// One per browser in a test, so the size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Engine {
    C(Customer),
    D(Device),
}

pub struct Tab {
    pub engine: Engine,
    pub sid: Option<SessionId>,
    /// What this browser has on disk.
    pub disk: BTreeMap<String, Vec<u8>>,
    pub host: String,
    pub ip: IpAddr,
    /// Every frame this browser sent.
    pub sent: Vec<Vec<u8>>,
}

type Tamper = Box<dyn FnMut(usize, ToBrowser) -> Vec<ToBrowser>>;

pub struct World {
    pub hub: Hub,
    pub now: u64,
    pub tabs: Vec<Tab>,
    /// A server that changes what it passes on.
    pub tamper: Option<Tamper>,
    /// Answers still to lose, by browser: the server acts and the browser
    /// never hears.
    pub deaf: Option<usize>,
    /// Alerts the server wants sent.
    pub alerts: Vec<Alert>,
}

pub fn ip(n: u8) -> IpAddr {
    IpAddr::from([10, 0, 0, n])
}

impl World {
    pub fn new() -> World {
        World::with(Limits::default())
    }

    pub fn with(l: Limits) -> World {
        World {
            hub: Hub::open(None, l).unwrap(),
            now: socketchat_core::now_unix(),
            tabs: Vec::new(),
            tamper: None,
            deaf: None,
            alerts: Vec::new(),
        }
    }

    /// A server with one site and its first device, which is browser 0.
    pub fn shop() -> World {
        let mut w = World::new();
        w.owner();
        w
    }

    pub fn owner(&mut self) -> usize {
        let code = self.hub.new_code().unwrap();
        let i = self.add(Engine::D(Device::make_site(code)), "", ip(1));
        self.connect(i);
        i
    }

    pub fn add(&mut self, engine: Engine, host: &str, ip: IpAddr) -> usize {
        self.tabs.push(Tab {
            engine,
            sid: None,
            disk: BTreeMap::new(),
            host: host.into(),
            ip,
            sent: Vec::new(),
        });
        self.tabs.len() - 1
    }

    pub fn site(&self) -> Key {
        *self.device(0).site()
    }

    /// A new customer on the shop's website, connected.
    pub fn customer(&mut self) -> usize {
        let n = self.tabs.len() as u8;
        let c = Customer::new(self.site(), "/rings/emerald");
        let i = self.add(Engine::C(c), SHOP, ip(100 + n));
        self.connect(i);
        i
    }

    /// A phone that opened an inbox link, connected.
    pub fn phone(&mut self, link: &InboxLink) -> usize {
        let link = InboxLink::parse(&link.fragment()).unwrap();
        let d = Device::from_link(link, self.now).unwrap();
        let i = self.add(Engine::D(d), "", ip(50 + self.tabs.len() as u8));
        self.connect(i);
        i
    }

    /// Links a second device and lets it in.
    pub fn second(&mut self) -> usize {
        let now = self.now;
        let link = self.d(0).make_link(now).unwrap();
        self.run();
        let p = self.phone(&link);
        let k = self.device(p).key();
        self.d(0).answer_request(&k, true, now);
        self.run();
        p
    }

    pub fn device(&self, i: usize) -> &Device {
        match &self.tabs[i].engine {
            Engine::D(d) => d,
            _ => panic!("browser {i} is a customer"),
        }
    }
    pub fn d(&mut self, i: usize) -> &mut Device {
        match &mut self.tabs[i].engine {
            Engine::D(d) => d,
            _ => panic!("browser {i} is a customer"),
        }
    }
    pub fn cust(&self, i: usize) -> &Customer {
        match &self.tabs[i].engine {
            Engine::C(c) => c,
            _ => panic!("browser {i} is a device"),
        }
    }
    pub fn c(&mut self, i: usize) -> &mut Customer {
        match &mut self.tabs[i].engine {
            Engine::C(c) => c,
            _ => panic!("browser {i} is a device"),
        }
    }

    pub fn try_connect(&mut self, i: usize) -> Result<(), socketchat_web::wire::Refusal> {
        assert!(self.tabs[i].sid.is_none(), "already connected");
        let t = &self.tabs[i];
        let e = match &t.engine {
            Engine::C(_) => Entrance::Shop(t.host.clone()),
            Engine::D(_) => Entrance::Inbox,
        };
        let site = match &t.engine {
            Engine::C(c) => c.site(),
            Engine::D(d) => *d.site(),
        };
        let (r, more) = self.hub.connect(site, e, t.ip, self.now);
        self.deliver(more);
        let (sid, hello) = r?;
        self.tabs[i].sid = Some(sid);
        self.deliver(vec![Deliver::Frame(sid, hello)]);
        Ok(())
    }

    pub fn connect(&mut self, i: usize) {
        if let Err(r) = self.try_connect(i) {
            self.hand(i, ToBrowser::No(r));
        }
        self.run();
    }

    pub fn cut(&mut self, i: usize) {
        if let Some(sid) = self.tabs[i].sid.take() {
            self.hub.disconnect(sid);
        }
        match &mut self.tabs[i].engine {
            Engine::C(c) => c.disconnected(),
            Engine::D(d) => d.disconnected(),
        }
    }

    /// Closes the browser and opens it again with only what is on disk.
    pub fn reload(&mut self, i: usize) {
        self.cut(i);
        let disk: Vec<_> = self.tabs[i]
            .disk
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let e = match &self.tabs[i].engine {
            Engine::C(c) => {
                let site = c.site();
                let saved = disk.iter().find(|(k, _)| k == "customer");
                Engine::C(match saved {
                    Some((_, b)) => Customer::restore(site, "/again", b).unwrap(),
                    None => Customer::new(site, "/again"),
                })
            }
            Engine::D(_) => Engine::D(Device::restore(&disk).unwrap()),
        };
        self.tabs[i].engine = e;
    }

    pub fn take(&mut self, i: usize) -> Out {
        match &mut self.tabs[i].engine {
            Engine::C(c) => c.take(),
            Engine::D(d) => d.take(),
        }
    }

    pub fn save(&mut self, i: usize, out: &Out) {
        for (k, v) in &out.writes {
            match v {
                Some(b) => self.tabs[i].disk.insert(k.clone(), b.clone()),
                None => self.tabs[i].disk.remove(k),
            };
        }
    }

    pub fn hand(&mut self, i: usize, m: ToBrowser) {
        let now = self.now;
        let b = encode(&m);
        assert!(match &mut self.tabs[i].engine {
            Engine::C(c) => c.receive(&b, now),
            Engine::D(d) => d.receive(&b, now),
        });
    }

    pub fn deliver(&mut self, q: Vec<Deliver>) {
        for d in q {
            match d {
                Deliver::Alert(a) => self.alerts.push(a),
                Deliver::Close(sid) => {
                    self.hub.disconnect(sid);
                    if let Some(i) = self.tabs.iter().position(|t| t.sid == Some(sid)) {
                        self.cut(i);
                    }
                }
                Deliver::Frame(sid, b) => {
                    let Some(i) = self.tabs.iter().position(|t| t.sid == Some(sid)) else {
                        continue;
                    };
                    if self.deaf == Some(i) {
                        continue;
                    }
                    let m: ToBrowser = decode(&b).unwrap();
                    let all = match &mut self.tamper {
                        Some(f) => f(i, m),
                        None => vec![m],
                    };
                    for m in all {
                        self.hand(i, m);
                    }
                }
            }
        }
    }

    /// Lets every browser and the server talk until all are quiet.
    pub fn run(&mut self) {
        for round in 0.. {
            assert!(round < 500, "the browsers and the server never settle");
            let mut quiet = true;
            for i in 0..self.tabs.len() {
                let out = self.take(i);
                self.save(i, &out);
                for f in out.frames {
                    quiet = false;
                    self.tabs[i].sent.push(f.clone());
                    let Some(sid) = self.tabs[i].sid else {
                        continue;
                    };
                    let q = self.hub.receive(sid, &f, self.now);
                    self.deliver(q);
                }
            }
            if quiet {
                return;
            }
        }
    }

    /// Lets browser `i` send what it has, once.
    pub fn step(&mut self, i: usize) {
        let out = self.take(i);
        self.save(i, &out);
        for f in out.frames {
            let q = self.hub.receive(self.tabs[i].sid.unwrap(), &f, self.now);
            self.deliver(q);
        }
    }

    pub fn pass(&mut self, secs: u64) {
        self.now += secs;
        self.hub.sweep(self.now).unwrap();
        let now = self.now;
        for t in &mut self.tabs {
            match &mut t.engine {
                Engine::C(c) => c.tick(now),
                Engine::D(d) => d.tick(now),
            }
        }
        self.run();
    }

    pub fn say(&mut self, i: usize, s: &str) {
        let now = self.now;
        assert!(self.c(i).say(s, now));
        self.run();
    }

    pub fn reply(&mut self, i: usize, room: &RoomId, s: &str) {
        let now = self.now;
        assert!(self.d(i).say(room, s, now));
        self.run();
    }

    /// The only room browser `i` holds.
    pub fn room(&self, i: usize) -> RoomId {
        let v = self.device(i).chats();
        assert_eq!(v.len(), 1);
        v[0].id()
    }

    pub fn inbox_texts(&self, i: usize, room: &RoomId) -> Vec<String> {
        self.device(i)
            .chat(room)
            .map(|c| texts(c.lines()))
            .unwrap_or_default()
    }

    pub fn window_texts(&self, i: usize) -> Vec<String> {
        texts(&self.cust(i).lines())
    }
}

pub fn texts(l: &[socketchat_web::chat::Line]) -> Vec<String> {
    use socketchat_web::chat::Who;
    l.iter()
        .map(|l| match l.who {
            Who::Me => format!("me: {}", l.text),
            Who::Them => format!("them: {}", l.text),
            Who::Note(n) => format!("{n:?}"),
        })
        .collect()
}
