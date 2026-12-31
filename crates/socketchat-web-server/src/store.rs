//! The server's database: device lists, key packages, and for each room an
//! ordered log of locked messages. No table has a column for a person's
//! name, an internet address or a readable message.

use std::path::Path;

use openmls_sqlite_storage::SqliteStorageProvider;
use rusqlite::Connection;
use socketchat_core::provider::JsonCodec;

pub(crate) type Groups<'a> = SqliteStorageProvider<JsonCodec, &'a Connection>;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS codes (hash BLOB PRIMARY KEY, used INTEGER NOT NULL DEFAULT 0) STRICT;
CREATE TABLE IF NOT EXISTS sites (
    key BLOB PRIMARY KEY,
    body BLOB NOT NULL,
    sig BLOB NOT NULL,
    customers INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS hosts (
    site BLOB NOT NULL REFERENCES sites(key) ON DELETE CASCADE,
    host TEXT NOT NULL,
    allowed INTEGER NOT NULL,
    PRIMARY KEY (site, host)
) STRICT;
CREATE TABLE IF NOT EXISTS packs (
    id INTEGER PRIMARY KEY,
    site BLOB NOT NULL REFERENCES sites(key) ON DELETE CASCADE,
    device BLOB NOT NULL,
    reusable INTEGER NOT NULL,
    made INTEGER NOT NULL,
    bytes BLOB NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS packs_by_device ON packs (site, device, reusable, id);
CREATE TABLE IF NOT EXISTS links (
    id BLOB PRIMARY KEY,
    site BLOB NOT NULL REFERENCES sites(key) ON DELETE CASCADE,
    key BLOB NOT NULL,
    expires INTEGER NOT NULL,
    -- 0 made, 1 waiting for the owner, 2 let in, 3 turned away
    state INTEGER NOT NULL DEFAULT 0,
    device BLOB,
    ask BLOB,
    admission BLOB
) STRICT;
CREATE TABLE IF NOT EXISTS rooms (
    id BLOB PRIMARY KEY,
    site BLOB NOT NULL REFERENCES sites(key) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    customer BLOB NOT NULL,
    opened INTEGER NOT NULL,
    active INTEGER NOT NULL,
    closed INTEGER NOT NULL DEFAULT 0,
    epoch INTEGER NOT NULL,
    last INTEGER NOT NULL,
    UNIQUE (site, customer)
) STRICT;
CREATE TABLE IF NOT EXISTS members (
    room BLOB NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    key BLOB NOT NULL,
    from_seq INTEGER NOT NULL,
    seen INTEGER NOT NULL,
    welcome BLOB,
    PRIMARY KEY (room, key)
) STRICT;
CREATE INDEX IF NOT EXISTS members_by_key ON members (key);
CREATE TABLE IF NOT EXISTS entries (
    room BLOB NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    id BLOB NOT NULL,
    sender BLOB NOT NULL,
    at INTEGER NOT NULL,
    change INTEGER NOT NULL,
    mls BLOB NOT NULL,
    PRIMARY KEY (room, seq),
    UNIQUE (room, id)
) STRICT;
CREATE INDEX IF NOT EXISTS entries_by_age ON entries (at) WHERE length(mls) > 0;
-- Where a device hears that a customer wrote.
CREATE TABLE IF NOT EXISTS alerts (
    site BLOB NOT NULL REFERENCES sites(key) ON DELETE CASCADE,
    device BLOB NOT NULL,
    address TEXT NOT NULL,
    PRIMARY KEY (site, device)
) STRICT;
-- Chats that alerted, until the owner opens them.
CREATE TABLE IF NOT EXISTS alerted (
    room BLOB PRIMARY KEY REFERENCES rooms(id) ON DELETE CASCADE
) STRICT;
";

/// Opens the database, or makes one in memory without a path.
pub(crate) fn open(path: Option<&Path>) -> Result<Connection, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut db = match path {
        Some(p) => Connection::open(p).map_err(e)?,
        None => Connection::open_in_memory().map_err(e)?,
    };
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(e)?;
    // Deleted messages are overwritten, and one stored before a power cut
    // is still there after it.
    db.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;
         PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;",
    )
    .map_err(e)?;
    db.execute_batch(SCHEMA).map_err(e)?;
    SqliteStorageProvider::<JsonCodec, _>::new(&mut db)
        .run_migrations()
        .map_err(|e| e.to_string())?;
    Ok(db)
}
