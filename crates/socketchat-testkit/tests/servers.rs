//! A profile on more than one server: which server new rooms go on, what
//! each server's state is, errors that name the server, and forgetting a
//! server this computer can no longer use.

use socketchat_core::client::{server_text, Event, ServerState};
use socketchat_testkit::{settle, TestClient, TestServer};

/// The server ID behind the `n`th row (from 1) of `servers()`.
fn nth(c: &TestClient, n: usize) -> i64 {
    c.servers(None)[n - 1].id
}

/// Stops a server and waits for its port to close.
async fn stop(s: &TestServer) {
    s.shut_down().await;
}

#[test]
fn server_text_leaves_out_the_usual_port_and_cleans_the_host() {
    assert_eq!(
        server_text("chat.socketchat.org", 7444),
        "chat.socketchat.org"
    );
    assert_eq!(
        server_text("Jacobs-MacBook-Pro-2.local", 9000),
        "Jacobs-MacBook-Pro-2.local:9000"
    );
    assert_eq!(server_text("evil\x1b[31m.host", 7444), "evil[31m.host");
}

#[tokio::test]
async fn new_rooms_go_on_the_server_joined_last() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let second = nth(&a, 2);
    assert_eq!(a.new_room_server(None), Some(second));
    let g = a.create_group("Book club").await.unwrap();
    assert_eq!(a.test_server_of(g), second, "the newest server");
    let rows = a.servers(None);
    assert!(!rows[0].new_rooms && rows[1].new_rooms, "{rows:?}");
}

#[tokio::test]
async fn new_rooms_follow_the_open_room() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let first = nth(&a, 1);
    let old = a.create_group_at(first, "Old crew").await.unwrap();
    assert_eq!(a.test_server_of(old), first);
    assert_eq!(a.new_room_server(Some(old)), Some(first));
    let rows = a.servers(Some(old));
    assert!(rows[0].new_rooms && !rows[1].new_rooms, "{rows:?}");
    assert_eq!(rows[0].rooms, 1);
    assert_eq!(rows[1].rooms, 0);
}

#[tokio::test]
async fn each_server_says_whether_it_is_connected() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let (one, two) = (nth(&a, 1), nth(&a, 2));
    a.create_group_at(one, "Old crew").await.unwrap();
    a.create_group_at(two, "New crew").await.unwrap();

    // A profile just opened has not tried yet.
    let mut a = a.reopen().await;
    let states: Vec<ServerState> = a.servers(None).into_iter().map(|s| s.state).collect();
    assert_eq!(states, [ServerState::NotYet, ServerState::NotYet]);

    a.sync().await.unwrap();
    let states: Vec<ServerState> = a.servers(None).into_iter().map(|s| s.state).collect();
    assert_eq!(states, [ServerState::Connected, ServerState::Connected]);

    stop(&s1).await;
    a.test_drop_connections();
    a.sync().await.unwrap();
    let rows = a.servers(None);
    assert_dead_state(&rows[0].state);
    assert_eq!(rows[1].state, ServerState::Connected, "{rows:?}");
}

/// On Unix a stopped loopback port refuses at once; on Windows Winsock
/// retries SYNs for ~2 s and can hit `QUICK_OPEN` first.
fn is_dead_reason(why: &str) -> bool {
    why == "connection refused" || (cfg!(windows) && why == "it took too long to answer")
}

fn assert_dead_state(state: &ServerState) {
    assert!(
        matches!(state, ServerState::Unreachable(w) if is_dead_reason(w)),
        "{state:?}"
    );
}

#[tokio::test]
async fn a_dead_server_is_named_in_the_error() {
    let s1 = TestServer::start().await;
    let mut a = TestClient::new(&s1, "Ada").await;
    let g = a.create_group("Old crew").await.unwrap();
    stop(&s1).await;
    let mut a = a.reopen().await;
    let e = a.send_text(g, "hello?").await.unwrap_err().to_string();
    let prefix = format!("Could not reach 127.0.0.1:{}: ", s1.addr().port());
    let reason = e
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix('.'))
        .unwrap_or_else(|| panic!("unexpected error: {e}"));
    assert!(is_dead_reason(reason), "unexpected error: {e}");
}

