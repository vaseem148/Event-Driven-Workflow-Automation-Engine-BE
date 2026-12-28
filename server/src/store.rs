//! The disk. Every office is a file of its own, and a request can only see the file that its key belongs to.

use std::{
    path::Path,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::fault::Answer;

/// One office.
pub const OFFICE: &str = "
CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS flows (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, colour INTEGER NOT NULL, sample TEXT NOT NULL DEFAULT '', draft TEXT NOT NULL,
    rev INTEGER NOT NULL DEFAULT 1, version INTEGER, live INTEGER NOT NULL DEFAULT 1, since INTEGER NOT NULL,
    changed INTEGER NOT NULL
) STRICT;
-- A version never changes. A capsule stays on the one with which it came in.
CREATE TABLE IF NOT EXISTS versions (
    id INTEGER PRIMARY KEY, flow INTEGER NOT NULL REFERENCES flows ON DELETE CASCADE, number INTEGER NOT NULL,
    plan TEXT NOT NULL, at INTEGER NOT NULL, who TEXT NOT NULL, UNIQUE (flow, number)
) STRICT;
CREATE TABLE IF NOT EXISTS hooks (
    code TEXT PRIMARY KEY, flow INTEGER NOT NULL REFERENCES flows ON DELETE CASCADE, station TEXT NOT NULL,
    UNIQUE (flow, station)
) STRICT, WITHOUT ROWID;
-- Which workflows begin with an event.
CREATE TABLE IF NOT EXISTS ears (
    event TEXT NOT NULL, flow INTEGER NOT NULL REFERENCES flows ON DELETE CASCADE, station TEXT NOT NULL,
    PRIMARY KEY (event, flow, station)
) STRICT, WITHOUT ROWID;
-- A number is never given twice: other houses know a request by the number of its run.
CREATE TABLE IF NOT EXISTS runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT, flow INTEGER NOT NULL REFERENCES flows ON DELETE CASCADE, version INTEGER NOT NULL,
    begun INTEGER NOT NULL, changed INTEGER NOT NULL, status TEXT NOT NULL, title TEXT NOT NULL, deep INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS runs_flow ON runs (flow, id);
CREATE INDEX IF NOT EXISTS runs_status ON runs (status, id);
-- What has happened. Nothing in here is ever changed, and everything else about a run follows from it.
CREATE TABLE IF NOT EXISTS journal (
    run INTEGER NOT NULL REFERENCES runs ON DELETE CASCADE, seq INTEGER NOT NULL, at INTEGER NOT NULL, fact TEXT NOT NULL,
    PRIMARY KEY (run, seq)
) STRICT, WITHOUT ROWID;
-- Where the capsules are now, so that they can be counted, woken and found by an event.
CREATE TABLE IF NOT EXISTS tokens (
    run INTEGER NOT NULL REFERENCES runs ON DELETE CASCADE, token INTEGER NOT NULL, flow INTEGER NOT NULL,
    station TEXT NOT NULL, doing TEXT NOT NULL, since INTEGER NOT NULL, wake INTEGER, event TEXT, about TEXT, why TEXT,
    PRIMARY KEY (run, token)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS tokens_wake ON tokens (wake) WHERE wake IS NOT NULL;
CREATE INDEX IF NOT EXISTS tokens_ear ON tokens (event, about) WHERE event IS NOT NULL;
CREATE INDEX IF NOT EXISTS tokens_here ON tokens (flow, station, doing);
CREATE INDEX IF NOT EXISTS tokens_calling ON tokens (run) WHERE doing = 'calling';
-- How many have left a station, and through which outlet.
CREATE TABLE IF NOT EXISTS passed (
    flow INTEGER NOT NULL REFERENCES flows ON DELETE CASCADE, station TEXT NOT NULL, out TEXT NOT NULL,
    many INTEGER NOT NULL, PRIMARY KEY (flow, station, out)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS gates (
    flow INTEGER NOT NULL REFERENCES flows ON DELETE CASCADE, station TEXT NOT NULL, about TEXT NOT NULL, at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS gates_at ON gates (flow, station, about, at);
-- What will happen by itself: clocks, and in a practice office the shop, the courier and the manager.
CREATE TABLE IF NOT EXISTS coming (
    id INTEGER PRIMARY KEY, at INTEGER NOT NULL, what TEXT NOT NULL, event TEXT NOT NULL DEFAULT '',
    about TEXT NOT NULL DEFAULT '', data TEXT NOT NULL DEFAULT 'null'
) STRICT;
CREATE INDEX IF NOT EXISTS coming_at ON coming (at);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY, at INTEGER NOT NULL, event TEXT NOT NULL, about TEXT NOT NULL, data TEXT NOT NULL,
    heard INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS events_about ON events (event, about);
CREATE TABLE IF NOT EXISTS heard (
    run INTEGER NOT NULL REFERENCES runs ON DELETE CASCADE, event INTEGER NOT NULL, PRIMARY KEY (run, event)
) STRICT, WITHOUT ROWID;
-- Whoever sends something twice is told what came of it the first time.
CREATE TABLE IF NOT EXISTS once (
    hook TEXT NOT NULL, key TEXT NOT NULL, run INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (hook, key)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS questions (
    code TEXT PRIMARY KEY, run INTEGER NOT NULL REFERENCES runs ON DELETE CASCADE, token INTEGER NOT NULL,
    title TEXT NOT NULL, text TEXT NOT NULL, yes TEXT NOT NULL, no TEXT NOT NULL, asked INTEGER NOT NULL,
    until INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'open', answered INTEGER, who TEXT NOT NULL DEFAULT ''
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS questions_run ON questions (run);
CREATE INDEX IF NOT EXISTS questions_open ON questions (until) WHERE state = 'open';
CREATE TABLE IF NOT EXISTS secrets (name TEXT PRIMARY KEY, sealed BLOB NOT NULL, changed INTEGER NOT NULL) STRICT, WITHOUT ROWID;
-- What the practice town has been asked. A bank also remembers this, so that the same request is done only once.
CREATE TABLE IF NOT EXISTS asked (
    key TEXT PRIMARY KEY, run INTEGER NOT NULL, service TEXT NOT NULL, path TEXT NOT NULL, times INTEGER NOT NULL,
    status INTEGER NOT NULL, answer TEXT NOT NULL, at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS asked_at ON asked (at);
CREATE TABLE IF NOT EXISTS letters (
    id INTEGER PRIMARY KEY, at INTEGER NOT NULL, run INTEGER NOT NULL, way TEXT NOT NULL, who TEXT NOT NULL,
    subject TEXT NOT NULL, text TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS letters_at ON letters (at);
CREATE TABLE IF NOT EXISTS devices (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL, key BLOB NOT NULL UNIQUE, since INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS invites (
    code BLOB PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL, until INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
";

/// Which offices there are, and who owns them.
pub const REGISTER: &str = "
CREATE TABLE IF NOT EXISTS offices (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, since INTEGER NOT NULL, seen INTEGER NOT NULL, practice INTEGER NOT NULL,
    owner TEXT
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS offices_owner ON offices (owner);
CREATE TABLE IF NOT EXISTS owners (email TEXT PRIMARY KEY, password TEXT NOT NULL, since INTEGER NOT NULL) STRICT, WITHOUT ROWID;
";

/// After a panic in another thread the connection is still good: its transaction was rolled back.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn prepared(c: Connection) -> rusqlite::Result<Connection> {
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.set_prepared_statement_cache_capacity(96);
    c.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA cache_size = -8000;")?;
    Ok(c)
}

/// The one connection that may write.
pub fn writer(path: &Path, schema: &str) -> anyhow::Result<Connection> {
    if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder)?;
    }
    let c = prepared(Connection::open(path)?)?;
    c.execute_batch("PRAGMA journal_mode = WAL;")?;
    c.execute_batch(schema)?;
    Ok(c)
}

/// Connections that only read. They see what has been written down, and never wait for whoever writes.
pub struct Readers {
    all: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl Readers {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let one = || Ok(Mutex::new(prepared(Connection::open_with_flags(path, flags)?)?));
        Ok(Self { all: (0..2).map(|_| one()).collect::<anyhow::Result<_>>()?, next: AtomicUsize::new(0) })
    }

    pub fn read<T>(&self, job: impl FnOnce(&Connection) -> Answer<T>) -> Answer<T> {
        let i = self.next.fetch_add(1, Ordering::Relaxed) % self.all.len();
        let mut c = lock(&self.all[i]);
        // Several questions of one page are answered from the same moment.
        let tx = c.transaction()?;
        job(&tx)
    }
}

/// The register of all offices. Not much happens in it.
pub struct Register(Mutex<Connection>);

impl Register {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Ok(Self(Mutex::new(writer(path, REGISTER)?)))
    }

    /// All of it happens, or nothing.
    pub fn with<T>(&self, job: impl FnOnce(&Transaction) -> Answer<T>) -> Answer<T> {
        let mut c = lock(&self.0);
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let done = job(&tx)?;
        tx.commit()?;
        Ok(done)
    }
}
