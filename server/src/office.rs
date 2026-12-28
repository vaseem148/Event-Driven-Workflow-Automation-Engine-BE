//! One office: its file, the one thread that writes in it, and its clock.
//!
//! Everything that changes goes through that thread, one thing after the other. So nothing has to be locked, and whatever
//! has come in while the disk was busy is written down together: a hundred orders cost the disk as much as one.

use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicI64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use barid_engine::run::{self, Ear, Id, Reply};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use crate::{
    app::millis,
    fault::{Answer, Fault},
    out::World,
    runs::Memory,
    store::{OFFICE, Readers, writer},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub name: String,
    /// Minutes east of Greenwich.
    pub east: i32,
    /// Made-up customers, a made-up town, and a clock that can run faster.
    pub practice: bool,
    pub since: i64,
    /// Days until a run that has ended is forgotten.
    pub keep: i64,
}

/// The time in an office. In a practice office it can run faster, or stand still while nobody looks.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Clock {
    /// Milliseconds on the server's clock, when it was `here` in the office.
    pub real: i64,
    pub here: i64,
    pub speed: i64,
}

impl Clock {
    #[must_use]
    pub const fn at(&self, real: i64) -> i64 {
        self.here + (real - self.real) * self.speed
    }
}

/// Seconds without anybody, until a practice office goes to sleep.
const ALONE: i64 = 60;

/// What the thread and everybody else can see.
pub struct Line {
    pub id: String,
    clock: Mutex<Clock>,
    pub practice: AtomicBool,
    asleep: AtomicBool,
    /// When somebody last asked for something, in real milliseconds.
    seen: AtomicI64,
    pub news: broadcast::Sender<Arc<str>>,
}

impl Line {
    pub fn clock(&self) -> Clock {
        *self.clock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn now(&self) -> i64 {
        let c = self.clock();
        if self.asleep.load(Ordering::Relaxed) { c.here } else { c.at(millis()) }
    }

    /// Changes the clock from this moment on.
    pub fn turn(&self, change: impl FnOnce(&mut Clock)) -> Clock {
        let mut c = self.clock.lock().unwrap_or_else(PoisonError::into_inner);
        let real = millis();
        let here = if self.asleep.load(Ordering::Relaxed) { c.here } else { c.at(real) };
        *c = Clock { real, here, speed: c.speed };
        change(&mut c);
        *c
    }

    /// Real time until it is that late here. Nothing, if that never comes.
    fn until(&self, at: i64) -> Option<Duration> {
        let c = self.clock();
        let left = (at - c.at(millis())).max(0);
        if self.asleep.load(Ordering::Relaxed) || (left > 0 && c.speed <= 0) {
            return None;
        }
        Some(Duration::from_millis(u64::try_from((left + c.speed - 1) / c.speed.max(1)).unwrap_or(0)))
    }

    #[must_use]
    pub fn idle(&self) -> i64 {
        (millis() - self.seen.load(Ordering::Relaxed)) / 1000
    }

    pub fn tell(&self, news: &Value) {
        // Nobody may be listening.
        if self.news.receiver_count() > 0 {
            let _ = self.news.send(news.to_string().into());
        }
    }
}

type Finish = Box<dyn FnOnce(bool) + Send>;
/// Says whether it went well, and what to tell whoever waits, once everything is on the disk.
pub type Job = Box<dyn FnOnce(&mut Desk) -> (bool, Finish) + Send>;

pub struct Office {
    pub line: Arc<Line>,
    readers: Readers,
    jobs: Arc<Sender<Job>>,
}

pub fn get<T: DeserializeOwned>(c: &Connection, name: &str) -> Answer<Option<T>> {
    let text: Option<String> =
        c.prepare_cached("SELECT value FROM settings WHERE name = ?1")?.query_row([name], |r| r.get(0)).optional()?;
    Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
}

pub fn put<T: Serialize>(c: &Connection, name: &str, value: &T) -> Answer<()> {
    c.prepare_cached("INSERT INTO settings (name, value) VALUES (?1, ?2) ON CONFLICT DO UPDATE SET value = ?2")?
        .execute((name, serde_json::to_string(value)?))?;
    Ok(())
}

pub fn settings(c: &Connection) -> Answer<Settings> {
    get(c, "office")?.ok_or_else(|| anyhow::anyhow!("this file is no office").into())
}

impl Office {
    /// Opens the file. With settings it is a new one.
    pub fn open(path: &Path, id: &str, world: &Arc<World>, new: Option<(&Settings, Clock)>) -> anyhow::Result<Self> {
        let c = writer(path, OFFICE)?;
        let plain = |f: Fault| anyhow::anyhow!(f.text);
        if let Some((settings, clock)) = new {
            put(&c, "office", settings).map_err(plain)?;
            put(&c, "clock", &clock).map_err(plain)?;
        }
        let is = settings(&c).map_err(plain)?;
        let kept: Option<Clock> = get(&c, "clock").map_err(plain)?;
        let clock = match kept {
            // Time stood still in a practice office while the server was away.
            Some(k) if is.practice => {
                let last: Option<i64> = c.query_row("SELECT max(changed) FROM runs", [], |r| r.get(0))?;
                Clock { real: millis(), here: k.here.max(last.unwrap_or(0)), ..k }
            }
            _ => Clock { real: 0, here: 0, speed: 1 },
        };
        let line = Arc::new(Line {
            id: id.to_owned(),
            clock: Mutex::new(clock),
            practice: AtomicBool::new(is.practice),
            asleep: AtomicBool::new(false),
            seen: AtomicI64::new(millis()),
            news: broadcast::channel(256).0,
        });
        let readers = Readers::open(path)?;
        let (jobs, todo) = channel();
        let jobs = Arc::new(jobs);
        let mut thread = Thread {
            c,
            memory: Memory::new(is.east),
            line: line.clone(),
            world: world.clone(),
            back: Arc::downgrade(&jobs),
            queue: VecDeque::new(),
        };
        std::thread::Builder::new().name(format!("office {id}")).spawn(move || thread.work(&todo))?;
        Ok(Self { line, readers, jobs })
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.line.id
    }

