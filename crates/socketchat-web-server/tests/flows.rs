//! A customer, the owner's devices and the server, on an ordinary day and
//! on a bad one.

mod common;

use common::{ip, texts, World, SHOP};
use socketchat_web::chat::{Mark, Stop};
use socketchat_web::customer::Phase as Window;
use socketchat_web::device::{Notice, Phase};
use socketchat_web::list::DAY;
use socketchat_web::wire::Refusal;

fn marks(w: &World, i: usize) -> Vec<Mark> {
    w.cust(i).lines().iter().map(|l| l.mark).collect()
}

#[test]
fn a_question_reaches_the_inbox_and_the_answer_comes_back() {
    let mut w = World::shop();
    assert_eq!(*w.device(0).phase(), Phase::Ready);
    let c = w.customer();
    assert_eq!(*w.cust(c).phase(), Window::Ready);
    w.say(c, "Does the emerald come in size 6?");
    assert_eq!(marks(&w, c), [Mark::Sent]);
    let room = w.room(0);
    assert_eq!(
        w.inbox_texts(0, &room),
        ["them: Does the emerald come in size 6?"]
    );
    assert_eq!(
        w.device(0).chat(&room).unwrap().page(),
        Some("/rings/emerald")
    );
    assert!(w.device(0).chat(&room).unwrap().post_quantum());
    w.reply(0, &room, "Yes, in two weeks.");
    assert_eq!(
        w.window_texts(c),
        [
            "me: Does the emerald come in size 6?",
            "them: Yes, in two weeks."
        ]
    );
}

#[test]
fn a_message_is_sent_only_once_the_server_has_it() {
    let mut w = World::shop();
    let c = w.customer();
    w.cut(c);
    let now = w.now;
    assert!(w.c(c).say("hello", now));
    w.run();
    assert_eq!(marks(&w, c), [Mark::Waiting]);
    w.connect(c);
    assert_eq!(marks(&w, c), [Mark::Sent]);
}

#[test]
fn opening_the_window_without_writing_uses_nothing_up() {
    let mut w = World::shop();
    let before = w.device(0).info().packages;
    let c = w.customer();
    w.reload(c);
    w.connect(c);
    w.reload(0);
    w.connect(0);
    assert_eq!(w.device(0).info().packages, before);
    assert!(w.device(0).chats().is_empty());
    assert!(w.tabs[c].disk.is_empty(), "nothing is kept about a visitor");
}

#[test]
fn the_longest_wait_is_on_top_and_an_answer_moves_a_chat_down() {
    let mut w = World::shop();
    let mut rooms = Vec::new();
    for _ in 0..3 {
        let c = w.customer();
        w.say(c, "hi");
        let all = w.device(0).chats();
        rooms.push(all.last().unwrap().id());
        w.now += 60;
    }
    let order =
        |w: &World| -> Vec<u32> { w.device(0).chats().iter().map(|c| c.number()).collect() };
    assert_eq!(order(&w), [1, 2, 3]);
    w.reply(0, &rooms[0], "hello");
    assert_eq!(order(&w), [2, 3, 1]);
}

#[test]
fn a_second_device_joins_by_link_and_both_can_answer() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "first");
    let room = w.room(0);
    let p = w.second();
    assert_eq!(*w.device(p).phase(), Phase::Ready);
    // It is not in the older chat until something is said there.
    w.reply(0, &room, "from the computer");
    assert_eq!(w.device(p).chats().len(), 1, "the phone joined the chat");
    w.say(c, "second");
    assert_eq!(
        w.inbox_texts(p, &room),
        ["me: from the computer", "them: second"]
    );
    w.reply(p, &room, "from the phone");
    assert_eq!(
        w.window_texts(c),
        [
            "me: first",
            "them: from the computer",
            "me: second",
            "them: from the phone"
        ]
    );
    assert_eq!(
        w.inbox_texts(0, &room).last().unwrap(),
        "me: from the phone"
    );
    // A new customer's room holds both devices from the start.
    let c2 = w.customer();
    w.say(c2, "both?");
    assert_eq!(w.device(p).chats().len(), 2);
    assert_eq!(w.device(0).chats().len(), 2);
}

