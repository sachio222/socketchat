//! Someone who wants to read a chat, or pass for the shop: the server
//! itself, a customer, or a person who found a link.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{World, SHOP};
use socketchat_web::customer::Phase as Window;
use socketchat_web::device::Phase;
use socketchat_web::list::{Device, DeviceList, DAY};
use socketchat_web::packages::Packages;
use socketchat_web::wire::{
    decode, encode, Ask, Locked, MsgId, Pack, Push, Refusal, Reply, ToBrowser, ToServer,
};
use socketchat_web::KeyPair;
use socketchat_web_server::hub::Deliver;

fn asks(w: &World, i: usize) -> Vec<Ask> {
    w.tabs[i]
        .sent
        .iter()
        .map(|f| decode::<ToServer>(f).unwrap().ask)
        .collect()
}

/// Whether browser `i` handed out anything a customer wrote.
fn wrote(w: &World, i: usize) -> bool {
    asks(w, i)
        .iter()
        .any(|a| matches!(a, Ask::OpenRoom { .. } | Ask::Send { .. }))
}

/// Sends one request as browser `i` and gives the server's answer.
fn ask(w: &mut World, i: usize, ask: Ask) -> Result<Reply, Refusal> {
    let sid = w.tabs[i].sid.unwrap();
    let q = w
        .hub
        .receive(sid, &encode(&ToServer { id: 999_999, ask }), w.now);
    let Deliver::Frame(_, b) = &q[0] else {
        panic!("closed")
    };
    match decode(b).unwrap() {
        ToBrowser::Answer { answer, .. } => answer,
        m => panic!("{m:?}"),
    }
}

/// Puts a list in place of the one in every answer that carries one.
fn swap_list(m: ToBrowser, new: &socketchat_web::list::SignedList) -> ToBrowser {
    match m {
        ToBrowser::Answer { id, answer } => ToBrowser::Answer {
            id,
            answer: answer.map(|r| match r {
                Reply::SignedIn {
                    role, admission, ..
                } => Reply::SignedIn {
                    list: new.clone(),
                    role,
                    admission,
                },
                Reply::Packages { packs, .. } => Reply::Packages {
                    list: new.clone(),
                    packs,
                },
                r => r,
            }),
        },
        ToBrowser::Push(Push::List(_)) => ToBrowser::Push(Push::List(new.clone())),
        m => m,
    }
}

#[test]
fn a_server_that_puts_its_own_device_on_the_list_gets_nothing() {
    let mut w = World::shop();
    let spy = KeyPair::generate();
    let mut devices = w.device(0).devices();
    devices.push(Device {
        key: spy.public(),
        added_unix: w.now,
    });
    // It has no site key, so it signs with its own.
    let l = DeviceList {
        site: w.site(),
        number: 2,
        signed_unix: w.now,
        devices,
    }
    .sign(&spy);
    w.tamper = Some(Box::new(move |_, m| vec![swap_list(m, &l)]));
    let c = w.customer();
    let now = w.now;
    w.c(c).say("a surprise for Sam", now);
    w.run();
    assert!(matches!(w.cust(c).phase(), Window::Unsafe(_)));
    assert!(!wrote(&w, c));
}

#[test]
fn a_server_that_answers_with_its_own_package_gets_nothing() {
    for own_name in [true, false] {
        let mut w = World::shop();
        let spy = KeyPair::generate();
        let bytes = Packages::default().make(&spy, w.now, false).unwrap();
        w.tamper = Some(Box::new(move |_, m| {
            vec![match m {
                ToBrowser::Answer {
                    id,
                    answer: Ok(Reply::Packages { list, mut packs }),
                } => {
                    let bytes = bytes.clone();
                    if own_name {
                        packs.push(Pack {
                            device: spy.public(),
                            bytes,
                        });
                    } else {
                        packs[0].bytes = bytes;
                    }
                    ToBrowser::Answer {
                        id,
                        answer: Ok(Reply::Packages { list, packs }),
                    }
                }
                m => m,
            }]
        }));
        let c = w.customer();
        let now = w.now;
        w.c(c).say("a surprise for Sam", now);
        w.run();
        assert!(matches!(w.cust(c).phase(), Window::Unsafe(_)));
        assert!(!wrote(&w, c));
    }
}

