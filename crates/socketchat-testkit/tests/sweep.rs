//! The server's hourly cleanup and the requests that come in while it
//! runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socketchat_core::keys::KeyPair;
use socketchat_core::net::{Conn, NetError};
use socketchat_testkit::{open_server_db, TestClient, TestServer};

/// Expired log entries the test puts in one room.
const ENTRIES: i64 = 2_000_000;

/// No request may wait longer than this part of the cleanup. A share holds
/// on slow computers and fast ones alike: with the batches and the pause
/// after each, the slowest request waited 0.1 to 1.1 percent of the
/// cleanup; without the pause 10 to 22 percent; without batches all of it.
const SHARE: u32 = 30;

/// An app gives up on a server that says nothing for this long.
const QUIET: Duration = Duration::from_secs(2);

/// The cleanup deletes in batches and lets requests through between them:
/// while it removes many expired entries, a request that reads the
/// server's database (signing in with a key the server does not know) is
/// answered every time within a small part of the cleanup's own time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_are_answered_while_the_sweep_runs() {
    let s = TestServer::start().await;
    let mut a = TestClient::new(&s, "Ada").await;
    let g = a.create_group("Big").await.unwrap();
    {
        let mut db = open_server_db(&s);
        let t = db.transaction().unwrap();
        let next: i64 = t
            .query_row(
                "SELECT next_seq FROM groups WHERE id = ?1",
                [g.0.as_slice()],
                |r| r.get(0),
            )
            .unwrap();
        let blob = vec![7u8; 64];
        {
            let mut add = t
                .prepare(
                    "INSERT INTO log (group_id, seq, mls, created_unix) VALUES (?1, ?2, ?3, 0)",
                )
                .unwrap();
            for i in 0..ENTRIES {
                add.execute(rusqlite::params![g.0.as_slice(), next + i, &blob])
                    .unwrap();
            }
        }
        t.execute(
            "UPDATE groups SET next_seq = ?2, log_bytes = log_bytes + ?3 WHERE id = ?1",
            rusqlite::params![g.0.as_slice(), next + ENTRIES, ENTRIES * 80],
        )
        .unwrap();
        t.commit().unwrap();
    }
    let (port, fpr) = (s.addr().port(), s.fpr());
    let mut c = Conn::connect("127.0.0.1", port, fpr).await.unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let stop = done.clone();
    let probe = tokio::spawn(async move {
        let (mut most, mut asked, mut wrong) = (Duration::ZERO, 0usize, Vec::new());
        let mut opened = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            // The server closes a connection that has not signed in after
            // 60 s, and on a slow computer the cleanup takes longer.
            if opened.elapsed() > Duration::from_secs(20) {
                c = Conn::connect("127.0.0.1", port, fpr).await.unwrap();
                opened = Instant::now();
            }
            let t = Instant::now();
            let r = c.prove(&KeyPair::generate()).await;
            most = most.max(t.elapsed());
            asked += 1;
            if !matches!(r, Err(NetError::Refused(_))) {
                wrong.push(format!("{r:?}"));
            }
        }
        (most, asked, wrong)
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    tokio::task::block_in_place(|| s.handle.sweep_now());
    let took = started.elapsed();
    done.store(true, Ordering::SeqCst);
    let (most, asked, wrong) = probe.await.unwrap();
    let left: i64 = open_server_db(&s)
        .query_row("SELECT COUNT(*) FROM log WHERE created_unix = 0", [], |r| {
            r.get(0)
        })
        .unwrap();
    println!(
        "the sweep took {took:?}; {asked} requests, the slowest {most:?}; entries left: {left}; other answers: {wrong:?}"
    );
    assert_eq!(left, 0, "the sweep left expired entries");
    assert!(
        took > Duration::from_millis(1500),
        "the sweep was too quick to show anything: {took:?}"
    );
    assert!(wrong.is_empty(), "{wrong:?}");
    let limit = QUIET.min(took / SHARE);
    assert!(
        most < limit,
        "a request waited {most:?} while the sweep ran, longer than {limit:?}"
    );
}
