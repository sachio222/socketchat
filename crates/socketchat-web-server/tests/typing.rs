//! "Is typing", in both directions: who sees it, for how long, and what it
//! leaves behind.

mod common;

use common::World;
use socketchat_web::wire::{decode, encode, Ask, Refusal, Reply, ToBrowser, ToServer};
use socketchat_web::RoomId;
use socketchat_web_server::hub::Deliver;

/// Whether the customer's window shows the shop typing.
fn shop_types(w: &World, c: usize) -> bool {
    w.cust(c).typing(w.now)
}

/// Whether device `d` shows the customer typing.
fn customer_types(w: &World, d: usize, room: &RoomId) -> bool {
    w.device(d).chat(room).unwrap().typing(w.now)
}

fn key_press(w: &mut World, c: usize, on: bool) {
    w.c(c).tell_typing(on);
    w.run();
}

fn owner_key_press(w: &mut World, d: usize, room: &RoomId, on: bool) {
    w.d(d).tell_typing(room, on);
    w.run();
}

/// A shop, a customer with an open chat, and that chat.
fn open_chat() -> (World, usize, RoomId) {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "hi");
    let room = w.room(0);
    (w, c, room)
}

fn ask(w: &mut World, i: usize, ask: Ask) -> (Result<Reply, Refusal>, usize) {
    let sid = w.tabs[i].sid.unwrap();
    let q = w
        .hub
        .receive(sid, &encode(&ToServer { id: 999_999, ask }), w.now);
    let Deliver::Frame(_, b) = &q[0] else {
        panic!("closed")
    };
    match decode(b).unwrap() {
        ToBrowser::Answer { answer, .. } => (answer, q.len() - 1),
        m => panic!("{m:?}"),
    }
}

#[test]
fn the_owner_sees_a_customer_typing_until_the_message_arrives() {
    let (mut w, c, room) = open_chat();
    assert!(!customer_types(&w, 0, &room));
    key_press(&mut w, c, true);
    assert!(customer_types(&w, 0, &room));
    assert!(!shop_types(&w, c), "nobody sees their own typing");
    w.say(c, "Do you resize rings?");
    assert!(!customer_types(&w, 0, &room));
}

#[test]
fn the_customer_sees_the_shop_typing_until_the_answer_arrives() {
    let (mut w, c, room) = open_chat();
    owner_key_press(&mut w, 0, &room, true);
    assert!(shop_types(&w, c));
    assert!(!customer_types(&w, 0, &room));
    w.reply(0, &room, "We do.");
    assert!(!shop_types(&w, c));
}

#[test]
fn an_emptied_field_ends_it_at_once() {
    let (mut w, c, room) = open_chat();
    key_press(&mut w, c, true);
    assert!(customer_types(&w, 0, &room));
    key_press(&mut w, c, false);
    assert!(!customer_types(&w, 0, &room));
}

#[test]
fn it_ends_by_itself_when_nothing_more_is_heard() {
    let (mut w, c, room) = open_chat();
    key_press(&mut w, c, true);
    w.now += 4;
    assert!(customer_types(&w, 0, &room), "a pause to think is no end");
    key_press(&mut w, c, true);
    w.now += 4;
    assert!(customer_types(&w, 0, &room), "typing on keeps it on");
    // The customer's page is closed without a word.
    w.cut(c);
    w.now += 2;
    assert!(!customer_types(&w, 0, &room));
}

#[test]
fn a_lost_connection_ends_it() {
    let (mut w, c, room) = open_chat();
    owner_key_press(&mut w, 0, &room, true);
    assert!(shop_types(&w, c));
    w.cut(c);
    assert!(!shop_types(&w, c));
}

#[test]
fn every_owner_device_sees_the_customer_and_none_sees_another_device() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "hi");
    let room = w.room(0);
    key_press(&mut w, c, true);
    assert!(customer_types(&w, 0, &room) && customer_types(&w, p, &room));
    key_press(&mut w, c, false);
    owner_key_press(&mut w, p, &room, true);
    assert!(shop_types(&w, c));
    assert!(!customer_types(&w, 0, &room));
}

#[test]
fn an_answer_from_one_device_leaves_the_customers_typing_on_the_other() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "hi");
    let room = w.room(0);
    key_press(&mut w, c, true);
    w.reply(p, &room, "Hello");
    assert!(customer_types(&w, 0, &room));
}

#[test]
fn nothing_is_sent_before_there_is_a_chat_or_after_it_ends() {
    let mut w = World::shop();
    let c = w.customer();
    let before = w.tabs[c].sent.len();
    key_press(&mut w, c, true);
    assert_eq!(w.tabs[c].sent.len(), before, "a first draft stays private");
    w.say(c, "hi");
    let room = w.room(0);
    w.d(0).close_room(room);
    w.run();
    let before = (w.tabs[c].sent.len(), w.tabs[0].sent.len());
    assert!(w.cust(c).chat().unwrap().stop().is_some());
    key_press(&mut w, c, true);
    owner_key_press(&mut w, 0, &room, true);
    assert_eq!((w.tabs[c].sent.len(), w.tabs[0].sent.len()), before);
}

#[test]
fn it_stores_nothing_and_alerts_nobody() {
    let (mut w, c, room) = open_chat();
    w.d(0)
        .alert_at(Some("https://fcm.googleapis.com/fcm/send/one".into()));
    w.run();
    let state = |w: &World| {
        let changes: i64 = w
            .hub
            .db()
            .query_row("SELECT total_changes()", [], |r| r.get(0))
            .unwrap();
        (changes, w.tabs[0].disk.clone(), w.tabs[c].disk.clone())
    };
    let before = state(&w);
    key_press(&mut w, c, true);
    owner_key_press(&mut w, 0, &room, true);
    assert!(shop_types(&w, c) && customer_types(&w, 0, &room));
    key_press(&mut w, c, false);
    assert!(state(&w) == before);
    assert!(w.alerts.is_empty());
}

#[test]
fn a_stranger_cannot_type_into_someone_elses_chat() {
    let (mut w, _, room) = open_chat();
    let other = w.customer();
    w.say(other, "another chat");
    let (answer, told) = ask(&mut w, other, Ask::Typing { room, on: true });
    assert_eq!((answer, told), (Err(Refusal::Gone), 0));
}

#[test]
fn a_flood_reaches_nobody_after_the_first_few_and_the_chat_goes_on() {
    let (mut w, c, room) = open_chat();
    let mut passed = 0;
    for i in 0..50 {
        let (answer, told) = ask(
            &mut w,
            c,
            Ask::Typing {
                room,
                on: i % 2 == 0,
            },
        );
        passed += told;
        assert_eq!(answer.is_ok(), told == 1);
    }
    assert!((5..=12).contains(&passed), "{passed} got through");
    w.say(c, "still works");
    assert_eq!(w.inbox_texts(0, &room).last().unwrap(), "them: still works");
}
