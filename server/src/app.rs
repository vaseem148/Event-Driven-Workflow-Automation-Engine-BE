//! What every request can use: the register of all offices, and the ones that are open.

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::http::HeaderMap;
use barid_engine::{
    SAMPLES,
    time::{DAY, HOUR, MINUTE, Wall},
};
use rand::RngExt;
use rusqlite::OptionalExtension;
use serde_json::json;

use crate::{
    door,
    fault::{Answer, Fault},
    keys::Cipher,
    office::{Clock, Office, Settings, live_through, put, settings},
    out::World,
    store::Register,
};

pub fn millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn seconds() -> i64 {
    millis() / 1000
}

pub struct Config {
    pub port: u16,
    pub data: PathBuf,
    pub web_origins: Vec<String>,
    /// The built web app, when this program should serve it too.
    pub web_dir: Option<PathBuf>,
    pub proxy: bool,
    /// Offices at the most, and days until a practice office without an owner is thrown away.
    pub most: i64,
    pub practice_days: i64,
    /// Events that an office takes in a second. For a moment it may be four times as many.
    pub hook_rate: u32,
    /// From this the key for the secrets is made. Without it there is a file.
    pub key: Option<String>,
    /// Workflows may also ask addresses in the network where the server stands.
    pub private: bool,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let number = |name: &str, usual: i64| var(name).map_or(Ok(usual), |v| v.trim().parse());
        let yes = |name: &str| var(name).is_some_and(|v| v == "1" || v == "true");
        Ok(Self {
            port: u16::try_from(number("PORT", 4026)?)?,
            data: var("DATA").unwrap_or_else(|| "data".into()).into(),
            web_origins: var("WEB_ORIGINS")
                .unwrap_or_else(|| "http://localhost:3026".into())
                .split(',')
                .map(|o| o.trim().trim_end_matches('/').to_owned())
                .collect(),
            web_dir: var("WEB_DIR").map(Into::into),
            proxy: yes("BEHIND_PROXY"),
            most: number("MAX_OFFICES", 500)?,
            practice_days: number("PRACTICE_DAYS", 7)?,
            hook_rate: u32::try_from(number("HOOK_RATE", 5_000)?.max(1))?,
            key: var("SECRET_KEY"),
            private: yes("ALLOW_PRIVATE"),
        })
    }
}

pub struct App {
    pub register: Register,
    pub config: Config,
    pub world: Arc<World>,
    offices: Mutex<HashMap<String, Arc<Office>>>,
    ready: Mutex<Option<Ready>>,
    pub limits: Limits,
}

/// A practice office that waits for its name.
struct Ready {
    office: Arc<Office>,
    key: String,
    /// The moment at which its visitor comes in.
    here: i64,
}

pub type Shared = Arc<App>;

const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// Letters that nobody can guess, five bits each.
#[must_use]
pub fn secret(long: usize) -> String {
    let mut rng = rand::rng();
    (0..long).map(|_| LETTERS[(rng.random::<u8>() & 31) as usize] as char).collect()
}

/// Letters in the name of an office's file.
pub const ID: usize = 7;
/// Dubai, for everybody who does not say where they are.
const EAST: i32 = 240;

impl App {
    /// Has to be called where tokio runs.
    pub fn new(config: Config) -> anyhow::Result<Shared> {
        let register = Register::open(&config.data.join("barid.db"))?;
        let cipher = Cipher::open(&config.data, config.key.as_deref())?;
        let world = Arc::new(World::new(cipher, config.private)?);
        let (offices, ready) = (Mutex::default(), Mutex::default());
        Ok(Arc::new(Self { register, config, world, offices, ready, limits: Limits::default() }))
    }