#[test]
fn a_customer_who_writes_before_a_new_phone_is_ready_still_reaches_it_later() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "first");
    let room = w.room(0);
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    w.run();
    let p = w.phone(&link);
    // The phone is let in, but its packages have not reached the server.
    w.cut(p);
    let k = w.device(p).key();
    w.d(0).answer_request(&k, true, now);
    w.run();
    w.say(c, "too early");
    assert_eq!(w.inbox_texts(0, &room).last().unwrap(), "them: too early");
    w.connect(p);
    assert_eq!(*w.device(p).phase(), Phase::Ready);
    assert!(w.device(p).chats().is_empty());
    // The customer's page stays open the whole time.
    w.pass(10);
    w.say(c, "later");
    assert_eq!(w.inbox_texts(p, &room), ["them: later"]);
    assert_eq!(w.inbox_texts(0, &room).last().unwrap(), "them: later");
}

#[test]
fn a_removed_device_reads_nothing_more() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    let k = w.device(p).key();
    let now = w.now;
    w.d(0).remove(&k, now);
    w.run();
    assert!(w.tabs[p].sid.is_none(), "its connection ended");
    // The open chat changed its keys at once, with nobody writing.
    assert_eq!(w.device(0).devices().len(), 1);
    w.say(c, "two");
    // Even handed every byte the server has, it opens none of them.
    let all: Vec<Vec<u8>> = {
        let mut q = w
            .hub
            .db()
            .prepare("SELECT mls FROM entries WHERE seq > 2")
            .unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    };
    let chat = w.d(p).chat_mut(&room).unwrap();
    for m in &all {
        if let Ok(o) = chat.room_mut().open(m) {
            assert!(!format!("{o:?}").contains("Text"), "it read {o:?}");
        }
    }
    w.connect(p);
    assert_eq!(*w.device(p).phase(), Phase::Removed);
    assert_eq!(w.inbox_texts(p, &room), ["them: one"]);
    assert_eq!(w.inbox_texts(0, &room), ["them: one", "them: two"]);
}

#[test]
fn a_link_works_for_one_device_only() {
    let mut w = World::shop();
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    w.run();
    let first = w.phone(&link);
    let second = w.phone(&link);
    assert_eq!(*w.device(first).phase(), Phase::Waiting);
    assert_eq!(*w.device(second).phase(), Phase::LinkUsed);
    // The owner sees one request, with the code the first phone shows.
    let r = w.device(0).requests(now);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].1, w.device(first).code());
    w.d(0).answer_request(&r[0].0, true, now);
    w.run();
    assert_eq!(*w.device(first).phase(), Phase::Ready);
    let third = w.phone(&link);
    assert_eq!(*w.device(third).phase(), Phase::LinkUsed);
}

#[test]
fn a_link_runs_out_and_the_owner_can_say_no() {
    let mut w = World::shop();
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    let late = w.d(0).make_link(now).unwrap();
    w.run();
    let p = w.phone(&link);
    let k = w.device(p).key();
    w.d(0).answer_request(&k, false, now);
    w.run();
    assert_eq!(*w.device(p).phase(), Phase::TurnedAway);
    assert_eq!(w.device(0).devices().len(), 1);
    w.now += DAY + 1;
    let p = w.phone(&late);
    assert_eq!(*w.device(p).phase(), Phase::LinkExpired);
}