#[test]
fn a_server_that_replays_the_old_list_cannot_keep_a_lost_phone_in() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "one");
    let old: socketchat_web::list::SignedList = {
        let (body, s): (Vec<u8>, Vec<u8>) = w
            .hub
            .db()
            .query_row("SELECT body, sig FROM sites", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        socketchat_web::list::SignedList {
            body,
            sig: socketchat_web::Sig(s.try_into().unwrap()),
        }
    };
    let (k, now) = (w.device(p).key(), w.now);
    w.d(0).remove(&k, now);
    w.run();
    w.say(c, "two");
    w.tabs[c].sent.clear();
    w.tamper = Some(Box::new(move |i, m| {
        vec![if i == c { swap_list(m, &old) } else { m }]
    }));
    w.reload(c);
    w.connect(c);
    w.c(c).say("three", now);
    w.run();
    assert!(matches!(w.cust(c).phase(), Window::Unsafe(_)));
    assert!(!wrote(&w, c));
}

#[test]
fn a_server_that_hides_a_new_list_is_caught_after_thirty_days() {
    // A customer who has never seen the new list cannot know of it. The
    // date is what ends this.
    let mut w = World::shop();
    let old = {
        let c = w.customer();
        let l = w.cust(c).newest_list().unwrap().clone();
        w.cut(c);
        l
    };
    w.cut(0);
    w.now += 31 * DAY;
    w.connect(0);
    w.tamper = Some(Box::new(move |_, m| vec![swap_list(m, &old)]));
    let c = w.customer();
    let now = w.now;
    w.c(c).say("hello", now);
    w.run();
    assert_eq!(*w.cust(c).phase(), Window::Away);
    assert!(!wrote(&w, c));
}

#[test]
fn an_altered_message_is_shown_as_unreadable_and_the_rest_still_opens() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    let hit = Rc::new(RefCell::new(false));
    let h = hit.clone();
    w.tamper = Some(Box::new(move |_, m| {
        vec![match m {
            ToBrowser::Push(Push::Entry { room, mut entry }) if !*h.borrow() => {
                *h.borrow_mut() = true;
                let n = entry.mls.len();
                entry.mls[n - 9] ^= 1;
                ToBrowser::Push(Push::Entry { room, entry })
            }
            m => m,
        }]
    }));
    w.reply(0, &room, "send money to account 1");
    w.reply(0, &room, "yes, size 6");
    assert!(*hit.borrow());
    assert_eq!(
        w.window_texts(c),
        ["me: one", "Unreadable", "them: yes, size 6"]
    );
}

#[test]
fn a_repeated_message_shows_once_even_under_a_new_number() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    w.tamper = Some(Box::new(move |_, m| match m {
        ToBrowser::Push(Push::Entry { room, entry }) => {
            let mut again = entry.clone();
            again.seq += 1;
            again.id = MsgId([7; 16]);
            let p = |entry| ToBrowser::Push(Push::Entry { room, entry });
            vec![p(entry.clone()), p(entry), p(again)]
        }
        m => vec![m],
    }));
    w.reply(0, &room, "pay the deposit");
    let t = w.window_texts(c);
    assert_eq!(
        t.iter().filter(|x| *x == "them: pay the deposit").count(),
        1
    );
    assert_eq!(t.last().unwrap(), "Unreadable");
}

#[test]
fn the_server_does_not_say_who_wrote_a_message() {
    // It names another sender on the way past. The name shown comes from
    // the message itself.
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let (room, shop) = (w.room(0), w.device(0).key());
    w.tamper = Some(Box::new(move |i, m| match m {
        ToBrowser::Push(Push::Entry { room, mut entry }) if i == 0 => {
            entry.from = shop;
            vec![ToBrowser::Push(Push::Entry { room, entry })]
        }
        m => vec![m],
    }));
    w.say(c, "two");
    assert_eq!(w.inbox_texts(0, &room), ["them: one", "them: two"]);
}

