//! Runs: what happens to a capsule between the engine, which only says what comes next, and the disk.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{get, post},
};
use barid_engine::{
    plan::{Graph, Plan, Station},
    run::{ANSWER, Doing, Ear, Fact, Id, Job, Mover, Outside, Question, Reply, Run, Status},
    time,
    words::fits,
};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    app::secret,
    door::{Pass, Role},
    fault::{Answer, Fault},
    office::{Call, Desk, Posted, Said},
    town,
};

/// A run in memory. It can always be read from its journal again.
struct Open {
    run: Run,
    flow: i64,
    version: i64,
    graph: Arc<Graph>,
    name: String,
    deep: u32,
    begun: i64,
    seq: i64,
    status: Status,
    /// The capsules as they are on the disk.
    kept: BTreeMap<Id, (String, Doing)>,
    used: u64,
}

pub struct Memory {
    pub east: i32,
    graphs: HashMap<i64, Arc<Graph>>,
    runs: HashMap<i64, Open>,
    said: BTreeMap<(i64, u64), Said>,
    count: u64,
    last: i64,
}

/// Runs that are kept ready.
const RUNS: usize = 4_000;
/// How often events may start runs that send events, before somebody has to say stop.
const DEEP: u32 = 25;

impl Memory {
    #[must_use]
    pub fn new(east: i32) -> Self {
        Self { east, graphs: HashMap::new(), runs: HashMap::new(), said: BTreeMap::new(), count: 0, last: i64::MIN }
    }

    /// Time never goes back, whatever the clock on the wall does.
    pub fn later(&mut self, now: i64) -> i64 {
        self.last = self.last.max(now);
        self.last
    }

    #[must_use]
    pub fn next_answer(&self) -> Option<i64> {
        self.said.keys().next().map(|k| k.0)
    }

    pub fn answer_at(&mut self, at: i64, said: Said) {
        self.count += 1;
        self.said.insert((at, self.count), said);
    }

    pub fn forget(&mut self, runs: &[i64]) {
        runs.iter().for_each(|r| drop(self.runs.remove(r)));
    }

    pub fn forget_all(&mut self) {
        self.runs.clear();
        self.graphs.clear();
    }

    /// Nothing of the last moment has reached the disk, so nothing in here can be trusted.
    pub fn lost(&mut self) {
        self.forget_all();
        self.said.clear();
    }

    /// For an office that was practice until now: its time may have been far ahead.
    pub fn start_again(&mut self) {
        *self = Self::new(self.east);
    }

    fn keep(&mut self, id: i64, mut open: Open) {
        self.count += 1;
        open.used = self.count;
        self.runs.insert(id, open);
        if self.runs.len() > RUNS {
            let mut used: Vec<u64> = self.runs.values().map(|o| o.used).collect();
            let (_, middle, _) = used.select_nth_unstable(RUNS / 2);
            let middle = *middle;
            self.runs.retain(|_, o| o.used > middle);
        }
    }
}

// ---- what happens by itself -------------------------------------------------------------------------------------------

#[derive(Debug)]
pub struct Due {
    pub at: i64,
    pub what: What,
}

#[derive(Debug)]
pub enum What {
    Wake { run: i64, token: Id },
    Coming { id: i64, what: String, event: String, about: String, data: String },
    Said(u64),
}

/// What comes next, if it is only the time that is missing.
pub fn first_due(c: &Connection, memory: &Memory) -> Answer<Option<Due>> {
    let wake: Option<Due> = c
        .prepare_cached("SELECT wake, run, token FROM tokens WHERE wake IS NOT NULL ORDER BY wake LIMIT 1")?
        .query_row([], |r| Ok(Due { at: r.get(0)?, what: What::Wake { run: r.get(1)?, token: r.get(2)? } }))
        .optional()?;
    let coming: Option<Due> = c
        .prepare_cached("SELECT at, id, what, event, about, data FROM coming ORDER BY at, id LIMIT 1")?
        .query_row([], |r| {
            let what =
                What::Coming { id: r.get(1)?, what: r.get(2)?, event: r.get(3)?, about: r.get(4)?, data: r.get(5)? };
            Ok(Due { at: r.get(0)?, what })
        })
        .optional()?;
    let said = memory.said.keys().next().map(|(at, n)| Due { at: *at, what: What::Said(*n) });
    Ok([said, wake, coming].into_iter().flatten().min_by_key(|d| d.at))
}