#[test]
fn a_phone_that_reloads_while_waiting_is_still_let_in() {
    let mut w = World::shop();
    let now = w.now;
    let link = w.d(0).make_link(now).unwrap();
    w.run();
    let p = w.phone(&link);
    w.reload(p);
    let k = w.device(0).requests(now)[0].0;
    w.d(0).answer_request(&k, true, now);
    w.run();
    w.connect(p);
    assert_eq!(*w.device(p).phase(), Phase::Ready);
    // The locked site key does not stay on the server once it is there.
    let left: i64 = w
        .hub
        .db()
        .query_row(
            "SELECT count(*) FROM links WHERE admission IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn a_line_works_on_its_first_website_and_waits_for_the_owner_on_others() {
    let mut w = World::shop();
    let c = w.customer();
    assert_eq!(*w.cust(c).phase(), Window::Ready);
    assert_eq!(w.device(0).info().homes, [SHOP]);
    let www = w.customer();
    w.cut(www);
    w.tabs[www].host = format!("www.{SHOP}");
    w.connect(www);
    assert_eq!(*w.cust(www).phase(), Window::Ready);
    let site = w.site();
    let other = w.add(
        common::Engine::C(socketchat_web::customer::Customer::new(site, "/")),
        "copycat.example",
        ip(9),
    );
    w.connect(other);
    assert_eq!(*w.cust(other).phase(), Window::WrongSite);
    assert!(w.tabs[other].sent.is_empty());
    assert_eq!(w.device(0).info().asking, ["copycat.example"]);
    w.d(0).answer_host("copycat.example", true);
    w.run();
    w.connect(other);
    assert_eq!(*w.cust(other).phase(), Window::Ready);
}

#[test]
fn a_shop_page_cannot_act_as_the_inbox() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "hi");
    w.cut(0);
    // An owner device's key, used from a page on the shop's website.
    let (site, ip0) = (w.site(), w.tabs[0].ip);
    let e = socketchat_web_server::hub::Entrance::Shop(SHOP.into());
    let (sid, hello) = w.hub.connect(site, e, ip0, w.now).0.unwrap();
    w.tabs[0].sid = Some(sid);
    w.deliver(vec![socketchat_web_server::hub::Deliver::Frame(sid, hello)]);
    w.run();
    assert_ne!(*w.device(0).phase(), Phase::Ready);
}

#[test]
fn a_list_that_ran_out_stops_customers_until_the_owner_is_back() {
    let mut w = World::shop();
    let c = w.customer();
    w.cut(0);
    w.cut(c);
    w.now += 31 * DAY;
    w.connect(c);
    assert_eq!(*w.cust(c).phase(), Window::Away);
    w.connect(0);
    assert_eq!(*w.device(0).phase(), Phase::Ready);
    w.connect(c);
    assert_eq!(*w.cust(c).phase(), Window::Ready);
}

#[test]
fn a_lost_answer_never_loses_or_repeats_a_message() {
    let mut w = World::shop();
    let c = w.customer();
    // The room is stored and the customer never hears.
    w.deaf = Some(c);
    let now = w.now;
    w.c(c).say("one", now);
    w.run();
    w.deaf = None;
    w.cut(c);
    w.connect(c);
    // The first ask was for packages, so this opened the room.
    w.deaf = Some(c);
    w.c(c).say("two", now);
    w.run();
    w.deaf = None;
    w.reload(c);
    w.c(c).say("three", now);
    w.connect(c);
    let room = w.room(0);
    let want = ["one", "two", "three"];
    assert_eq!(w.inbox_texts(0, &room), want.map(|t| format!("them: {t}")));
    assert_eq!(w.window_texts(c), want.map(|t| format!("me: {t}")));
    assert!(marks(&w, c).iter().all(|m| *m == Mark::Sent));
}

#[test]
fn a_room_stored_without_its_answer_is_not_made_twice() {
    let mut w = World::shop();
    let c = w.customer();
    let now = w.now;
    w.c(c).say("one", now);
    // Packages asked for and answered, then the room goes out and the
    // answer is lost, at every step in turn.
    for _ in 0..2 {
        let out = w.take(c);
        w.save(c, &out);
        for f in out.frames {
            let sid = w.tabs[c].sid.unwrap();
            let q = w.hub.receive(sid, &f, now);
            if w.device(0).chats().is_empty() && w.hub.counts.rooms == 0 {
                w.deliver(q);
            }
        }
    }
    assert_eq!(w.hub.counts.rooms, 1);
    w.reload(c);
    w.connect(c);
    w.reload(0);
    w.connect(0);
    assert_eq!(w.hub.counts.rooms, 1);
    assert_eq!(texts(&w.cust(c).lines()), ["me: one"]);
    assert_eq!(marks(&w, c), [Mark::Sent]);
    let room = w.room(0);
    assert_eq!(w.inbox_texts(0, &room), ["them: one"]);
    w.reply(0, &room, "yes");
    assert_eq!(w.window_texts(c), ["me: one", "them: yes"]);
}