#[test]
fn a_customer_cannot_bring_a_friend_past_the_server() {
    use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
    use openmls::prelude::*;
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    let friend = KeyPair::generate();
    let mut packs = Packages::default();
    let bytes = packs.make(&friend, w.now, false).unwrap();
    let kp = KeyPackageIn::tls_deserialize_exact(&bytes)
        .unwrap()
        .validate(packs.provider().crypto(), ProtocolVersion::Mls10)
        .unwrap();
    let me = w.cust(c).key().clone();
    let change = {
        let (p, g) = w.c(c).chat_mut().unwrap().room_mut().raw();
        let (commit, welcome, _) = g.add_members(p, &me, &[kp]).unwrap();
        socketchat_web::room::Change {
            commit: commit.tls_serialize_detached().unwrap(),
            welcome: Some(welcome.tls_serialize_detached().unwrap().into()),
        }
    };
    let id = MsgId::random();
    let r = ask(&mut w, c, Ask::Change { room, id, change });
    assert!(
        matches!(r, Err(Refusal::NotAllowed(ref s)) if s.contains("list")),
        "{r:?}"
    );
    let members: i64 = w
        .hub
        .db()
        .query_row("SELECT count(*) FROM members", [], |r| r.get(0))
        .unwrap();
    assert_eq!(members, 2);
}

#[test]
fn one_customer_cannot_reach_another_customers_room() {
    let mut w = World::shop();
    let (a, b) = (w.customer(), w.customer());
    w.say(a, "private");
    let room = w.room(0);
    w.say(b, "mine");
    let m = Locked {
        id: MsgId::random(),
        mls: vec![1; 100],
    };
    for q in [
        Ask::Fetch { room, after: 0 },
        Ask::Seen { room, seq: 9 },
        Ask::Send { room, message: m },
        Ask::CloseRoom(room),
    ] {
        assert_eq!(ask(&mut w, b, q), Err(Refusal::Gone));
    }
    assert_eq!(w.device(0).chat(&room).unwrap().stop(), None);
    for q in [
        Ask::Rooms,
        Ask::AnswerHost {
            host: "x.example".into(),
            allow: true,
        },
    ] {
        assert!(matches!(ask(&mut w, b, q), Err(Refusal::NotAllowed(_))));
    }
}

#[test]
fn a_connection_that_proved_no_key_can_do_nothing() {
    let mut w = World::shop();
    let c = w.customer();
    w.cut(c);
    let e = socketchat_web_server::hub::Entrance::Shop(SHOP.into());
    let (sid, _) = w.hub.connect(w.site(), e, common::ip(5), w.now).0.unwrap();
    w.tabs[c].sid = Some(sid);
    let r = ask(&mut w, c, Ask::TakePackages { only: vec![] });
    assert_eq!(r, Err(Refusal::SignInFirst));
    // A signature made for another connection's challenge.
    let me = w.cust(c).key().clone();
    let sig = socketchat_web::wire::sign_in(&me, &w.site(), &[9; 32]);
    let r = ask(
        &mut w,
        c,
        Ask::SignIn {
            key: me.public(),
            sig,
        },
    );
    assert_eq!(r, Err(Refusal::BadSignature));
}

#[test]
fn a_removed_phone_with_its_keys_cannot_sign_itself_back_in() {
    let mut w = World::shop();
    let p = w.second();
    let (k, now) = (w.device(p).key(), w.now);
    w.d(0).remove(&k, now);
    w.run();
    let secret = w.device(p).secret().unwrap().clone();
    let mut devices = w.device(0).devices();
    devices.push(Device {
        key: k,
        added_unix: now,
    });
    let l = DeviceList {
        site: w.site(),
        number: 4,
        signed_unix: now,
        devices,
    }
    .sign(&secret);
    w.connect(p);
    assert_eq!(ask(&mut w, p, Ask::PutList(l)), Err(Refusal::NotListed));
}