/// Something that goes wrong must not be tried again at once, and not stand in the way of the others.
pub fn put_off(c: &Connection, due: &Due) -> Answer<()> {
    let at = due.at + time::MINUTE;
    match &due.what {
        What::Wake { run, token } => {
            c.execute("UPDATE tokens SET wake = ?3 WHERE run = ?1 AND token = ?2", (run, token, at))?;
        }
        What::Coming { id, .. } => {
            c.execute("UPDATE coming SET at = ?2 WHERE id = ?1", (id, at))?;
        }
        What::Said(_) => {}
    }
    Ok(())
}

pub fn count(c: &Connection, passed: &BTreeMap<(i64, String, String), i64>) -> Answer<()> {
    let mut q = c.prepare_cached(
        "INSERT INTO passed (flow, station, out, many) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM flows WHERE id = ?1)
         ON CONFLICT DO UPDATE SET many = many + ?4",
    )?;
    for ((flow, station, out), n) in passed {
        q.execute((flow, station, out, n))?;
    }
    Ok(())
}

// ---- what a mover wants from the world --------------------------------------------------------------------------------

struct Hands<'a> {
    tx: &'a Connection,
    now: i64,
    flow: i64,
    run: i64,
    office: &'a str,
    practice: bool,
    facts: Vec<Fact>,
    jobs: Vec<Job>,
    posts: Vec<(Ear, Value)>,
    asked: Vec<String>,
    broke: Option<Fault>,
}

impl Hands<'_> {
    fn pass(&self, station: &str, by: &str, many: u32, per: i64) -> Answer<i64> {
        let c = self.tx;
        let before: Option<i64> = c
            .prepare_cached(
                "SELECT at FROM gates WHERE flow = ?1 AND station = ?2 AND about = ?3 ORDER BY at DESC LIMIT 1 OFFSET ?4",
            )?
            .query_row((self.flow, station, by, many - 1), |r| r.get(0))
            .optional()?;
        let at = before.map_or(self.now, |b| self.now.max(b + per));
        c.prepare_cached("INSERT INTO gates (flow, station, about, at) VALUES (?1, ?2, ?3, ?4)")?
            .execute((self.flow, station, by, at))?;
        Ok(at)
    }

    fn ask(&self, token: Id, q: &Question) -> Answer<String> {
        let code = format!("{}{}", self.office, secret(16));
        self.tx.execute(
            "INSERT INTO questions (code, run, token, title, text, yes, no, asked, until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            (&code, self.run, token, &q.title, &q.text, &q.yes, &q.no, self.now, q.until),
        )?;
        if self.practice {
            let at = self.now + barid_engine::town::manager(&code).0;
            self.tx.execute("INSERT INTO coming (at, what, about) VALUES (?1, 'manager', ?2)", (at, &code))?;
        }
        Ok(code)
    }
}

impl Outside for Hands<'_> {
    fn note(&mut self, fact: &Fact) {
        self.facts.push(fact.clone());
    }
    fn call(&mut self, job: Job) {
        self.jobs.push(job);
    }
    fn gate(&mut self, station: &str, by: &str, many: u32, per: i64) -> i64 {
        self.pass(station, by, many, per).unwrap_or_else(|f| {
            self.broke = Some(f);
            self.now
        })
    }
    fn post(&mut self, ear: Ear, data: Value) {
        self.posts.push((ear, data));
    }
    fn person(&mut self, token: Id, question: Question) -> String {
        match self.ask(token, &question) {
            Ok(code) => {
                self.asked.push(code.clone());
                code
            }
            Err(f) => {
                self.broke = Some(f);
                String::new()
            }
        }
    }
}

/// What a run is called in a list: the number of the order and the name of whoever has sent it.
fn title(data: &Value) -> String {
    let text = |k: &str| {
        let t = match data.get(k)? {
            Value::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
            Value::Number(n) => n.to_string(),
            _ => return None,
        };
        (!t.is_empty()).then(|| t.chars().take(60).collect::<String>())
    };
    let first = |all: &[&str]| all.iter().find_map(|k| text(k));
    let parts = [first(&["number", "id", "key", "code"]), first(&["name", "title", "subject", "email", "phone"])];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

const fn doing(d: &Doing) -> &'static str {
    match d {
        Doing::Ready => "ready",
        Doing::Calling(_) => "calling",
        Doing::Retry(_) => "retry",
        Doing::Asleep { .. } => "asleep",
        Doing::Held(_) => "held",
        Doing::Parked => "parked",
        Doing::Dead(_) => "dead",
    }
}