#[tokio::test]
async fn a_dead_server_does_not_stop_rooms_on_a_live_one() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.create_group("Old crew").await.unwrap();
    stop(&s1).await;
    let mut a = a.reopen().await;
    // Joining the new server works, and new rooms go there.
    a.join(&s2.server_invite()).await.unwrap();
    let g = a.create_group("Book club").await.unwrap();
    assert_eq!(a.test_server_of(g), nth(&a, 2));
    a.sync().await.unwrap();
}

#[tokio::test]
async fn forgetting_a_server_deletes_only_what_is_on_it() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let (one, two) = (nth(&a, 1), nth(&a, 2));

    // On the first server: a room with Bo in it and its history, an open
    // room link, and a join Ada asked for and that nobody let in yet.
    let mut bo = TestClient::new(&s1, "Bo").await;
    let old = a.create_group_at(one, "Old crew").await.unwrap();
    let link = a.invite(Some(old), false).await.unwrap().0;
    bo.join(&link).await.unwrap();
    settle(&mut [&mut a, &mut bo]).await;
    bo.send_text(old, "see you there").await.unwrap();
    a.sync().await.unwrap();
    a.invite(Some(old), false).await.unwrap();
    let cy_room = bo.create_group("Cy's room").await.unwrap();
    a.join(&bo.invite(Some(cy_room), false).await.unwrap().0)
        .await
        .unwrap();
    assert_eq!(a.test_pending_joins(), 1);

    // On the second server: a room with Di in it, and an open link.
    let mut di = TestClient::new(&s2, "Di").await;
    let new = a.create_group_at(two, "New crew").await.unwrap();
    di.join(&a.invite(Some(new), false).await.unwrap().0)
        .await
        .unwrap();
    settle(&mut [&mut a, &mut di]).await;
    a.invite(Some(new), false).await.unwrap();
    // Two links recorded on each server: the one used to join, and the
    // open one.
    assert_eq!(a.test_invite_rows(), 4);

    let s1_addr = s1.addr();
    stop(&s1).await;
    assert_eq!(a.forget_server(one).unwrap(), 1);

    assert!(a.test_traces(old).is_empty(), "{:?}", a.test_traces(old));
    assert!(!a.groups().iter().any(|g| g.id == old));
    assert_eq!(a.test_pending_joins(), 0);
    assert_eq!(a.test_invite_rows(), 2, "only the second server's links");
    assert_eq!(
        a.trusted_certificate(&s1_addr.ip().to_string(), s1_addr.port())
            .unwrap(),
        None,
        "the pin went with the row"
    );
    let rows = a.servers(None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, two);
    assert_eq!(rows[0].rooms, 1);

    // The second server's room still works, and stays after a reopen.
    di.send_text(new, "still here").await.unwrap();
    a.sync().await.unwrap();
    assert!(a.messages(new, 10).iter().any(|l| l.text == "still here"));
    let mut a = a.reopen().await;
    a.sync().await.unwrap();
    assert!(a.groups().iter().any(|g| g.id == new));
    assert_eq!(a.servers(None).len(), 1);
    assert!(a.test_traces(old).is_empty());

    // New rooms fall back to the server that is left.
    assert_eq!(a.new_room_server(None), Some(two));
}

#[tokio::test]
async fn forgetting_the_newest_server_moves_new_rooms_back() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let (one, two) = (nth(&a, 1), nth(&a, 2));
    a.forget_server(two).unwrap();
    assert_eq!(a.new_room_server(None), Some(one));
    let g = a.create_group("Book club").await.unwrap();
    assert_eq!(a.test_server_of(g), one);
}

/// The profile's own files, each with its contents and, on Unix, its
/// mode. SQLite's database and log files change with every write, and the
/// open profile holds the lock file locked (Windows refuses to read it), so
/// only their names count.
fn profile_files(c: &TestClient) -> Vec<(String, Option<Vec<u8>>, u32)> {
    let mut out: Vec<_> = std::fs::read_dir(c.dir.path())
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            #[cfg(unix)]
            let mode =
                std::os::unix::fs::PermissionsExt::mode(&e.metadata().unwrap().permissions());
            #[cfg(not(unix))]
            let mode = 0;
            let body =
                (!name.contains(".db") && name != "lock").then(|| std::fs::read(e.path()).unwrap());
            (name, body, mode)
        })
        .filter(|(name, _, _)| !name.ends_with("-wal") && !name.ends_with("-shm"))
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn forgetting_a_server_leaves_the_profile_files_alone() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let one = nth(&a, 1);
    a.create_group_at(one, "Old crew").await.unwrap();
    let before = profile_files(&a);
    assert!(before.iter().any(|(n, b, _)| n == "salt" && b.is_some()));
    a.forget_server(one).unwrap();
    assert_eq!(profile_files(&a), before);
    let a = a.reopen().await;
    assert_eq!(a.servers(None).len(), 1);
}