#[test]
fn a_server_that_forges_a_link_request_shows_the_owner_nothing() {
    let mut w = World::shop();
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    w.run();
    let _ = link;
    let spy = KeyPair::generate();
    let (fake, _) = socketchat_web::link::InboxLink::new(&w.site(), now);
    let mut u = fake.ask(&mut Packages::default(), &spy, now).unwrap();
    // It knows the real link's number, and not its secret.
    let id: Vec<u8> = w
        .hub
        .db()
        .query_row("SELECT id FROM links", [], |r| r.get(0))
        .unwrap();
    u.link = id.try_into().unwrap();
    let mut info = w.device(0).info().clone();
    info.waiting = vec![u];
    w.hand(0, ToBrowser::Push(Push::Site(Box::new(info))));
    assert!(w.device(0).requests(now).is_empty());
    w.d(0).answer_request(&spy.public(), true, now);
    w.run();
    assert_eq!(w.device(0).devices().len(), 1);
}

#[test]
fn a_server_that_swaps_the_site_key_stops_the_new_phone() {
    let mut w = World::shop();
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    w.run();
    let p = w.phone(&link);
    let k = w.device(p).key();
    // The server plays a whole shop of its own to the phone.
    let (fake, sk) = (KeyPair::generate(), KeyPair::generate());
    let u = w.device(0).info().waiting[0].clone();
    let l = DeviceList {
        site: fake.public(),
        number: 2,
        signed_unix: now,
        devices: [sk.public(), k]
            .map(|key| Device {
                key,
                added_unix: now,
            })
            .to_vec(),
    }
    .sign(&fake);
    let a = socketchat_web::link::admit(&fake, &sk, l, &u).unwrap();
    w.hand(p, ToBrowser::Push(Push::Admitted(Box::new(a))));
    assert!(matches!(w.device(p).phase(), Phase::Unsafe(_)));
    assert!(w.device(p).secret().is_none());
}

#[test]
fn a_room_with_a_stranger_in_it_never_appears_in_the_inbox() {
    use openmls::prelude::tls_codec::Serialize as _;
    use openmls::prelude::*;
    let mut w = World::shop();
    let c = w.customer();
    let Ok(Reply::Packages { list, packs }) = ask(&mut w, c, Ask::TakePackages { only: vec![] })
    else {
        panic!()
    };
    let me = w.cust(c).key().clone();
    let spy = KeyPair::generate();
    let mut sp = Packages::default();
    let extra = sp.make(&spy, w.now, false).unwrap();
    let p = openmls_rust_crypto::OpenMlsRustCrypto::default();
    let kp = |k, b: &[u8]| socketchat_web::packages::check_package(p.crypto(), &k, b).unwrap();
    let both = [
        kp(packs[0].device, &packs[0].bytes),
        kp(spy.public(), &extra),
    ];
    let cfg = socketchat_web::room::create_config(&me.public(), &list);
    let mut g = MlsGroup::new_with_group_id(
        &p,
        &me,
        &cfg,
        GroupId::from_slice(&[3; 16]),
        me.credential(),
    )
    .unwrap();
    let (_, welcome, _) = g.add_members(&p, &me, &both).unwrap();
    g.merge_pending_commit(&p).unwrap();
    let opening = socketchat_web::room::Opening {
        group_info: g
            .export_group_info(p.crypto(), &me, false)
            .unwrap()
            .tls_serialize_detached()
            .unwrap(),
        tree: g.export_ratchet_tree().tls_serialize_detached().unwrap(),
        welcome: welcome.tls_serialize_detached().unwrap(),
    };
    let info = socketchat_web::wire::RoomInfo {
        id: socketchat_web::RoomId([3; 16]),
        number: 1,
        opened_unix: w.now,
        closed: false,
        from_seq: 0,
        welcome: Some(opening.welcome.clone().into()),
    };
    let r = ask(
        &mut w,
        c,
        Ask::OpenRoom {
            opening,
            first: vec![],
        },
    );
    assert!(matches!(r, Err(Refusal::NotAllowed(_))), "{r:?}");
    // A server in on it hands the owner the welcome anyway.
    w.hand(0, ToBrowser::Push(Push::Room(info)));
    assert!(w.device(0).chats().is_empty());
}