/// A fact without the things that only matter to those who look closer.
fn short(fact: &Fact) -> Value {
    let mut v = serde_json::to_value(fact).unwrap_or_default();
    if let Value::Object(o) = &mut v {
        for k in ["value", "data", "run", "key"] {
            o.remove(k);
        }
        if let Some(Value::Array(items)) = o.remove("items") {
            o.insert("many".into(), items.len().into());
        }
    }
    v
}

impl Desk<'_> {
    pub fn graph(&mut self, version: i64) -> Answer<Arc<Graph>> {
        if let Some(g) = self.memory.graphs.get(&version) {
            return Ok(g.clone());
        }
        let plan: String = self.tx.query_row("SELECT plan FROM versions WHERE id = ?1", [version], |r| r.get(0))?;
        let g = Arc::new(serde_json::from_str::<Plan>(&plan)?.build().0);
        self.memory.graphs.insert(version, g.clone());
        Ok(g)
    }

    fn load(&mut self, id: i64) -> Answer<Open> {
        let row = self
            .tx
            .prepare_cached("SELECT flow, version, deep, begun FROM runs WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        let (flow, version, deep, begun) = row.ok_or_else(|| Fault::gone("This run is not here any more."))?;
        let mut run = Run::default();
        let mut q = self.tx.prepare_cached("SELECT at, fact FROM journal WHERE run = ?1 ORDER BY seq")?;
        let mut rows = q.query([id])?;
        let mut seq = 0;
        while let Some(r) = rows.next()? {
            run.apply(r.get(0)?, &serde_json::from_str(r.get_ref(1)?.as_str()?)?);
            seq += 1;
        }
        let kept = run.tokens.iter().map(|(id, t)| (*id, (t.at.clone(), t.doing.clone()))).collect();
        let status = run.status();
        let (graph, name) = (self.graph(version)?, format!("{}-{id}", self.line.id));
        Ok(Open { run, flow, version, graph, name, deep, begun, seq, status, kept, used: 0 })
    }

    /// Lets the engine do something with a run, and writes down what has come of it.
    fn step(&mut self, id: i64, what: impl FnOnce(&mut Mover<Hands>)) -> Answer<()> {
        let mut open = match self.memory.runs.remove(&id) {
            Some(o) => o,
            None => self.load(id)?,
        };
        self.touched.push(id);
        let line = self.line.clone();
        let mut hands = Hands {
            tx: self.tx,
            now: self.now,
            flow: open.flow,
            run: id,
            office: &line.id,
            practice: line.practice.load(std::sync::atomic::Ordering::Relaxed),
            facts: vec![],
            jobs: vec![],
            posts: vec![],
            asked: vec![],
            broke: None,
        };
        let (graph, east) = (open.graph.clone(), self.memory.east);
        what(&mut Mover { graph: &graph, run: &mut open.run, name: &open.name, now: self.now, east, out: &mut hands });
        let Hands { facts, jobs, posts, broke, asked, .. } = hands;
        if let Some(f) = broke {
            return Err(f);
        }
        self.write(id, &mut open, &facts)?;
        if !asked.is_empty() {
            self.out.news.push(json!({ "what": "question" }));
        }
        for job in jobs {
            self.send(id, job)?;
        }
        let deep = open.deep + 1;
        self.todo.extend(posts.into_iter().map(|(ear, data)| Posted { ear, data, deep }));
        self.memory.keep(id, open);
        Ok(())
    }

    fn write(&mut self, id: i64, open: &mut Open, facts: &[Fact]) -> Answer<()> {
        let (tx, now, flow) = (self.tx, self.now, open.flow);
        {
            let mut q = tx.prepare_cached("INSERT INTO journal (run, seq, at, fact) VALUES (?1, ?2, ?3, ?4)")?;
            for f in facts {
                open.seq += 1;
                q.execute((id, open.seq, now, serde_json::to_string(f)?))?;
            }
        }
        for f in facts {
            let (at, out) = match f {
                Fact::Passed { at, out, .. } => (at, out.as_str()),
                Fact::Shared { at, .. } => (at, "item"),
                _ => continue,
            };
            *self.out.passed.entry((flow, at.clone(), out.to_owned())).or_default() += 1;
        }
        self.places(id, open)?;
        let status = open.run.status();
        if status != open.status || open.seq == facts.len() as i64 {
            open.status = status;
            tx.prepare_cached("UPDATE runs SET status = ?2, changed = ?3 WHERE id = ?1")?.execute((
                id,
                status.name(),
                now,
            ))?;
        }
        let all: Vec<Value> = facts.iter().map(short).collect();
        self.out.news.push(json!({ "what": "run", "run": id, "flow": flow, "status": status.name(), "facts": all }));
        Ok(())
    }

    /// Brings the table of the capsules up to date. Only what has changed is written.
    fn places(&mut self, id: i64, open: &mut Open) -> Answer<()> {
        let tx = self.tx;
        let tokens = &open.run.tokens;
        let gone: Vec<Id> = open.kept.keys().filter(|k| !tokens.contains_key(k)).copied().collect();
        for token in gone {
            open.kept.remove(&token);
            tx.prepare_cached("DELETE FROM tokens WHERE run = ?1 AND token = ?2")?.execute((id, token))?;
        }
        for (token, t) in tokens {
            if open.kept.get(token).is_some_and(|k| k.0 == t.at && k.1 == t.doing) {
                continue;
            }
            let (wake, ear, why) = match &t.doing {
                Doing::Retry(at) => (Some(*at), None, None),
                Doing::Asleep { until, ear, .. } => (Some(*until), ear.as_ref(), None),
                Doing::Dead(why) => (None, None, Some(why)),
                _ => (None, None, None),
            };
            tx.prepare_cached(
                "INSERT OR REPLACE INTO tokens (run, token, flow, station, doing, since, wake, event, about, why)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?
            .execute((
                id,
                token,
                open.flow,
                &t.at,
                doing(&t.doing),
                t.since,
                wake,
                ear.map(|e| &e.event),
                ear.map(|e| &e.about),
                why,
            ))?;
            open.kept.insert(*token, (t.at.clone(), t.doing.clone()));
            // The parcel may have been faster than us.
            if let Some(ear) = ear.filter(|e| e.event != ANSWER) {
                let early = tx
                    .prepare_cached(
                        "SELECT id, data FROM events WHERE event = ?1 AND about = ?2 AND at >= ?3
                         AND id NOT IN (SELECT event FROM heard WHERE run = ?4) ORDER BY id LIMIT 1",
                    )?
                    .query_row((&ear.event, &ear.about, open.begun, id), |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
                    .optional()?;
                if let Some((event, data)) = early {
                    let event: i64 = event;
                    tx.execute("INSERT INTO heard (run, event) VALUES (?1, ?2)", (id, event))?;
                    let said = (id, *token, ear.clone(), serde_json::from_str(&data)?);
                    self.early.push_back(said);
                }
            }
        }
        Ok(())
    }

    /// A capsule comes in at one of the starts.
    pub fn begin(&mut self, flow: i64, station: &str, data: Value, name: &str, deep: u32) -> Answer<i64> {
        if !fits(&data) {
            return Err(Fault::wrong("This is too big, or nested too deeply."));
        }
        let row: Option<(i64, String)> = self
            .tx
            .prepare_cached("SELECT version, name FROM flows WHERE id = ?1 AND version IS NOT NULL")?
            .query_row([flow], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (version, workflow) =
            row.ok_or_else(|| Fault::conflict("draft", "This workflow has not been published yet."))?;
        let graph = self.graph(version)?;
        if !graph.stops.contains_key(station) {
            return Err(Fault::gone("This start is not in the published workflow."));
        }
        let title = if name.is_empty() { title(&data) } else { name.to_owned() };
        self.tx
            .prepare_cached(
                "INSERT INTO runs (flow, version, begun, changed, status, title, deep) VALUES (?1, ?2, ?3, ?3, 'moving', ?4, ?5)",
            )?
            .execute((flow, version, self.now, &title, deep))?;
        let id = self.tx.last_insert_rowid();
        let started = time::iso(self.now, self.memory.east);
        let about = json!({ "number": id, "started": started, "workflow": workflow });
        let open = Open {
            run: Run::default(),
            flow,
            version,
            graph,
            name: format!("{}-{id}", self.line.id),
            deep,
            begun: self.now,
            seq: 0,
            status: Status::Moving,
            kept: BTreeMap::new(),
            used: 0,
        };
        self.memory.runs.insert(id, open);
        self.step(id, |m| m.begin(station, data, about))?;
        Ok(id)
    }

    /// An event for everybody who waits for it, and for the workflows that begin with it.
    pub fn post(&mut self, ear: Ear, data: Value, deep: u32) {
        self.todo.push_back(Posted { ear, data, deep });
    }

    /// Brings the events of a job to those who wait for them, and what comes of that, until it is quiet.
    pub fn deliver(&mut self) -> Answer<()> {
        for _ in 0..10_000 {
            if let Some((run, token, ear, data)) = self.early.pop_front() {
                self.step(run, |m| m.hear(token, &ear, data))?;
            } else if let Some(p) = self.todo.pop_front() {
                self.bring(p)?;
            } else {
                return Ok(());
            }
        }
        Err(Fault::conflict("circle", "These events go round in a circle."))
    }

    fn bring(&mut self, p: Posted) -> Answer<()> {
        let waiting: Vec<(i64, Id)> = self
            .tx
            .prepare_cached("SELECT run, token FROM tokens WHERE event = ?1 AND about = ?2")?
            .query_map((&p.ear.event, &p.ear.about), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let answer = p.ear.event == ANSWER;
        let mut event = 0;
        let begins: Vec<(i64, String)> = if answer || p.deep > DEEP {
            vec![]
        } else {
            self.tx
                .prepare_cached(
                    "SELECT e.flow, e.station FROM ears e JOIN flows f ON f.id = e.flow WHERE e.event = ?1 AND f.live = 1",
                )?
                .query_map([&p.ear.event], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        if !answer {
            let heard = waiting.len() + begins.len();
            let text = serde_json::to_string(&p.data)?;
            self.tx
                .prepare_cached("INSERT INTO events (at, event, about, data, heard) VALUES (?1, ?2, ?3, ?4, ?5)")?
                .execute((self.now, &p.ear.event, &p.ear.about, text, heard))?;
            event = self.tx.last_insert_rowid();
        }
        for (run, token) in waiting {
            if !answer {
                self.tx.execute("INSERT OR IGNORE INTO heard (run, event) VALUES (?1, ?2)", (run, event))?;
            }
            self.step(run, |m| m.hear(token, &p.ear, p.data.clone()))?;
        }
        for (flow, station) in begins {
            let mut data = p.data.clone();
            if !data.is_object() {
                data = json!({ "data": data });
            }
            if let Value::Object(o) = &mut data {
                o.entry("about").or_insert_with(|| p.ear.about.clone().into());
            }
            self.begin(flow, &station, data, "", p.deep)?;
        }
        Ok(())
    }

    fn send(&mut self, run: i64, job: Job) -> Answer<()> {
        if let Some(path) = job.request.url.strip_prefix("http://town/") {
            let path = path.to_owned();
            return town::ask(self, run, &job, &path);
        }
        let refused = |why: &str| Reply::Refused(why.to_owned());
        let reply = if self.line.practice.load(std::sync::atomic::Ordering::Relaxed) {
            Some(refused("A practice office only talks to the town. Use it for real, and this request goes out"))
        } else {
            None
        };
        if let Some(reply) = reply {
            let said = Said { run, token: job.token, call: job.call, reply };
            self.out.said.push((self.now + 300, said));
            return Ok(());
        }
        match self.unsealed(job.clone()) {
            Ok(job) => self.out.calls.push(Call { run, job }),
            Err(f) => {
                let said = Said { run, token: job.token, call: job.call, reply: refused(&f.text) };
                self.out.said.push((self.now, said));
            }
        }
        Ok(())
    }

    pub fn done(&mut self, run: i64, token: Id, call: u32, reply: Reply) -> Answer<()> {
        self.step(run, |m| m.done(token, call, reply))
    }

    /// After a power cut: whatever was asked and not answered is asked again, under the same key.
    pub fn resend(&mut self) -> Answer<()> {
        let mut q = self.tx.prepare("SELECT DISTINCT run FROM tokens WHERE doing = 'calling'")?;
        let runs: Vec<i64> = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        if !runs.is_empty() {
            tracing::info!("{}: {} runs were waiting for an answer, asking again", self.line.id, runs.len());
        }
        runs.into_iter().try_for_each(|id| self.step(id, |m| m.resend()))
    }

    pub fn due(&mut self, due: &Due) -> Answer<()> {
        match &due.what {
            What::Wake { run, token } => {
                self.step(*run, |m| m.wake(*token))?;
                self.tx.execute(
                    "UPDATE questions SET state = 'late' WHERE run = ?1 AND token = ?2 AND state = 'open' AND until <= ?3",
                    (run, token, self.now),
                )?;
                Ok(())
            }
            What::Said(n) => match self.memory.said.remove(&(due.at, *n)) {
                Some(s) => self.done(s.run, s.token, s.call, s.reply),
                None => Ok(()),
            },
            What::Coming { id, what, event, about, data } => {
                self.tx.prepare_cached("DELETE FROM coming WHERE id = ?1")?.execute([id])?;
                town::come(self, due.at, what, event, about, data)
            }
        }
    }

    pub fn answer(&mut self, code: &str, yes: bool, who: &str) -> Answer<()> {
        let changed = self.tx.execute(
            "UPDATE questions SET state = ?2, answered = ?3, who = ?4 WHERE code = ?1 AND state = 'open'",
            (code, if yes { "yes" } else { "no" }, self.now, who),
        )?;
        if changed == 0 {
            return Err(Fault::conflict("answered", "Somebody was faster, or the time is over."));
        }
        let at = time::iso(self.now, self.memory.east);
        self.post(Ear { event: ANSWER.into(), about: code.into() }, json!({ "yes": yes, "by": who, "at": at }), 0);
        self.out.news.push(json!({ "what": "question" }));
        Ok(())
    }

    /// Puts a capsule back on its way, along the newest version if somebody wants that.
    fn revive(&mut self, id: i64, token: Id, newest: bool) -> Answer<()> {
        let version: i64 = self.tx.query_row(
            "SELECT coalesce(f.version, r.version) FROM runs r JOIN flows f ON f.id = r.flow WHERE r.id = ?1",
            [id],
            |r| r.get(0),
        )?;
        let mut open = match self.memory.runs.remove(&id) {
            Some(o) => o,
            None => self.load(id)?,
        };
        let moved = newest && open.version != version;
        if moved {
            open.graph = self.graph(version)?;
            open.version = version;
            self.tx.execute("UPDATE runs SET version = ?2 WHERE id = ?1", (id, version))?;
        }
        self.memory.runs.insert(id, open);
        self.step(id, |m| {
            if moved {
                m.moved(version);
            }
            m.revive(token);
        })
    }
}

// ---- for the pages ----------------------------------------------------------------------------------------------------

pub fn routes() -> Router<crate::app::Shared> {
    Router::new()
        .route("/api/runs", get(list))
        .route("/api/runs/{id}", get(one))
        .route("/api/runs/{id}/{what}", post(act))
        .route("/api/dead", get(dead).post(dead_act))
        .route("/api/questions", get(questions))
}

#[derive(Deserialize)]
struct Wanted {
    flow: Option<i64>,
    station: Option<String>,
    status: Option<String>,
    #[serde(default)]
    find: String,
    before: Option<i64>,
}

async fn list(pass: Pass, Query(w): Query<Wanted>) -> Answer<Json<Value>> {
    pass.office
        .read(move |c| {
            let find = w.find.trim().trim_start_matches('#').replace(['%', '_'], "");
            let number: i64 = find.parse().unwrap_or(-1);
            let mut q = c.prepare_cached(
                "SELECT r.id, r.flow, f.name, f.colour, r.begun, r.changed, r.status, r.title, v.number,
                        (SELECT t.station || '|' || t.doing || '|' || coalesce(t.wake, '') FROM tokens t WHERE t.run = r.id
                         ORDER BY t.doing = 'dead' DESC, t.token LIMIT 1),
                        (SELECT count(*) FROM tokens t WHERE t.run = r.id)
                 FROM runs r JOIN flows f ON f.id = r.flow JOIN versions v ON v.id = r.version
                 WHERE (?1 IS NULL OR r.flow = ?1) AND (?2 IS NULL OR r.status = ?2) AND (?3 IS NULL OR r.id < ?3)
                   AND (?4 = '' OR r.title LIKE '%' || ?4 || '%' OR r.id = ?5)
                   AND (?6 IS NULL OR r.id IN (SELECT run FROM tokens WHERE flow = r.flow AND station = ?6))
                 ORDER BY r.id DESC LIMIT 60",
            )?;
            let rows = q.query_map((w.flow, w.status, w.before, find, number, w.station), |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "flow": r.get::<_, i64>(1)?, "name": r.get::<_, String>(2)?,
                    "colour": r.get::<_, i64>(3)?, "begun": r.get::<_, i64>(4)?, "changed": r.get::<_, i64>(5)?,
                    "status": r.get::<_, String>(6)?, "title": r.get::<_, String>(7)?, "version": r.get::<_, i64>(8)?,
                    "place": r.get::<_, Option<String>>(9)?, "capsules": r.get::<_, i64>(10)?,
                }))
            })?;
            Ok(Json(json!(rows.collect::<Result<Vec<_>, _>>()?)))
        })
        .await
}

async fn one(pass: Pass, Path(id): Path<i64>) -> Answer<Json<Value>> {
    pass.office
        .read(move |c| {
            let row = c
                .query_row(
                    "SELECT r.flow, f.name, f.colour, r.begun, r.changed, r.status, r.title, v.number, v.plan, f.version = r.version
                     FROM runs r JOIN flows f ON f.id = r.flow JOIN versions v ON v.id = r.version WHERE r.id = ?1",
                    [id],
                    |r| {
                        let head = json!({
                            "id": id, "flow": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?,
                            "colour": r.get::<_, i64>(2)?, "begun": r.get::<_, i64>(3)?, "changed": r.get::<_, i64>(4)?,
                            "status": r.get::<_, String>(5)?, "title": r.get::<_, String>(6)?,
                            "version": r.get::<_, i64>(7)?, "newest": r.get::<_, Option<bool>>(9)?,
                        });
                        Ok((head, r.get::<_, String>(8)?))
                    },
                )
                .optional()?;
            let (mut head, plan) = row.ok_or_else(|| Fault::gone("This run is not here any more."))?;
            let mut q = c.prepare("SELECT at, fact FROM journal WHERE run = ?1 ORDER BY seq LIMIT 3000")?;
            let mut rows = q.query([id])?;
            let mut facts = vec![];
            while let Some(r) = rows.next()? {
                let fact: Value = serde_json::from_str(r.get_ref(1)?.as_str()?)?;
                facts.push(json!([r.get::<_, i64>(0)?, fact]));
            }
            let mut q = c.prepare(
                "SELECT code, title, text, yes, no, asked, until, state, answered, who, run FROM questions WHERE run = ?1 ORDER BY asked",
            )?;
            let asked = q.query_map([id], question)?.collect::<Result<Vec<_>, _>>()?;
            let mut q = c.prepare("SELECT at, way, who, subject, text FROM letters WHERE run = ?1 ORDER BY at, id LIMIT 300")?;
            let letters = q.query_map([id], |r| {
                Ok(json!({
                    "at": r.get::<_, i64>(0)?, "way": r.get::<_, String>(1)?, "who": r.get::<_, String>(2)?,
                    "subject": r.get::<_, String>(3)?, "text": r.get::<_, String>(4)?,
                }))
            })?;
            let letters = letters.collect::<Result<Vec<_>, _>>()?;
            if let Value::Object(o) = &mut head {
                o.insert("plan".into(), serde_json::from_str(&plan)?);
                o.insert("facts".into(), facts.into());
                o.insert("questions".into(), asked.into());
                o.insert("letters".into(), letters.into());
            }
            Ok(Json(head))
        })
        .await
}

fn question(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "code": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?,
        "yes": r.get::<_, String>(3)?, "no": r.get::<_, String>(4)?, "asked": r.get::<_, i64>(5)?,
        "until": r.get::<_, i64>(6)?, "state": r.get::<_, String>(7)?, "answered": r.get::<_, Option<i64>>(8)?,
        "who": r.get::<_, String>(9)?, "run": r.get::<_, i64>(10)?,
    }))
}

