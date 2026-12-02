//! A server that goes silent or stops holds up only its own rooms: the
//! chat screen shows what comes in on the other servers at once, says it is
//! offline, and tries the server again apart from its loop.

use super::*;
use socketchat_testkit::{QuietProxy, TestClient, TestServer};
use std::time::{Duration, Instant};

/// How long one sync of the screen may take while another server is
/// silent: the same limit as the core and pipe tests.
const LIMIT: Duration = Duration::from_secs(3);

fn texts(s: &Screen, g: GroupId) -> Vec<String> {
    s.client
        .messages(g, 50)
        .into_iter()
        .map(|l| l.text)
        .collect()
}

/// Ada's screen, after its first sync, with the room on A open. Ada is on
/// server B first (reached through `b_port`, and taken first by a sync)
/// and then on A, with a room on each; Bo is with her in the room on A.
async fn ada_on_b_then_a(
    sa: &TestServer,
    sb: &TestServer,
    b_port: u16,
) -> (Screen, TestClient, GroupId, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::create_profile(dir.path(), socketchat_testkit::passphrase(), "Ada")
        .await
        .unwrap();
    let mut link = sb.server_invite();
    link.port = b_port;
    client.join(&link).await.unwrap();
    client.join(&sa.server_invite()).await.unwrap();
    let servers = client.servers(None);
    let (on_b, on_a) = (servers[0].id, servers[1].id);
    assert!(on_b < on_a, "a sync goes through servers in id order");
    client.create_group_at(on_b, "Quiet room").await.unwrap();
    let room_a = client.create_group_at(on_a, "Book club").await.unwrap();
    let mut bo = TestClient::new(sa, "Bo").await;
    let invite = client.invite(Some(room_a), false).await.unwrap().0;
    bo.join(&invite).await.unwrap();
    for _ in 0..4 {
        client.sync().await.unwrap();
        bo.sync().await.unwrap();
    }
    let mut s = Screen::new(client);
    s.sync().await;
    s.act(Action::Select(room_a)).await;
    assert!(s.view().connected, "{:?}", s.client.links());
    (s, bo, room_a, dir)
}

/// Server B takes the connection and then answers nothing. Bo's text in
/// the room on A shows within one sync of 3 s, the header says offline,
/// and the next sync leaves B to its own try and is back at once.
#[tokio::test]
async fn a_silent_server_holds_up_only_its_own_rooms_on_the_chat_screen() {
    let (sa, sb) = (TestServer::start().await, TestServer::start().await);
    let quiet = QuietProxy::start(sb.addr()).await;
    let (mut s, mut bo, room_a, _dir) = ada_on_b_then_a(&sa, &sb, quiet.port).await;
    quiet.go_quiet();
    bo.send_text(room_a, "news from the live server")
        .await
        .unwrap();
    let started = Instant::now();
    let first = tokio::time::timeout(LIMIT, s.sync()).await;
    let first_took = started.elapsed();
    bo.send_text(room_a, "more news").await.unwrap();
    let started = Instant::now();
    let second = tokio::time::timeout(LIMIT, s.sync()).await;
    let second_took = started.elapsed();
    println!(
        "first sync {first_took:?}, second sync {second_took:?} (limit {LIMIT:?}); B was sent {} bytes it never answered",
        quiet.swallowed()
    );
    assert!(first.is_ok(), "a sync took longer than {LIMIT:?}");
    assert!(quiet.swallowed() > 0, "the sync never asked B anything");
    assert!(!s.view().connected, "the header does not say offline");
    assert!(second.is_ok(), "the second sync took longer than {LIMIT:?}");
    assert!(
        second_took < socketchat_core::net::QUIET,
        "the second sync waited on B: {second_took:?}"
    );
    let got = texts(&s, room_a);
    assert!(
        got.ends_with(&["news from the live server".into(), "more news".into()]),
        "{got:?}"
    );
}

/// Server B stops. The screen says it is offline, tries B apart from its
/// loop, and once B is back takes the new connection and says it is
/// connected again.
#[tokio::test]
async fn the_chat_screen_takes_a_server_back_once_it_answers() {
    let (sa, mut sb) = (TestServer::start().await, TestServer::start().await);
    let port = sb.addr().port();
    let (mut s, _bo, _room_a, _dir) = ada_on_b_then_a(&sa, &sb, port).await;
    sb.shut_down().await;
    s.sync().await;
    assert!(!s.view().connected, "the header does not say offline");
    assert!(
        !s.redial.skip(&s.client).is_empty(),
        "no try under way for B"
    );
    sb.restart().await;
    let back = tokio::time::timeout(Duration::from_secs(15), async {
        while !s.view().connected {
            let tried = s.redial.next().await;
            s.reached(tried).await;
        }
    })
    .await;
    assert!(
        back.is_ok(),
        "B was never taken back: {:?}",
        s.client.links()
    );
    assert!(s.redial.skip(&s.client).is_empty());
}
