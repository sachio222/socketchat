//! What a browser forgets, and when: the customer's copy after a day, and
//! the owner's closed chats after a month.

mod common;

use common::World;
use socketchat_web::chat::Mark;
use socketchat_web::customer::{RECORD, UNTIL};
use socketchat_web::list::DAY;

const HOUR: u64 = 3600;

/// A customer whose question was answered, and who has read the answer.
fn answered() -> (World, usize) {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "a ring for my wife");
    let room = w.room(0);
    w.reply(0, &room, "of course");
    read(&mut w, c);
    (w, c)
}

fn read(w: &mut World, c: usize) {
    let now = w.now;
    w.c(c).read(now);
    w.run();
}

fn left(w: &World, c: usize) -> Option<u64> {
    w.cust(c).erases().map(|t| t - w.now)
}

fn empty(w: &World, c: usize) -> bool {
    w.window_texts(c).is_empty() && w.tabs[c].disk.is_empty()
}

#[test]
fn a_chat_erases_itself_a_day_after_the_answer_was_read() {
    let (mut w, c) = answered();
    assert_eq!(left(&w, c), Some(DAY));
    w.pass(DAY - 1);
    assert_eq!(w.window_texts(c).len(), 2);
    w.pass(1);
    assert!(empty(&w, c));
    assert_eq!(w.cust(c).erases(), None);
}

#[test]
fn an_answer_nobody_read_waits_a_week() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "do you resize rings?");
    assert_eq!(left(&w, c), Some(7 * DAY));
    w.pass(3 * DAY);
    let room = w.room(0);
    w.reply(0, &room, "yes");
    assert_eq!(
        left(&w, c),
        Some(7 * DAY),
        "a new message starts the wait again"
    );
    w.pass(2 * DAY);
    read(&mut w, c);
    assert_eq!(left(&w, c), Some(DAY));
    w.pass(HOUR);
    read(&mut w, c);
    assert_eq!(
        left(&w, c),
        Some(DAY - HOUR),
        "reading it twice adds no time"
    );
}

#[test]
fn the_shop_chooses_how_long_and_an_unanswered_question_still_waits_a_week() {
    let (mut w, c) = answered();
    w.c(c).keep(HOUR);
    assert_eq!(left(&w, c), Some(HOUR));
    w.say(c, "thanks, and in gold?");
    assert_eq!(left(&w, c), Some(7 * DAY));
    let room = w.room(0);
    w.reply(0, &room, "also in gold");
    read(&mut w, c);
    w.pass(HOUR);
    assert!(empty(&w, c));
}

#[test]
fn a_chat_the_shop_closed_needs_no_week() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "hello?");
    let room = w.room(0);
    w.d(0).close_room(room);
    w.run();
    assert_eq!(left(&w, c), Some(DAY));
}

#[test]
fn the_clock_goes_on_over_a_reload_and_the_page_can_read_the_date() {
    let (mut w, c) = answered();
    let due = w.cust(c).erases().unwrap();
    assert_eq!(w.tabs[c].disk[UNTIL], due.to_string().into_bytes());
    w.pass(HOUR);
    w.reload(c);
    assert_eq!(w.cust(c).erases(), Some(due));
    // Opened after the date: nothing may appear, not even for a moment.
    w.now += DAY;
    let now = w.now;
    w.c(c).expire(now);
    assert!(w.window_texts(c).is_empty());
    w.run();
    assert!(w.tabs[c].disk.is_empty());
}

#[test]
fn a_record_from_before_chats_erased_themselves_still_opens() {
    let (mut w, c) = answered();
    w.reload(c);
    // The older record is the same, without the part at the end.
    let old = w.cust(c).record_without_clock();
    assert!(w.tabs[c].disk[RECORD].len() > old.len());
    w.tabs[c].disk.insert(RECORD.into(), old);
    w.reload(c);
    assert_eq!(w.window_texts(c).len(), 2);
    let now = w.now;
    w.c(c).expire(now);
    assert_eq!(left(&w, c), Some(7 * DAY));
    w.connect(c);
    w.say(c, "still here");
    assert_eq!(w.window_texts(c).len(), 3);
}