async fn questions(pass: Pass) -> Answer<Json<Value>> {
    pass.office
        .read(move |c| {
            let mut q = c.prepare(
                "SELECT code, title, text, yes, no, asked, until, state, answered, who, run FROM questions WHERE state = 'open'
                 ORDER BY asked LIMIT 50",
            )?;
            Ok(Json(json!(q.query_map([], question)?.collect::<Result<Vec<_>, _>>()?)))
        })
        .await
}

#[derive(Deserialize)]
struct Act {
    token: Option<Id>,
    #[serde(default)]
    newest: bool,
}

async fn act(pass: Pass, Path((id, what)): Path<(i64, String)>, Json(a): Json<Act>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    pass.office
        .write(move |desk| {
            let token = a.token.unwrap_or_default();
            match what.as_str() {
                "revive" => desk.revive(id, token, a.newest)?,
                "drop" => desk.step(id, |m| m.drop(token))?,
                "stop" => desk.step(id, |m| m.stop())?,
                _ => return Err(Fault::gone("Nobody knows how to do that.")),
            }
            Ok(Json(json!({})))
        })
        .await
}

/// Dead letters, those with the same trouble together.
async fn dead(pass: Pass) -> Answer<Json<Value>> {
    pass.office
        .read(move |c| {
            let mut q = c.prepare(
                "SELECT t.flow, f.name, f.colour, t.station, t.why, count(*), min(t.since), max(t.since),
                        sum(coalesce(r.version <> f.version, 0)), f.draft
                 FROM tokens t JOIN flows f ON f.id = t.flow JOIN runs r ON r.id = t.run WHERE t.doing = 'dead'
                 GROUP BY t.flow, t.station, t.why ORDER BY max(t.since) DESC LIMIT 100",
            )?;
            let mut rows = q.query([])?;
            let mut all = vec![];
            while let Some(r) = rows.next()? {
                let (flow, station, why): (i64, String, String) = (r.get(0)?, r.get(3)?, r.get(4)?);
                let mut some = c.prepare_cached(
                    "SELECT t.run, t.token, t.since, r.title FROM tokens t JOIN runs r ON r.id = t.run
                     WHERE t.doing = 'dead' AND t.flow = ?1 AND t.station = ?2 AND t.why = ?3 ORDER BY t.since DESC LIMIT 12",
                )?;
                let some = some
                    .query_map((flow, &station, &why), |r| {
                        Ok(json!({
                            "run": r.get::<_, i64>(0)?, "token": r.get::<_, Id>(1)?, "since": r.get::<_, i64>(2)?,
                            "title": r.get::<_, String>(3)?,
                        }))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                let plan: Plan = serde_json::from_str(r.get_ref(9)?.as_str()?)?;
                let at = plan.stations.iter().find(|s| s.id == station);
                all.push(json!({
                    "flow": flow, "name": r.get::<_, String>(1)?, "colour": r.get::<_, i64>(2)?, "station": station,
                    "kind": at.map(|s| &s.kind), "at": at.map(|s| &s.name), "house": at.and_then(house), "why": why,
                    "many": r.get::<_, i64>(5)?, "first": r.get::<_, i64>(6)?, "last": r.get::<_, i64>(7)?, "old": r.get::<_, i64>(8)?,
                    "some": some,
                }));
            }
            Ok(Json(json!(all)))
        })
        .await
}

/// Who in the practice town would have to answer, if it is somebody there.
fn house(s: &Station) -> Option<&'static str> {
    let with = |name: &str| s.with.get(name).and_then(Value::as_str).unwrap_or_default();
    match s.kind.as_str() {
        "ask" => with("url").strip_prefix("http://town/").map(barid_engine::town::service).filter(|h| !h.is_empty()),
        "tell" => matches!(with("by"), "" | "phone" | "mail").then_some("phone"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Same {
    flow: i64,
    station: String,
    why: String,
    what: String,
    #[serde(default)]
    newest: bool,
}

async fn dead_act(pass: Pass, Json(s): Json<Same>) -> Answer<Json<Value>> {
    pass.only(&[Role::Maker])?;
    let mut done = 0;
    // A few at a time, so that nobody else has to wait for thousands of them.
    loop {
        let (flow, station, why, revive, newest) =
            (s.flow, s.station.clone(), s.why.clone(), s.what == "revive", s.newest);
        let many = pass
            .office
            .write(move |desk| {
                let all: Vec<(i64, Id)> = desk
                    .tx
                    .prepare_cached(
                        "SELECT run, token FROM tokens WHERE doing = 'dead' AND flow = ?1 AND station = ?2 AND why = ?3 LIMIT 200",
                    )?
                    .query_map((flow, &station, &why), |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?;
                for (run, token) in &all {
                    if revive { desk.revive(*run, *token, newest)? } else { desk.step(*run, |m| m.drop(*token))? }
                }
                Ok(all.len())
            })
            .await?;
        done += many;
        if many < 200 || done > 20_000 {
            return Ok(Json(json!({ "done": done })));
        }
    }
}