    #[must_use]
    pub fn now(&self) -> i64 {
        self.line.now()
    }

    fn give<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Desk) -> Answer<T> + Send + 'static,
    ) -> Answer<oneshot::Receiver<Answer<T>>> {
        let (send, receive) = oneshot::channel();
        let job: Job = Box::new(move |desk| {
            let out = job(desk).and_then(|v| desk.deliver().map(|()| v));
            let good = out.is_ok();
            let finish = move |written: bool| {
                let lost = || anyhow::anyhow!("the disk did not take it").into();
                let _ = send.send(if good && !written { Err(lost()) } else { out });
            };
            (good, Box::new(finish))
        });
        self.jobs.send(job).map_err(|_| anyhow::anyhow!("this office is closed"))?;
        Ok(receive)
    }

    /// Changes something, all of it or nothing. The answer comes when it is on the disk.
    pub async fn write<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Desk) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        self.give(job)?.await?
    }

    /// The same for threads that may wait.
    pub fn write_now<T: Send + 'static>(&self, job: impl FnOnce(&mut Desk) -> Answer<T> + Send + 'static) -> Answer<T> {
        self.give(job)?.blocking_recv()?
    }

    pub async fn read<T: Send + 'static>(
        self: &Arc<Self>,
        job: impl FnOnce(&Connection) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        let office = self.clone();
        tokio::task::spawn_blocking(move || office.readers.read(job)).await?
    }

    pub fn read_now<T>(&self, job: impl FnOnce(&Connection) -> Answer<T>) -> Answer<T> {
        self.readers.read(job)
    }

    /// Somebody is looking.
    pub fn touch(&self) {
        self.line.seen.store(millis(), Ordering::Relaxed);
        if self.line.asleep.swap(false, Ordering::Relaxed) {
            self.line.clock.lock().unwrap_or_else(PoisonError::into_inner).real = millis();
            // The thread may be waiting for a time that comes sooner now.
            let _ = self.jobs.send(Box::new(|_| (true, Box::new(|_| {}))));
        }
    }
}

