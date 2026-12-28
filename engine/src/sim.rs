//! A whole house in memory: one workflow, its runs, their timers and the practice town. The editor tries a workflow in it
//! before anything is published, and the tests live in it.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

use crate::{
    plan::{Graph, Plan},
    run::{ANSWER, Ear, Fact, Id, Job, Mover, Outside, Question, Reply, Run},
    time,
    town::{self, Asked, Letter, Mood},
};

pub struct Flight {
    pub run: Run,
    pub name: String,
    pub facts: Vec<(i64, Fact)>,
}

/// A question that nobody has answered yet.
#[derive(Clone, Debug)]
pub struct Open {
    pub code: String,
    pub run: usize,
    pub token: Id,
    pub question: Question,
}

enum Due {
    Answer { run: usize, token: Id, call: u32, reply: Reply, letter: Option<Letter> },
    Post { ear: Ear, data: Value },
    Manager { code: String },
}

pub struct Sim {
    pub graph: Graph,
    pub now: i64,
    pub east: i32,
    pub moods: HashMap<String, Mood>,
    /// Is there somebody who answers questions after a while?
    pub manager: bool,
    pub flights: Vec<Flight>,
    pub open: Vec<Open>,
    /// What came to phones and mailboxes, and because of whom.
    pub letters: Vec<(i64, usize, Letter)>,
    due: BTreeMap<(i64, u64), Due>,
    gates: HashMap<(String, String), Vec<i64>>,
    asked: HashMap<String, u32>,
    count: u64,
}

/// What a mover wants from the world, until it has finished.
#[derive(Default)]
struct Hands {
    now: i64,
    facts: Vec<(i64, Fact)>,
    jobs: Vec<Job>,
    posts: Vec<(Ear, Value)>,
    questions: Vec<(Id, Question, String)>,
    gates: HashMap<(String, String), Vec<i64>>,
    name: String,
}

impl Outside for Hands {
    fn note(&mut self, fact: &Fact) {
        self.facts.push((self.now, fact.clone()));
    }
    fn call(&mut self, job: Job) {
        self.jobs.push(job);
    }
    fn gate(&mut self, station: &str, by: &str, many: u32, per: i64) -> i64 {
        let went = self.gates.entry((station.to_owned(), by.to_owned())).or_default();
        let at = went.len().checked_sub(many as usize).map_or(self.now, |i| self.now.max(went[i] + per));
        went.push(at);
        at
    }
    fn post(&mut self, ear: Ear, data: Value) {
        self.posts.push((ear, data));
    }
    fn person(&mut self, token: Id, question: Question) -> String {
        let code = format!("{}-{token}-{}", self.name, self.facts.len());
        self.questions.push((token, question, code.clone()));
        code
    }
}

impl Sim {
    #[must_use]
    pub fn new(plan: &Plan, now: i64, east: i32) -> Self {
        Self {
            graph: plan.build().0,
            now,
            east,
            moods: HashMap::new(),
            manager: false,
            flights: vec![],
            open: vec![],
            letters: vec![],
            due: BTreeMap::new(),
            gates: HashMap::new(),
            asked: HashMap::new(),
            count: 0,
        }
    }

    fn later(&mut self, at: i64, due: Due) {
        self.count += 1;
        self.due.insert((at, self.count), due);
    }

    fn with(&mut self, run: usize, what: impl FnOnce(&mut Mover<Hands>)) {
        let Some(f) = self.flights.get_mut(run) else { return };
        let mut hands =
            Hands { now: self.now, name: f.name.clone(), gates: std::mem::take(&mut self.gates), ..Hands::default() };
        what(&mut Mover {
            graph: &self.graph,
            run: &mut f.run,
            name: &f.name,
            now: self.now,
            east: self.east,
            out: &mut hands,
        });
        self.gates = hands.gates;
        f.facts.append(&mut hands.facts);
        for (token, question, code) in hands.questions {
            if self.manager {
                let (after, _) = town::manager(&code);
                self.later(self.now + after, Due::Manager { code: code.clone() });
            }
            self.open.push(Open { code, run, token, question });
        }
        for job in hands.jobs {
            self.send(run, job);
        }
        for (ear, data) in hands.posts {
            self.later(self.now, Due::Post { ear, data });
        }
    }