#[test]
fn nothing_readable_is_on_the_servers_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("web.db");
    let mut w = World::new();
    w.hub = socketchat_web_server::hub::Hub::open(Some(&path), Default::default()).unwrap();
    w.owner();
    let c = w.customer();
    w.cut(0);
    w.say(c, "SURPRISE-RING-FOR-SAM");
    w.connect(0);
    let room = w.room(0);
    w.reply(0, &room, "SIZE-SIX-IT-IS");
    let p = w.second();
    assert_eq!(*w.device(p).phase(), Phase::Ready);
    let seed = postcard_seed(w.device(0).secret().unwrap());
    for f in std::fs::read_dir(dir.path()).unwrap() {
        let b = std::fs::read(f.unwrap().path()).unwrap();
        for s in [&b"SURPRISE-RING"[..], b"SIZE-SIX", b"/rings/emerald", &seed] {
            assert!(!b.windows(s.len()).any(|x| x == s));
        }
    }
    // Nor in anything a browser sent.
    for t in &w.tabs {
        for f in &t.sent {
            assert!(!f.windows(8).any(|x| x == b"SURPRISE" || x == b"SIZE-SIX"));
            assert!(!f.windows(32).any(|x| x == &seed[seed.len() - 32..]));
        }
    }
}

fn postcard_seed(k: &KeyPair) -> Vec<u8> {
    let b = encode(k);
    b[b.len() - 32..].to_vec()
}

#[test]
fn large_and_broken_messages_end_the_connection_or_are_refused() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    let message = Locked {
        id: MsgId::random(),
        mls: vec![0; 25 * 1024],
    };
    assert_eq!(
        ask(&mut w, c, Ask::Send { room, message }),
        Err(Refusal::TooLarge)
    );
    let message = Locked {
        id: MsgId::random(),
        mls: b"plain words".to_vec(),
    };
    assert!(matches!(
        ask(&mut w, c, Ask::Send { room, message }),
        Err(Refusal::NotAllowed(_))
    ));
    let sid = w.tabs[c].sid.unwrap();
    for junk in [vec![0xff; 40], vec![0; 200 * 1024]] {
        let q = w.hub.receive(sid, &junk, w.now);
        assert!(q == vec![Deliver::Close(sid)] || q.is_empty());
    }
    w.cut(c);
    w.connect(c);
    w.say(c, "still fine");
    assert_eq!(w.inbox_texts(0, &room).len(), 2);
}

/// Every frame browser `i` has ready, held back from the server.
fn held(w: &mut World, i: usize) -> Vec<Vec<u8>> {
    let out = w.take(i);
    w.save(i, &out);
    out.frames
}

fn answer(q: &[Deliver]) -> Result<Reply, Refusal> {
    let Some(Deliver::Frame(_, b)) = q.first() else {
        panic!("no answer")
    };
    match decode(b).unwrap() {
        ToBrowser::Answer { answer, .. } => answer,
        m => panic!("{m:?}"),
    }
}

/// Takes browser `p` off the list and stops before anyone changes a room's
/// keys.
fn list_only(w: &mut World, p: usize) {
    let (k, now) = (w.device(p).key(), w.now);
    w.d(0).remove(&k, now);
    let first = held(w, 0).remove(0);
    let sid = w.tabs[0].sid.unwrap();
    let q = w.hub.receive(sid, &first, now);
    assert_eq!(answer(&q), Ok(Reply::Done));
}

#[test]
fn nothing_is_said_in_a_room_until_a_removed_device_is_out_of_it() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "one");
    let now = w.now;
    assert!(w.c(c).say("after the phone was stolen", now));
    let late = held(&mut w, c);
    assert_eq!(late.len(), 1);
    list_only(&mut w, p);
    let sid = w.tabs[c].sid.unwrap();
    let q = w.hub.receive(sid, &late[0], now);
    assert_eq!(answer(&q), Err(Refusal::Behind));
}