/// A request that goes out into the world after everything is written down.
pub struct Call {
    pub run: i64,
    pub job: run::Job,
}

/// An event on its way to those who wait for it.
pub struct Posted {
    pub ear: Ear,
    pub data: Value,
    /// How many runs have led to it, one starting the next.
    pub deep: u32,
}

/// An answer of the practice town.
pub struct Said {
    pub run: i64,
    pub token: Id,
    pub call: u32,
    pub reply: Reply,
}

/// What follows from a job, but only if it goes well.
#[derive(Default)]
pub struct Effects {
    pub calls: Vec<Call>,
    pub said: Vec<(i64, Said)>,
    pub news: Vec<Value>,
    pub passed: BTreeMap<(i64, String, String), i64>,
}

/// What a job can use while it is being done.
pub struct Desk<'a> {
    pub tx: &'a Connection,
    pub now: i64,
    pub line: &'a Arc<Line>,
    pub world: &'a Arc<World>,
    pub memory: &'a mut Memory,
    pub out: Effects,
    pub todo: VecDeque<Posted>,
    /// Events that had come before somebody began to wait for them.
    pub early: VecDeque<(i64, Id, Ear, Value)>,
    pub touched: Vec<i64>,
}

struct Thread {
    c: Connection,
    memory: Memory,
    line: Arc<Line>,
    world: Arc<World>,
    back: Weak<Sender<Job>>,
    /// Jobs that have been taken in and not been done yet.
    queue: VecDeque<Job>,
}

/// Requests that were on their way when the lights went out are sent again.
fn again() -> Job {
    Box::new(|desk| {
        let done = desk.resend();
        if let Err(f) = &done {
            tracing::error!("cannot send again: {}", f.text);
        }
        (done.is_ok(), Box::new(|_| {}))
    })
}

impl Thread {
    fn work(&mut self, jobs: &Receiver<Job>) {
        self.queue.push_back(again());
        loop {
            let next = self.soonest();
            let mut wait = next.and_then(|at| self.line.until(at)).unwrap_or(Duration::MAX).min(Duration::from_secs(5));
            if !self.queue.is_empty() {
                wait = Duration::ZERO;
            }
            match jobs.recv_timeout(wait) {
                Ok(job) => self.queue.push_back(job),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return self.stop(),
            }
            if !self.queue.is_empty() || next.is_some_and(|at| self.line.until(at).is_some_and(|d| d.is_zero())) {
                self.batch(jobs);
            } else {
                self.rest();
            }
        }
    }

    /// Time does not go on in a practice office that nobody looks at.
    fn rest(&mut self) {
        let line = &self.line;
        if line.practice.load(Ordering::Relaxed) && line.idle() > ALONE && !line.asleep.load(Ordering::Relaxed) {
            line.turn(|_| {});
            line.asleep.store(true, Ordering::Relaxed);
            self.stop();
        }
    }

    fn stop(&self) {
        if self.line.practice.load(Ordering::Relaxed)
            && let Err(f) = put(&self.c, "clock", &self.line.turn(|_| {}))
        {
            tracing::error!("{} does not remember its time: {}", self.line.id, f.text);
        }
    }

    fn soonest(&self) -> Option<i64> {
        let first = |sql: &str| -> Option<i64> {
            let mut q = self.c.prepare_cached(sql).ok()?;
            q.query_row([], |r| r.get(0)).ok()?
        };
        let tokens = first("SELECT min(wake) FROM tokens WHERE wake IS NOT NULL");
        let coming = first("SELECT min(at) FROM coming");
        [tokens, coming, self.memory.next_answer()].into_iter().flatten().min()
    }

    /// Does everything that waits, writes it down in one go, and only then tells anybody.
    fn batch(&mut self, jobs: &Receiver<Job>) {
        let mut finish: Vec<Finish> = vec![];
        let mut all = Effects::default();
        let done = self.fill(jobs, &mut finish, &mut all);
        if let Err(f) = &done {
            tracing::error!("{}: nothing of this was written down: {}", self.line.id, f.text);
            self.memory.lost();
        }
        let written = done.is_ok();
        finish.into_iter().for_each(|f| f(written));
        if !written {
            // Without this a full disk would be asked a thousand times a second.
            std::thread::sleep(Duration::from_millis(200));
            self.queue.push_front(again());
            return;
        }
        if !all.news.is_empty() {
            self.line.tell(&json!({ "now": self.line.now(), "all": all.news }));
        }
        if let Some(back) = self.back.upgrade().filter(|_| !all.calls.is_empty()) {
            all.calls.into_iter().for_each(|c| self.world.send(c, back.clone()));
        }
    }