#[test]
fn a_crash_after_saving_and_before_sending_loses_nothing() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    for i in 0..4 {
        let now = w.now;
        w.c(c).say(&format!("c{i}"), now);
        let out = w.take(c);
        w.save(c, &out);
        w.reload(c);
        w.connect(c);
        w.d(0).say(&room, &format!("d{i}"), now);
        let out = w.take(0);
        w.save(0, &out);
        w.reload(0);
        w.connect(0);
    }
    let want: Vec<_> = (0..4)
        .flat_map(|i| [format!("me: c{i}"), format!("them: d{i}")])
        .collect();
    assert_eq!(w.window_texts(c)[1..], want);
    assert_eq!(w.inbox_texts(0, &room).len(), 9);
}

#[test]
fn two_devices_changing_the_list_at_once_settle_on_one() {
    let mut w = World::shop();
    let p = w.second();
    let c = w.customer();
    w.say(c, "hi");
    let now = w.now;
    let a = w.d(0).make_link(now).unwrap();
    let b = w.d(p).make_link(now).unwrap();
    w.run();
    let (x, y) = (w.phone(&a), w.phone(&b));
    let (kx, ky) = (w.device(x).key(), w.device(y).key());
    w.d(0).answer_request(&kx, true, now);
    w.d(p).answer_request(&ky, true, now);
    w.run();
    assert_eq!(w.device(0).devices(), w.device(p).devices());
    assert_eq!(w.d(p).notice(), Some(Notice::TryAgain));
    // The one that lost the race asks again.
    w.reload(p);
    w.connect(p);
    w.d(p).answer_request(&ky, true, now);
    w.run();
    assert_eq!(w.device(0).devices().len(), 4);
    let room = w.room(0);
    // Both sides bring the new devices in at the same moment.
    w.c(c).say("from the customer", now);
    w.d(0).say(&room, "from the owner", now);
    w.run();
    for i in [0, p, x, y] {
        let t = w.inbox_texts(i, &room);
        assert!(
            t.contains(&"them: from the customer".to_string()),
            "{i}: {t:?}"
        );
        assert!(t.contains(&"me: from the owner".to_string()), "{i}: {t:?}");
    }
    assert_eq!(w.window_texts(c).len(), 3);
}

#[test]
fn messages_leave_the_server_once_everyone_has_them() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    w.reply(0, &room, "two");
    w.run();
    let held: i64 = w
        .hub
        .db()
        .query_row(
            "SELECT count(*) FROM entries WHERE length(mls) > 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 0);
}

#[test]
fn a_message_nobody_fetched_runs_out_after_seven_days_and_says_so() {
    let mut w = World::shop();
    let c = w.customer();
    // Or the customer's copy would be gone first.
    w.c(c).keep(30 * DAY);
    w.say(c, "one");
    let room = w.room(0);
    w.cut(0);
    w.say(c, "two");
    w.pass(8 * DAY);
    w.connect(0);
    w.say(c, "three");
    assert_eq!(
        w.inbox_texts(0, &room),
        ["them: one", "Expired", "them: three"]
    );
}

#[test]
fn a_chat_the_server_let_go_of_starts_again_with_the_text_kept() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    w.cut(c);
    w.now += 25 * DAY;
    w.reload(0);
    w.connect(0); // The owner's list is signed again.
    w.hub.db().execute("DELETE FROM rooms", []).unwrap();
    w.connect(c);
    w.say(c, "two");
    assert_eq!(w.window_texts(c), ["me: one", "NewChat", "me: two"]);
    assert_eq!(marks(&w, c).last(), Some(&Mark::Sent));
    let newest = w.device(0).chats();
    assert!(newest.iter().any(|x| texts(x.lines()) == ["them: two"]));
}

#[test]
fn a_closed_chat_ends_for_both_and_the_next_message_starts_a_new_one() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    w.d(0).close_room(room);
    w.run();
    assert_eq!(w.device(0).chat(&room).unwrap().stop(), Some(&Stop::Closed));
    assert_eq!(w.window_texts(c), ["me: one", "Closed"]);
    let now = w.now;
    assert!(!w.d(0).say(&room, "late", now));
    w.say(c, "two");
    assert_eq!(w.device(0).chats().len(), 2);
    assert_eq!(w.window_texts(c), ["me: one", "Closed", "me: two"]);
    w.d(0).forget(&room);
    w.run();
    w.reload(0);
    w.connect(0);
    assert_eq!(w.device(0).chats().len(), 1);
}