    fn send(&mut self, run: usize, job: Job) {
        let Some(path) = job.request.url.strip_prefix("http://town/") else {
            // Nothing leaves this house.
            let reply = Reply::Answer { status: 200, body: json!({ "trial": "this was not sent" }), after: None };
            return self
                .later(self.now + 400, Due::Answer { run, token: job.token, call: job.call, reply, letter: None });
        };
        let times = self.asked.entry(job.key.clone()).or_default();
        *times += 1;
        let mood = self.moods.get(town::service(path)).copied().unwrap_or_default();
        let (method, body) = (&job.request.method, &job.request.body);
        let asked = Asked { method, path, body, key: &job.key, times: *times, now: self.now, east: self.east };
        let said = town::answer(&asked, mood);
        for l in said.later {
            let ear = Ear { event: l.event.to_owned(), about: l.about };
            self.later(self.now + l.after, Due::Post { ear, data: l.data });
        }
        let reply = Reply::Answer { status: said.status, body: said.body, after: None };
        let due = Due::Answer { run, token: job.token, call: job.call, reply, letter: said.letter };
        self.later(self.now + said.took, due);
    }

    /// Puts something in at one of the starts.
    pub fn begin(&mut self, station: &str, data: Value, seed: &str) -> usize {
        let run = self.flights.len();
        self.flights.push(Flight { run: Run::default(), name: format!("{seed}{run}"), facts: vec![] });
        let about = json!({ "number": run + 1, "started": time::iso(self.now, self.east) });
        self.with(run, |m| m.begin(station, data, about));
        run
    }

    fn sleeper(&self) -> Option<(i64, usize, Id)> {
        let of = |(i, f): (usize, &Flight)| f.run.sleepers().map(|s| (s.1, i, s.0)).min();
        self.flights.iter().enumerate().filter_map(of).min()
    }

    /// When something happens next.
    #[must_use]
    pub fn next(&self) -> Option<i64> {
        let due = self.due.keys().next().map(|k| k.0);
        [due, self.sleeper().map(|s| s.0)].into_iter().flatten().min()
    }

    /// Lets the time go on, and does all that is due on the way.
    pub fn until(&mut self, end: i64) {
        while let Some(at) = self.next().filter(|at| *at <= end) {
            self.now = self.now.max(at);
            if let Some((_, run, token)) = self.sleeper().filter(|s| s.0 <= at) {
                self.with(run, |m| m.wake(token));
                let run_of = self.flights.get(run).map(|f| &f.run);
                self.open.retain(|o| o.run != run || run_of.is_some_and(|r| listening(r, &o.code)));
            } else if let Some((_, due)) = self.due.pop_first() {
                match due {
                    Due::Answer { run, token, call, reply, letter } => {
                        self.letters.extend(letter.map(|l| (self.now, run, l)));
                        self.with(run, |m| m.done(token, call, reply));
                    }
                    Due::Post { ear, data } => self.post(&ear, &data),
                    Due::Manager { code } => {
                        let yes = town::manager(&code).1;
                        self.answer(&code, yes);
                    }
                }
            }
        }
        self.now = self.now.max(end);
    }

    pub fn post(&mut self, ear: &Ear, data: &Value) {
        for run in 0..self.flights.len() {
            let ids: Vec<Id> = self.flights[run].run.sleepers().filter(|s| s.2 == Some(ear)).map(|s| s.0).collect();
            for token in ids {
                self.with(run, |m| m.hear(token, ear, data.clone()));
            }
        }
    }

    pub fn answer(&mut self, code: &str, yes: bool) {
        self.open.retain(|o| o.code != code);
        let data = json!({ "yes": yes, "at": time::iso(self.now, self.east) });
        self.post(&Ear { event: ANSWER.into(), about: code.into() }, &data);
    }

    pub fn revive(&mut self, run: usize, token: Id) {
        self.with(run, |m| m.revive(token));
    }

    pub fn drop(&mut self, run: usize, token: Id) {
        self.with(run, |m| m.drop(token));
    }

    /// As if the lights had gone out and come back: all that is known is what has been written down.
    pub fn restart(&mut self, run: usize) {
        if let Some(f) = self.flights.get_mut(run) {
            f.run = crate::run::replay(f.facts.iter().map(|(at, f)| (*at, f)));
            self.due.retain(|_, d| !matches!(d, Due::Answer { run: r, .. } if *r == run));
            self.with(run, |m| m.resend());
        }
    }
}

fn listening(run: &Run, code: &str) -> bool {
    run.sleepers().any(|s| s.2.is_some_and(|e| e.event == ANSWER && e.about == code))
}