    fn fill(&mut self, jobs: &Receiver<Job>, finish: &mut Vec<Finish>, all: &mut Effects) -> Answer<()> {
        let Self { c, memory, line, world, queue, .. } = self;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let start = Instant::now();
        let mut one = |now: i64, memory: &mut Memory, job: &mut dyn FnMut(&mut Desk) -> Answer<bool>| -> Answer<bool> {
            tx.prepare_cached("SAVEPOINT one")?.execute([])?;
            let mut desk = Desk {
                tx: &tx,
                now: memory.later(now),
                line,
                world,
                memory,
                out: Effects::default(),
                todo: VecDeque::new(),
                early: VecDeque::new(),
                touched: vec![],
            };
            let good = job(&mut desk)?;
            let Desk { out, touched, memory, .. } = desk;
            if good {
                all.calls.extend(out.calls);
                out.said.into_iter().for_each(|(at, said)| memory.answer_at(at, said));
                all.news.extend(out.news);
                for (k, n) in out.passed {
                    *all.passed.entry(k).or_default() += n;
                }
            } else {
                tx.prepare_cached("ROLLBACK TO one")?.execute([])?;
                memory.forget(&touched);
            }
            tx.prepare_cached("RELEASE one")?.execute([])?;
            Ok(good)
        };
        loop {
            // In practice everything happens at the time for which it was planned, so nothing new may start before
            // what is due is done. In a real office late is late, and nobody at the door has to wait for it.
            let practice = line.practice.load(Ordering::Relaxed);
            let now = line.now();
            let mut due = None;
            if practice || finish.len() >= 500 || start.elapsed() > Duration::from_millis(12) {
                due = crate::runs::first_due(&tx, memory)?.filter(|d| d.at <= now);
            }
            if due.is_none()
                && finish.len() < 500
                && let Some(job) = queue.pop_front().or_else(|| jobs.try_recv().ok())
            {
                let mut job = Some(job);
                one(now, memory, &mut |desk| {
                    let Some(job) = job.take() else { return Ok(false) };
                    let (good, f) = job(desk);
                    finish.push(f);
                    Ok(good)
                })?;
                continue;
            }
            if due.is_none() && !practice {
                due = crate::runs::first_due(&tx, memory)?.filter(|d| d.at <= now);
            }
            let Some(due) = due.filter(|_| start.elapsed() < Duration::from_millis(40)) else { break };
            let good = one(if practice { due.at } else { now }, memory, &mut |desk| {
                let done = desk.due(&due).and_then(|()| desk.deliver());
                if let Err(f) = &done {
                    tracing::error!("{}: {due:?} went wrong: {}", desk.line.id, f.text);
                }
                Ok(done.is_ok())
            })?;
            if !good {
                crate::runs::put_off(&tx, &due)?;
            }
        }
        crate::runs::count(&tx, &all.passed)?;
        tx.commit()?;
        Ok(())
    }
}

/// Lets a new practice office live through its first days, as fast as it can.
pub fn live_through(office: &Office, until: i64) -> Answer<()> {
    office.write_now(move |desk| {
        while let Some(due) = crate::runs::first_due(desk.tx, desk.memory)?.filter(|d| d.at <= until) {
            desk.now = desk.memory.later(due.at);
            desk.due(&due)?;
            desk.deliver()?;
            for (at, said) in std::mem::take(&mut desk.out.said) {
                desk.memory.answer_at(at, said);
            }
        }
        desk.out.news.clear();
        crate::runs::count(desk.tx, &std::mem::take(&mut desk.out.passed))?;
        desk.now = until;
        Ok(())
    })
}