/// A server address with letters outside ASCII, kept from a link that an
/// app taking any address accepted, makes no invite link: apps refuse such
/// an address. Socketchat says what the owner can change instead, and asks
/// nothing of the server.
#[tokio::test]
async fn no_invite_link_names_a_server_address_apps_refuse() {
    let s = TestServer::start().await;
    let mut a = TestClient::new(&s, "Ada").await;
    let g = a.create_group("Crew").await.unwrap();
    a.test_store_server_host(nth(&a, 1), "bücher.example");
    let rooms = a.groups().len();
    for (group, dm) in [(Some(g), false), (None, false), (None, true)] {
        let said = match a.invite(group, dm).await {
            Ok((link, _)) => panic!("made {link}"),
            Err(e) => e.to_string(),
        };
        assert!(said.contains("bücher.example"), "{said}");
        assert!(said.contains("public_host"), "{said}");
        assert!(said.contains("new server invite"), "{said}");
    }
    assert_eq!(a.groups().len(), rooms, "no direct chat made for it");
    assert_eq!(a.test_invite_rows(), 0, "no link asked of the server");
}

/// Ada's room `name`, made by `owner`, with a message she has not read
/// when `owner` removes her: an ended room still on her computer.
async fn removed_with_unread(
    a: &mut TestClient,
    owner: &mut TestClient,
    name: &str,
) -> socketchat_proto::msg::GroupId {
    let g = owner.create_group(name).await.unwrap();
    a.join(&owner.invite(Some(g), false).await.unwrap().0)
        .await
        .unwrap();
    settle(&mut [&mut *a, &mut *owner]).await;
    owner.send_text(g, "read me").await.unwrap();
    settle(&mut [&mut *a, &mut *owner]).await;
    let ak = a.my_group_key(g).unwrap();
    owner.remove_member(g, &ak).await.unwrap();
    settle(&mut [&mut *a, &mut *owner]).await;
    let row = a.groups().into_iter().find(|x| x.id == g).expect("listed");
    assert!(row.ended.is_some() && row.unseen > 0, "{row:?}");
    g
}

/// Forgetting a server deletes the rooms there that ended for this person
/// and still wait to be read, with their messages. An ended room on
/// another server stays.
#[tokio::test]
async fn forgetting_a_server_deletes_its_ended_rooms_too() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let one = nth(&a, 1);
    let mut bo = TestClient::new(&s1, "Bo").await;
    let mut cy = TestClient::new(&s2, "Cy").await;
    let there = removed_with_unread(&mut a, &mut bo, "Bo's room").await;
    let elsewhere = removed_with_unread(&mut a, &mut cy, "Cy's room").await;

    a.forget_server(one).unwrap();
    assert!(!a.groups().iter().any(|g| g.id == there));
    assert!(a.messages(there, 10).is_empty());
    assert!(
        a.test_traces(there).is_empty(),
        "{:?}",
        a.test_traces(there)
    );
    assert!(a.groups().iter().any(|g| g.id == elsewhere));
    assert!(!a.messages(elsewhere, 10).is_empty());
    let a = a.reopen().await;
    assert!(!a.groups().iter().any(|g| g.id == there));
}

/// A server whose round fails for a reason other than the connection does
/// not cost the other servers their round: their news still comes in, and
/// the error comes back once every server had its turn.
#[tokio::test]
async fn one_server_failing_does_not_stop_the_others_round() {
    let (s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let (one, two) = (nth(&a, 1), nth(&a, 2));
    assert!(one < two, "a sync goes through servers in id order");
    let first = a.create_group_at(one, "Old crew").await.unwrap();
    let second = a.create_group_at(two, "New crew").await.unwrap();
    let mut b = TestClient::new(&s2, "Bo").await;
    b.join(&a.invite(Some(second), false).await.unwrap().0)
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b]).await;
    a.take_events();
    b.send_text(second, "news from the second server")
        .await
        .unwrap();
    a.test_fail_rounds_on(first);
    let e = a.sync().await.unwrap_err();
    assert_eq!(e.to_string(), "this server's round was broken for a test");
    let got: Vec<String> = a
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Message { group, line } if group == second => Some(line.text),
            _ => None,
        })
        .collect();
    assert_eq!(got, ["news from the second server"]);
}

