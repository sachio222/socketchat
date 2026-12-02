//! The hourly sweep: whatever outlives its time on the server goes.

use std::collections::HashMap;

use rusqlite::{params, ToSql};
use socketchat_proto::msg::{FileId, GroupId};

use crate::invites::JOIN_WAIT_SECS;
use crate::{quota, State, DAY_SECS};

/// Mailboxes made for a group nobody created, or for an invite nobody
/// completed, go after this long.
const STALE_MAILBOX_SECS: u64 = JOIN_WAIT_SECS;

/// Rows deleted under one hold of the database lock. Requests that need
/// the database wait at most one batch, a few milliseconds, instead of the
/// whole sweep.
const BATCH: usize = 500;

/// The pause after each batch. The database lock is not fair: a thread
/// that lets it go and takes it again at once can keep a waiting request
/// out for as long as it loops. The pause lets that request in.
const PAUSE: std::time::Duration = std::time::Duration::from_millis(2);

/// Deletes what has outlived its time, a batch at a time, taking the
/// database lock for each batch and letting it go in between. It blocks:
/// the server runs it on a blocking thread.
pub fn sweep(state: &State) {
    let now = state.now();
    let cutoff = now.saturating_sub(state.cfg.retention_days as u64 * 24 * 3600) as i64;
    let join_cutoff = now.saturating_sub(JOIN_WAIT_SECS) as i64;
    // Mailbox times are rounded down to the day, so allow one more day:
    // a mailbox waiting on a join is never removed before the full wait.
    let mailbox_cutoff = now.saturating_sub(STALE_MAILBOX_SECS + DAY_SECS) as i64;
    // Expired entries stop counting toward their room's limit as they go.
    let mut after = 0;
    while let Some(last) = expire_log_batch(state, cutoff, after) {
        after = last;
        std::thread::sleep(PAUSE);
    }
    in_batches(state, "welcomes", "created_unix < ?1", &[&cutoff]);
    in_batches(
        state,
        "joins",
        "lodged_unix < ?1
             OR (lodged_unix IS NULL AND NOT EXISTS (
                 SELECT 1 FROM invites WHERE invites.token = joins.token AND invites.expires_unix >= ?2))",
        &[&join_cutoff, &(now as i64)],
    );
    // A used link stays while its join waits: it names the member whose
    // leaving ends that join.
    in_batches(
        state,
        "invites",
        "expires_unix < ?1
             AND NOT EXISTS (SELECT 1 FROM joins WHERE joins.token = invites.token)",
        &[&(now as i64)],
    );
    quota::sweep_counts(state, &state.db());
    in_batches(
        state,
        "mailboxes",
        "joined_seq IS NULL AND created_unix < ?1",
        &[&mailbox_cutoff],
    );
    // A room with no joined member is deleted whole. An app that leaves
    // alone asks for this itself; the sweep catches rooms where that request
    // never arrived or the members were removed.
    let empty: Vec<Vec<u8>> = state
        .db()
        .prepare(
            "SELECT id FROM groups WHERE NOT EXISTS (
                 SELECT 1 FROM mailboxes
                 WHERE mailboxes.group_id = groups.id AND joined_seq IS NOT NULL)",
        )
        .and_then(|mut st| {
            st.query_map([], |r| r.get(0))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    for id in empty {
        if let Ok(id) = <[u8; 16]>::try_from(id.as_slice()) {
            let _ = crate::groups::delete_group(&state.db(), state, &GroupId(id));
            std::thread::sleep(PAUSE);
        }
    }
    // Files past retention, and uploads that never finished.
    let upload_cutoff = now.saturating_sub(quota::UPLOAD_LIFE_SECS) as i64;
    let old_files: Vec<Vec<u8>> = state
        .db()
        .prepare(
            "SELECT id FROM files WHERE created_unix < ?1 OR (complete = 0 AND created_unix < ?2)",
        )
        .and_then(|mut st| {
            st.query_map(params![cutoff, upload_cutoff], |r| r.get(0))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    for id in old_files {
        if let Ok(id) = <[u8; 16]>::try_from(id.as_slice()) {
            crate::files::delete(state, &state.db(), &FileId(id));
            std::thread::sleep(PAUSE);
        }
    }
    quota::recount(state);
    crate::db::checkpoint(&state.db());
}

/// Deletes up to [`BATCH`] expired log entries after row `after`, and takes
/// their bytes off their rooms' counts, in one transaction. Gives the last
/// row it deleted, or `None` once nothing is left (or the database fails).
fn expire_log_batch(state: &State, cutoff: i64, after: i64) -> Option<i64> {
    let db = state.db();
    let t = db.unchecked_transaction().ok()?;
    let rows: Vec<(i64, Vec<u8>, i64)> = t
        .prepare(
            "SELECT rowid, group_id, length(mls) FROM log
             WHERE rowid > ?1 AND created_unix < ?2 ORDER BY rowid LIMIT ?3",
        )
        .and_then(|mut st| {
            st.query_map(params![after, cutoff, BATCH as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect()
        })
        .ok()?;
    let last = rows.last()?.0;
    let mut bytes: HashMap<Vec<u8>, i64> = HashMap::new();
    for (_, group, len) in rows {
        *bytes.entry(group).or_default() += len + quota::ENTRY_ROW as i64;
    }
    for (group, n) in bytes {
        t.execute(
            "UPDATE groups SET log_bytes = MAX(0, log_bytes - ?2) WHERE id = ?1",
            params![group, n],
        )
        .ok()?;
    }
    t.execute(
        "DELETE FROM log WHERE rowid > ?1 AND rowid <= ?2 AND created_unix < ?3",
        params![after, last, cutoff],
    )
    .ok()?;
    t.commit().ok()?;
    Some(last)
}

/// Deletes the rows of `table` where `cond` holds, [`BATCH`] at a time,
/// taking the database lock for each batch.
fn in_batches(state: &State, table: &str, cond: &str, args: &[&dyn ToSql]) {
    let sql = format!(
        "DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE {cond} LIMIT {BATCH})"
    );
    while state.db().execute(&sql, args).unwrap_or(0) >= BATCH {
        std::thread::sleep(PAUSE);
    }
}