    /// Runs something that waits for the disk without holding up the others.
    pub async fn on_disk<T: Send + 'static>(
        self: &Arc<Self>,
        job: impl FnOnce(&Arc<Self>) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || job(&app)).await?
    }

    fn file(&self, id: &str) -> PathBuf {
        self.config.data.join("offices").join(format!("{id}.db"))
    }

    fn open(&self) -> MutexGuard<'_, HashMap<String, Arc<Office>>> {
        self.offices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn waiting(&self) -> MutexGuard<'_, Option<Ready>> {
        self.ready.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The office with this name, if there is one. Nothing but the letters above gets as far as the disk.
    pub fn office(&self, id: &str) -> Answer<Arc<Office>> {
        if id.len() != ID || !id.bytes().all(|c| LETTERS.contains(&c)) {
            return Err(Fault::stranger());
        }
        let mut all = self.open();
        if let Some(o) = all.get(id) {
            return Ok(o.clone());
        }
        let file = self.file(id);
        let known = self.register.with(|tx| {
            Ok(tx.query_row("SELECT 1 FROM offices WHERE id = ?1", [id], |_| Ok(())).optional()?.is_some())
        })?;
        if !known || !file.exists() {
            return Err(Fault::stranger());
        }
        let o = Arc::new(Office::open(&file, id, &self.world, None)?);
        all.insert(id.to_owned(), o.clone());
        Ok(o)
    }

    /// Real offices work all the time, also when nobody looks. So they are opened when the server starts.
    pub fn open_real(self: &Arc<Self>) -> Answer<()> {
        let ids: Vec<String> = self.register.with(|tx| {
            let mut q = tx.prepare("SELECT id FROM offices WHERE practice = 0")?;
            Ok(q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })?;
        for id in ids {
            if let Err(f) = self.office(&id) {
                tracing::error!("{id} does not open: {}", f.text);
            }
        }
        Ok(())
    }

    /// Ten to eleven today: orders are coming in, and the bills of the morning wait for their money.
    fn ten_to_eleven() -> i64 {
        let now = Wall::at(millis(), EAST);
        Wall { hour: 10, minute: 50, second: 0, ..now }.ms(EAST)
    }

    /// Makes up an office with two days of work behind it.
    fn make(&self) -> Answer<Ready> {
        let (id, here) = (secret(ID), Self::ten_to_eleven());
        let since = here - 2 * DAY - 4 * HOUR;
        let new = Settings { name: "Practice".into(), east: EAST, practice: true, since, keep: 30 };
        let clock = Clock { real: millis(), here: since, speed: 0 };
        let office = Office::open(&self.file(&id), &id, &self.world, Some((&new, clock)))?;
        let mine = id.clone();
        let key = office.write_now(move |desk| {
            desk.now = desk.memory.later(since);
            for (sample, name, _, plan) in SAMPLES {
                let flow = desk.add_flow(name, sample, &serde_json::from_str(plan)?)?;
                desk.publish(flow, "Barid")?;
            }
            // Yesterday the phone was dead for a while. What could not be sent then is still lying there.
            let bad = here - DAY + 4 * HOUR + 10 * MINUTE;
            for (at, what, event, data) in [
                (since + 5 * MINUTE, "order", "", "null"),
                (since + 20 * MINUTE, "lead", "", "null"),
                (bad, "mood", "phone", "\"down\""),
                (bad + 55 * MINUTE, "mood", "phone", "\"fine\""),
            ] {
                desk.tx.execute(
                    "INSERT INTO coming (at, what, event, data) VALUES (?1, ?2, ?3, ?4)",
                    (at, what, event, data),
                )?;
            }
            door::add(desk.tx, &mine, "This device", "owner")
        })?;
        live_through(&office, here)?;
        Ok(Ready { office: Arc::new(office), key, here })
    }

    /// Two days of work take a second or two to make up. So one office is always made before somebody asks for it.
    pub fn prepare(self: &Arc<Self>) -> Answer<()> {
        if self.waiting().as_ref().is_some_and(|r| r.here == Self::ten_to_eleven()) {
            return Ok(());
        }
        let made = self.make()?;
        *self.waiting() = Some(made);
        Ok(())
    }

    /// A new practice office. Gives the key of its first device, which is the owner's.
    pub fn found(&self, name: &str) -> Answer<(Arc<Office>, String)> {
        let name = tidy(name, 40);
        if name.chars().count() < 2 {
            return Err(Fault::wrong("What is your office called?"));
        }
        let count: i64 = self.register.with(|c| Ok(c.query_row("SELECT count(*) FROM offices", [], |r| r.get(0))?))?;
        if count >= self.config.most {
            let text = "All the space for new offices is taken at the moment. Please try again tomorrow.";
            return Err(Fault::conflict("full", text));
        }
        let waiting = self.waiting().take();
        let Ready { office, key, here } = match waiting.filter(|r| r.here == Self::ten_to_eleven()) {
            Some(r) => r,
            None => self.make()?,
        };
        let id = office.id().to_owned();
        self.register.with(|tx| {
            tx.execute(
                "INSERT INTO offices (id, name, since, seen, practice) VALUES (?1, ?2, ?3, ?3, 1)",
                (&id, &name, seconds()),
            )?;
            Ok(())
        })?;
        office.touch();
        office.write_now(move |desk| {
            let mut s = settings(desk.tx)?;
            s.name = name;
            put(desk.tx, "office", &s)?;
            let clock = desk.line.turn(|c| (c.here, c.speed) = (here, 60));
            put(desk.tx, "clock", &clock)?;
            desk.out.news.push(json!({ "what": "office" }));
            Ok(())
        })?;
        self.open().insert(id, office.clone());
        Ok((office, key))
    }

    /// Takes an office off the disk.
    pub fn close(&self, id: &str) -> Answer<()> {
        drop(self.open().remove(id));
        self.register.with(|tx| {
            let owner: Option<String> =
                tx.query_row("SELECT owner FROM offices WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
            tx.execute("DELETE FROM offices WHERE id = ?1", [id])?;
            if let Some(o) = owner {
                let last =
                    "DELETE FROM owners WHERE email = ?1 AND NOT EXISTS (SELECT 1 FROM offices WHERE owner = ?1)";
                tx.execute(last, [o])?;
            }
            Ok(())
        })?;
        self.erase(id);
        Ok(())
    }

    fn erase(&self, id: &str) {
        let file = self.file(id);
        for end in ["", "-wal", "-shm"] {
            let mut name = file.clone().into_os_string();
            name.push(end);
            match std::fs::remove_file(&name) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    // Its thread has not let go of it yet. The next sweep finds it.
                    tracing::debug!("{id} stays for now: {e}");
                }
                _ => {}
            }
        }
    }

    /// Closes the practice offices that nobody has used for a while, and throws away what nobody will come back for.
    pub fn sweep(self: &Arc<Self>) -> Answer<()> {
        let now = seconds();
        let mut idle = vec![];
        self.open().retain(|id, o| {
            let keep = o.line.idle() < 900 || Arc::strong_count(o) > 1 || !o.line.practice.load(Ordering::Relaxed);
            if !keep {
                idle.push((id.clone(), now - o.line.idle()));
            }
            keep
        });
        let old = self.register.with(|tx| {
            for (id, seen) in &idle {
                tx.execute("UPDATE offices SET seen = max(seen, ?2) WHERE id = ?1", (id, seen))?;
            }
            let mut q = tx.prepare("SELECT id FROM offices WHERE owner IS NULL AND practice = 1 AND seen < ?1")?;
            let ids = q.query_map([now - self.config.practice_days * 86_400], |r| r.get::<_, String>(0))?;
            Ok(ids.collect::<Result<Vec<_>, _>>()?)
        })?;
        for id in old {
            let open = self.open().contains_key(&id);
            if !open {
                self.close(&id)?;
            }
        }
        // Files without a line in the register are left over from an office that was closed while its thread still ran.
        let mut known: Vec<String> = self.register.with(|c| {
            let mut q = c.prepare("SELECT id FROM offices")?;
            Ok(q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })?;
        known.extend(self.waiting().as_ref().map(|r| r.office.id().to_owned()));
        for entry in std::fs::read_dir(self.config.data.join("offices")).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.split('.').next().unwrap_or_default().to_owned();
            let fresh =
                entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < 60));
            if name.ends_with(".db") && !known.contains(&id) && !fresh {
                self.erase(&id);
            }
        }
        Ok(())
    }

    fn tidy_up(self: &Arc<Self>) -> Answer<()> {
        let all: Vec<Arc<Office>> = self.open().values().cloned().collect();
        for o in all {
            while o.write_now(|desk| desk.tidy_up())? >= 2_000 {}
        }
        Ok(())
    }
}