#[test]
fn erasing_empties_the_browser_and_the_shop_learns_that_the_chat_ended() {
    let (mut w, c) = answered();
    let room = w.room(0);
    let key = w.cust(c).key().public();
    w.c(c).erase();
    assert!(w.window_texts(c).is_empty());
    w.run();
    assert!(empty(&w, c));
    assert_ne!(w.cust(c).key().public(), key);
    assert!(w.device(0).chat(&room).unwrap().stop().is_some());
    assert_eq!(w.inbox_texts(0, &room).len(), 3, "the shop keeps its copy");
    // The same window can go straight on as somebody new.
    w.say(c, "another question");
    assert_eq!(w.window_texts(c), ["me: another question"]);
    assert_eq!(w.device(0).chats().len(), 2);
}

#[test]
fn the_shop_still_gets_what_was_written_before_it_was_erased() {
    let mut w = World::shop();
    // One chat the shop knew, and one that began while it was away.
    let c = w.customer();
    w.say(c, "one");
    let known = w.room(0);
    w.cut(0);
    w.say(c, "two");
    w.c(c).erase();
    w.run();
    w.say(c, "call me on 555 0100");
    w.c(c).erase();
    w.run();
    w.connect(0);
    assert_eq!(
        w.inbox_texts(0, &known),
        ["them: one", "them: two", "Closed"]
    );
    let other = w.device(0).chats().into_iter().find(|x| x.id() != known);
    let other = other.expect("the second chat is there").id();
    assert_eq!(
        w.inbox_texts(0, &other),
        ["them: call me on 555 0100", "Closed"]
    );
    // And it stays that way, once.
    w.reload(0);
    w.connect(0);
    assert_eq!(w.inbox_texts(0, &known).len(), 3);
    assert_eq!(w.device(0).chats().len(), 2);
    // A deleted one does not come back from the server.
    w.d(0).forget(&other);
    w.run();
    w.reload(0);
    w.connect(0);
    assert_eq!(w.device(0).chats().len(), 1);
}

#[test]
fn an_open_inbox_gets_every_message_that_was_sent_before_the_erasing() {
    let mut sent = 0;
    // The inbox reads along, and the chat ends at any point of that.
    for customer in 0..7 {
        for inbox in 0..7 {
            let mut w = World::shop();
            let c = w.customer();
            let now = w.now;
            assert!(w.c(c).say("call me on 555 0100", now));
            for i in 0..customer.max(inbox) {
                if i < customer {
                    w.step(c);
                }
                if i < inbox {
                    w.step(0);
                }
            }
            let was_sent = w.cust(c).lines().iter().any(|l| l.mark == Mark::Sent);
            w.c(c).erase();
            // The end reaches the inbox before it asks for anything more.
            w.step(c);
            w.run();
            if was_sent {
                sent += 1;
                let room = w.room(0);
                assert_eq!(
                    w.inbox_texts(0, &room),
                    ["them: call me on 555 0100", "Closed"],
                    "after {customer} steps here and {inbox} in the inbox"
                );
            }
        }
    }
    assert!(sent > 10, "only {sent} orders got as far as sending");
}

#[test]
fn erasing_without_a_connection_leaves_nothing_behind() {
    let (mut w, c) = answered();
    w.cut(c);
    w.c(c).erase();
    w.run();
    assert!(empty(&w, c));
    w.connect(c);
    assert!(empty(&w, c));
}

#[test]
fn erasing_while_the_first_message_is_on_its_way_brings_nothing_back() {
    let mut w = World::shop();
    // Asking for packages, then opening the room: erased at either point.
    for steps in 0..4 {
        let c = w.customer();
        let now = w.now;
        assert!(w.c(c).say("wait, no", now));
        for _ in 0..steps {
            w.step(c);
        }
        w.c(c).erase();
        w.run();
        assert!(empty(&w, c), "after {steps} steps");
        w.say(c, "hello");
        assert_eq!(w.window_texts(c), ["me: hello"]);
    }
}

#[test]
fn a_closed_chat_leaves_the_inbox_after_the_days_the_owner_chose() {
    let mut w = World::shop();
    let c = w.customer();
    w.say(c, "one");
    let first = w.room(0);
    let d = w.customer();
    w.say(d, "two");
    w.d(0).close_room(first);
    w.run();
    w.pass(29 * DAY);
    let now = w.now;
    w.d(0).tidy(30, now);
    assert_eq!(w.device(0).chats().len(), 2);
    w.pass(DAY);
    let now = w.now;
    w.d(0).tidy(30, now);
    w.run();
    assert_eq!(
        w.device(0).chats().len(),
        1,
        "an open chat stays, however old"
    );
    w.reload(0);
    assert_eq!(w.device(0).chats().len(), 1);
}