#[test]
fn a_removed_device_cannot_fetch_from_a_room_it_was_in() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    list_only(&mut w, p);
    // The room still counts it as a member, so only the list keeps it out.
    w.cut(p);
    w.connect(p);
    if w.tabs[p].sid.is_none() {
        w.try_connect(p).unwrap();
    }
    let r = ask(&mut w, p, Ask::Fetch { room, after: 0 });
    assert_eq!(r, Err(Refusal::Gone));
}

#[test]
fn a_message_the_server_holds_back_is_fetched_and_shown_in_its_place() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    let mut dropped = false;
    w.tamper = Some(Box::new(move |_, m| match m {
        ToBrowser::Push(Push::Entry { .. }) if !dropped => {
            dropped = true;
            vec![]
        }
        m => vec![m],
    }));
    w.reply(0, &room, "the first answer");
    assert_eq!(w.window_texts(c).len(), 1);
    w.reply(0, &room, "the second answer");
    assert_eq!(
        w.window_texts(c),
        [
            "me: one",
            "them: the first answer",
            "them: the second answer"
        ]
    );
}

#[test]
fn the_same_message_sent_twice_is_stored_once_with_the_same_answer() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let now = w.now;
    assert!(w.c(c).say("two", now));
    let f = held(&mut w, c).remove(0);
    let sid = w.tabs[c].sid.unwrap();
    let rows = |w: &World| -> i64 {
        let db = w.hub.db();
        db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))
            .unwrap()
    };
    let before = rows(&w);
    let first = answer(&w.hub.receive(sid, &f, now));
    assert!(matches!(first, Ok(Reply::Stored { .. })));
    let again = answer(&w.hub.receive(sid, &f, now + 60));
    assert_eq!(first, again);
    assert_eq!(rows(&w), before + 1);
}

#[test]
fn a_change_to_a_room_cannot_be_passed_off_as_a_message() {
    use openmls::prelude::tls_codec::Serialize as _;
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    let me = w.cust(c).key().clone();
    let mls = {
        let (p, g) = w.c(c).chat_mut().unwrap().room_mut().raw();
        let b = g
            .self_update(p, &me, openmls::prelude::LeafNodeParameters::default())
            .unwrap();
        b.into_commit().tls_serialize_detached().unwrap()
    };
    let message = Locked {
        id: MsgId::random(),
        mls,
    };
    let r = ask(&mut w, c, Ask::Send { room, message });
    assert!(matches!(r, Err(Refusal::NotAllowed(_))), "{r:?}");
}

#[test]
fn the_server_refuses_a_list_the_site_key_did_not_sign() {
    let mut w = World::shop();
    let l = DeviceList {
        site: w.site(),
        number: 2,
        signed_unix: w.now,
        devices: w.device(0).devices(),
    }
    .sign(&KeyPair::generate());
    assert_eq!(ask(&mut w, 0, Ask::PutList(l)), Err(Refusal::BadSignature));
}

#[test]
fn knowing_a_links_number_does_not_use_it_up() {
    let mut w = World::shop();
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    w.run();
    // Someone who saw the server's records, on a connection of their own.
    let (other, _) = socketchat_web::link::InboxLink::new(&w.site(), now);
    let spy = w.add(
        common::Engine::D(socketchat_web::device::Device::from_link(other, now).unwrap()),
        "",
        common::ip(66),
    );
    w.connect(spy);
    let key = w.device(spy).key();
    let me = w.device(spy).key_pair().clone();
    let (fake, _) = socketchat_web::link::InboxLink::new(&w.site(), now);
    let mut u = fake.ask(&mut Packages::default(), &me, now).unwrap();
    assert_eq!(u.device, key);
    let id: Vec<u8> = w
        .hub
        .db()
        .query_row("SELECT id FROM links", [], |r| r.get(0))
        .unwrap();
    u.link = id.try_into().unwrap();
    assert_eq!(
        ask(&mut w, spy, Ask::UseLink(u)),
        Err(Refusal::BadSignature)
    );
    // The owner's phone can still use it.
    let p = w.phone(&link);
    assert_eq!(*w.device(p).phase(), Phase::Waiting);
}