/// A sync can leave out a server that is down, and a connection to it can
/// be made apart from the client and taken in afterwards: a failed try is
/// that server's state, and a good one makes it live again.
#[tokio::test]
async fn a_dead_server_is_skipped_then_dialled_and_adopted() {
    let (mut s1, s2) = (TestServer::start().await, TestServer::start().await);
    let mut a = TestClient::new(&s1, "Ada").await;
    a.join(&s2.server_invite()).await.unwrap();
    let (one, two) = (nth(&a, 1), nth(&a, 2));
    a.create_group_at(one, "Old crew").await.unwrap();
    a.create_group_at(two, "New crew").await.unwrap();
    a.sync().await.unwrap();
    stop(&s1).await;
    a.sync_except(&[one]).await.unwrap();
    let alive: Vec<(i64, bool)> = a.links().into_iter().map(|l| (l.id, l.alive)).collect();
    assert_eq!(alive, [(one, false), (two, true)]);
    let tried = a.dial(one).expect("a known server").await;
    assert_eq!(tried.server_id(), one);
    assert!(a.adopt(tried).await.is_err(), "the server is down");
    assert_dead_state(&a.servers(None)[0].state);
    s1.restart().await;
    let tried = a.dial(one).expect("a known server").await;
    a.adopt(tried).await.unwrap();
    assert!(a.links().iter().all(|l| l.alive), "{:?}", a.links());
    assert_eq!(
        a.links()[0].text,
        server_text("127.0.0.1", s1.addr().port())
    );
}

/// The texts of the `Message` events for room `g` among `events`.
fn texts_in(events: Vec<Event>, g: socketchat_proto::msg::GroupId) -> Vec<String> {
    events
        .into_iter()
        .filter_map(|e| match e {
            Event::Message { group, line } if group == g => Some(line.text),
            _ => None,
        })
        .collect()
}

/// How long one sync may take when another server is silent or slow.
const SYNC_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Ada is on server B first (lower id, so a sync takes it first) and then
/// on server A. She has a room on each; Bo is with her in the room on A.
/// She reaches B through `b_port`.
async fn ada_on_b_then_a(
    sa: &TestServer,
    sb: &TestServer,
    b_port: u16,
) -> (
    TestClient,
    TestClient,
    socketchat_proto::msg::GroupId,
    socketchat_proto::msg::GroupId,
) {
    let mut link = sb.server_invite();
    link.port = b_port;
    let mut a = TestClient::profile_only("Ada").await;
    a.join(&link).await.unwrap();
    a.join(&sa.server_invite()).await.unwrap();
    let (on_b, on_a) = (nth(&a, 1), nth(&a, 2));
    assert!(on_b < on_a, "a sync goes through servers in id order");
    let room_b = a.create_group_at(on_b, "Quiet room").await.unwrap();
    let room_a = a.create_group_at(on_a, "Book club").await.unwrap();
    let mut b = TestClient::new(sa, "Bo").await;
    b.join(&a.invite(Some(room_a), false).await.unwrap().0)
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b]).await;
    a.take_events();
    (a, b, room_a, room_b)
}