/// Sees to it that an office waits for whoever comes next, and that the old ones are put away.
pub async fn look_after(app: Shared) {
    let mut look = tokio::time::interval(Duration::from_secs(3));
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut turn = 0u32;
    loop {
        look.tick().await;
        turn = turn.wrapping_add(1);
        let done = app.on_disk(move |app| {
            app.prepare()?;
            if turn.is_multiple_of(40) {
                app.sweep()?;
            }
            if turn.is_multiple_of(600) {
                app.tidy_up()?;
            }
            Ok(())
        });
        if let Err(why) = done.await {
            tracing::error!("the house is not in order: {}", why.text);
        }
    }
}

/// The address of whoever asks. Behind a proxy the last entry is the one that the proxy has written.
pub fn address(app: &App, headers: &HeaderMap, peer: SocketAddr) -> String {
    let said = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next());
    match said.map(str::trim).filter(|s| app.config.proxy && !s.is_empty()) {
        Some(ip) => ip.to_owned(),
        None => peer.ip().to_string(),
    }
}

/// Text from outside: no line breaks, no double spaces, not longer than this.
#[must_use]
pub fn tidy(text: &str, most: usize) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>();
    words.join(" ").chars().take(most).collect::<String>().trim().to_owned()
}

/// Buckets that fill up again, one for everybody who asks for something.
#[derive(Default)]
pub struct Limits(Mutex<HashMap<String, (f64, Instant)>>);

impl Limits {
    pub fn take(&self, who: String, burst: f64, seconds_each: f64) -> Answer<()> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if all.len() > 20_000 {
            all.retain(|_, (_, at)| now.duration_since(*at).as_secs() < 3_600);
        }
        let (left, at) = all.entry(who).or_insert((burst, now));
        *left = (*left + now.duration_since(*at).as_secs_f64() / seconds_each).min(burst);
        *at = now;
        if *left < 1.0 {
            let text = "That was a lot at once. Please wait a moment.";
            return Err(Fault::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "slowly", text));
        }
        *left -= 1.0;
        Ok(())
    }
}