#[test]
fn an_answer_sent_just_before_the_shop_closed_the_chat_still_arrives() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    w.cut(c);
    w.reply(0, &room, "two");
    w.d(0).close_room(room);
    w.run();
    w.reload(c);
    w.connect(c);
    assert_eq!(w.window_texts(c), ["me: one", "them: two", "Closed"]);
}

#[test]
fn a_message_written_offline_to_a_closed_chat_starts_a_new_one() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let room = w.room(0);
    w.cut(c);
    w.d(0).close_room(room);
    w.run();
    w.say(c, "two");
    w.connect(c);
    assert_eq!(w.window_texts(c), ["me: one", "Closed", "me: two"]);
    assert_eq!(marks(&w, c).last(), Some(&Mark::Sent));
    assert_eq!(w.device(0).chats().len(), 2);
}

#[test]
fn a_setup_code_makes_one_site() {
    let mut w = World::new();
    let code = w.hub.new_code().unwrap();
    let make = |c| common::Engine::D(socketchat_web::device::Device::make_site(c));
    let a = w.add(make(code), "", ip(1));
    w.connect(a);
    assert_eq!(*w.device(a).phase(), Phase::Ready);
    let b = w.add(make(code), "", ip(2));
    w.connect(b);
    assert_eq!(*w.device(b).phase(), Phase::Setup);
    assert_eq!(w.d(b).notice(), Some(Notice::WrongCode));
    let next = w.hub.new_code().unwrap();
    let now = w.now;
    w.d(b).setup_code(next, now);
    w.run();
    assert_eq!(*w.device(b).phase(), Phase::Ready);
}

#[test]
fn single_use_packages_run_out_and_chats_still_open() {
    let mut w = World::shop();
    w.cut(0);
    for _ in 0..25 {
        let c = w.customer();
        w.say(c, "hi");
        assert_eq!(marks(&w, c), [Mark::Sent]);
        w.cut(c);
    }
    w.connect(0);
    assert_eq!(w.device(0).chats().len(), 25);
    assert!(w.device(0).info().packages >= 20, "it left more packages");
}

#[test]
fn an_address_that_opens_many_chats_has_to_wait_and_the_owner_still_gets_in() {
    let mut w = World::shop();
    let site = w.site();
    let mut opened = 0;
    let mut busy = 0;
    for _ in 0..12 {
        let c = w.add(
            common::Engine::C(socketchat_web::customer::Customer::new(site, "/")),
            SHOP,
            ip(77),
        );
        w.connect(c);
        let now = w.now;
        w.c(c).say("spam", now);
        w.run();
        match w.cust(c).phase() {
            Window::Busy(_) => busy += 1,
            Window::Ready => opened += 1,
            p => panic!("{p:?}"),
        }
    }
    assert_eq!((opened, busy), (5, 7));
    let other = w.customer();
    w.say(other, "a real question");
    assert_eq!(marks(&w, other), [Mark::Sent]);
    // Connections from one address end somewhere too.
    let mut last = Ok(());
    for _ in 0..40 {
        let c = w.add(
            common::Engine::C(socketchat_web::customer::Customer::new(site, "/")),
            SHOP,
            ip(78),
        );
        last = w.try_connect(c);
    }
    assert!(matches!(last, Err(Refusal::TooMany { .. })));
    w.reload(0);
    w.connect(0);
    assert_eq!(*w.device(0).phase(), Phase::Ready);
}

#[test]
fn a_flood_of_messages_is_slowed_and_none_is_lost() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "start");
    let now = w.now;
    for i in 0..40 {
        w.c(c).say(&format!("m{i}"), now);
    }
    w.run();
    let sent = |w: &World| marks(w, c).iter().filter(|m| **m == Mark::Sent).count();
    assert!(sent(&w) < 30, "{} went at once", sent(&w));
    for _ in 0..60 {
        w.pass(5);
    }
    assert_eq!(sent(&w), 41);
    assert_eq!(w.device(0).chats()[0].lines().len(), 41);
}