/// A server that took the connection and then answers nothing does not
/// hold up the other servers' rooms: Bo's text in the room on A comes in
/// through one sync that ends within 3 s, while B stays silent. Today the
/// sync waits out B's request timeout (30 s) first.
#[tokio::test]
async fn a_silent_server_does_not_hold_up_a_sync_of_the_others() {
    let (sa, sb) = (TestServer::start().await, TestServer::start().await);
    let quiet = socketchat_testkit::QuietProxy::start(sb.addr()).await;
    let (mut a, mut b, room_a, _) = ada_on_b_then_a(&sa, &sb, quiet.port).await;
    assert!(a.links().iter().all(|l| l.alive), "{:?}", a.links());
    quiet.go_quiet();
    b.send_text(room_a, "news from the live server")
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let r = tokio::time::timeout(SYNC_LIMIT, a.sync()).await;
    let took = started.elapsed();
    println!(
        "sync took {took:?} (limit {SYNC_LIMIT:?}); B was sent {} bytes it never answered",
        quiet.swallowed()
    );
    let Ok(r) = r else {
        panic!("one sync took longer than {SYNC_LIMIT:?} while server B was silent");
    };
    println!("the sync answered {r:?}");
    assert!(quiet.swallowed() > 0, "the sync never asked B anything");
    assert_eq!(
        texts_in(a.take_events(), room_a),
        ["news from the live server"]
    );
}

/// A server that sends its handshake reply one byte every 9 s, just inside
/// the client's 10 s wait for each read, does not hold up the other
/// servers' rooms either: Bo's text comes in through one sync that ends
/// within 3 s. Today the sync waits for the whole reply first, 9 s for each
/// byte after the first.
#[tokio::test]
async fn a_server_slow_to_say_hello_does_not_hold_up_a_sync_of_the_others() {
    let (sa, sb) = (TestServer::start().await, TestServer::start().await);
    let (mut a, mut b, room_a, _) = ada_on_b_then_a(&sa, &sb, sb.addr().port()).await;
    let slow = sb
        .replace_with_slow_hello(std::time::Duration::from_secs(9))
        .await;
    let on_b = nth(&a, 1);
    socketchat_testkit::until("Ada to see B's connection end", || {
        std::future::ready(a.links().iter().any(|l| l.id == on_b && !l.alive))
    })
    .await;
    b.send_text(room_a, "news from the live server")
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let r = tokio::time::timeout(SYNC_LIMIT, a.sync()).await;
    let took = started.elapsed();
    println!(
        "sync took {took:?} (limit {SYNC_LIMIT:?}); B's HelloOk is {} bytes, so the whole reply takes {} s; Hellos B got: {}",
        slow.frame_len,
        9 * (slow.frame_len - 1),
        slow.hellos()
    );
    let Ok(r) = r else {
        panic!("one sync took longer than {SYNC_LIMIT:?} while server B sent its hello slowly");
    };
    println!("the sync answered {r:?}");
    assert!(slow.hellos() > 0, "the sync never tried B");
    assert_eq!(
        texts_in(a.take_events(), room_a),
        ["news from the live server"]
    );
}

/// A slow but honest link is not cut off: a sync whose answers take longer
/// than the quiet limit to arrive, with bytes coming all the way, ends
/// with every text in and the connection still up. At 1 KiB every 250 ms,
/// one 16 KiB TLS record takes 4 s to arrive whole, so the quiet limit has
/// to count bytes off the wire, not whole records.
#[tokio::test]
async fn a_slow_link_that_keeps_sending_is_not_cut_off() {
    let s = TestServer::start().await;
    // 1 KiB every 250 ms: about 4 KB/s, 32 kbit/s, from the server.
    let slow = socketchat_testkit::TrickleProxy::start(
        s.addr(),
        1024,
        std::time::Duration::from_millis(250),
    )
    .await;
    let mut link = s.server_invite();
    link.port = slow.port;
    let mut a = TestClient::profile_only("Ada").await;
    a.join(&link).await.unwrap();
    let room = a.create_group("Long reads").await.unwrap();
    let mut b = TestClient::new(&s, "Bo").await;
    b.join(&a.invite(Some(room), false).await.unwrap().0)
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b]).await;
    a.take_events();
    let sent: Vec<String> = (0..2)
        .map(|n| format!("{n}{}", "x".repeat(15_000)))
        .collect();
    for t in &sent {
        b.send_text(room, t).await.unwrap();
    }
    let started = std::time::Instant::now();
    let r = a.sync().await;
    let took = started.elapsed();
    println!("the sync took {took:?} and answered {r:?}");
    r.unwrap();
    assert!(
        took > socketchat_core::net::QUIET,
        "the answers came faster than the quiet limit, so this proves nothing: {took:?}"
    );
    assert!(a.links().iter().all(|l| l.alive), "{:?}", a.links());
    assert_eq!(texts_in(a.take_events(), room), sent);
}
