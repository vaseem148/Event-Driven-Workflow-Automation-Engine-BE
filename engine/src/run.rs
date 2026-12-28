//! One capsule on its way, and all that it turns into.
//!
//! What has happened is a list of facts, and nothing else is ever written down. Where everybody stands follows from the list,
//! so a server that was switched off reads it again and goes on. The functions in here only say what happens next; whoever
//! calls them keeps the list and talks to the world.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    dice::Dice,
    plan::{Graph, Patience, Stop, Work},
    tell::{self, Message, Request},
    time,
    words::{Oops, SECRET, Scope, Text, Values, Words, fits, show, truth},
};

pub type Id = u32;

/// Where a capsule goes next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Next {
    pub token: Id,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "lowercase")]
pub enum Fact {
    Began {
        at: String,
        key: String,
        data: Value,
        run: Value,
    },
    /// It has left a station.
    Passed {
        token: Id,
        at: String,
        key: String,
        out: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<Value>,
        into: Vec<Next>,
        /// The number of the group, when it was split over several tubes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<Id>,
    },
    /// A list was handed out, one capsule for every entry.
    Shared {
        token: Id,
        at: String,
        key: String,
        group: Id,
        to: Vec<String>,
        first: Id,
        items: Vec<Value>,
        lanes: u32,
    },
    Called {
        token: Id,
        at: String,
        call: u32,
        what: String,
    },
    Failed {
        token: Id,
        at: String,
        why: String,
        again: i64,
    },
    Slept {
        token: Id,
        at: String,
        until: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ear: Option<Ear>,
        /// The way on after the time is over.
        out: String,
    },
    Held {
        token: Id,
        at: String,
        value: Value,
    },
    /// Everybody of a group is here, and one goes on.
    Met {
        at: String,
        group: Id,
        tokens: Vec<Id>,
    },
    Died {
        token: Id,
        at: String,
        why: String,
    },
    Revived {
        token: Id,
        at: String,
    },
    /// The rest of the way follows another version of the workflow.
    Moved {
        version: i64,
    },
    Dropped {
        token: Id,
        at: String,
    },
    Stopped,
}

/// Somebody who sleeps with one ear open.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ear {
    pub event: String,
    pub about: String,
}

/// The event that answers a question to a person.
pub const ANSWER: &str = "barid.answer";

#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    /// Something can be done at once.
    Ready,
    Calling(u32),
    /// It will be tried again.
    Retry(i64),
    Asleep {
        until: i64,
        ear: Option<Ear>,
        out: String,
    },
    /// It waits for the others of its group.
    Held(Value),
    /// It waits until there is a free lane.
    Parked,
    Dead(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub at: String,
    pub doing: Doing,
    pub since: i64,
    /// Failures at this station.
    pub tries: u32,
    /// Stations that lie behind it.
    pub steps: u32,
    values: Values,
    /// The groups it belongs to, and its place in them. The innermost is the last.
    groups: Vec<(Id, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Group {
    values: Values,
    groups: Vec<(Id, u32)>,
    /// How many may be on the way at the same time. 0 is all of them.
    lanes: u32,
    /// Made from a list, and not from a fork.
    list: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub tokens: BTreeMap<Id, Token>,
    groups: BTreeMap<Id, Group>,
    next: Id,
    pub facts: u32,
    pub stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Moving,
    Waiting,
    Dead,
    Done,
    Stopped,
}

impl Status {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Moving => "moving",
            Self::Waiting => "waiting",
            Self::Dead => "dead",
            Self::Done => "done",
            Self::Stopped => "stopped",
        }
    }
}

impl Run {
    /// The only place where anything changes.
    pub fn apply(&mut self, now: i64, fact: &Fact) {
        self.facts += 1;
        match fact {
            Fact::Began { at, key, data, run } => {
                let data = Arc::new(data.clone());
                let values = [("event", data.clone()), (key.as_str(), data), ("run", Arc::new(run.clone()))];
                let token = Token {
                    at: at.clone(),
                    doing: Doing::Ready,
                    since: now,
                    tries: 0,
                    steps: 0,
                    values: values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
                    groups: vec![],
                };
                self.tokens.insert(0, token);
                self.next = 1;
            }
            Fact::Passed { token, key, value, into, group, .. } => {
                let Some(mut t) = self.tokens.remove(token) else { return };
                if let Some(v) = value {
                    t.values.insert(key.clone(), Arc::new(v.clone()));
                }
                (t.doing, t.since, t.tries) = (Doing::Ready, now, 0);
                t.steps += 1;
                if let Some(g) = group {
                    let (values, groups) = (t.values.clone(), t.groups.clone());
                    self.groups.insert(*g, Group { values, groups, lanes: 0, list: false });
                    self.next = self.next.max(g + 1);
                }
                for (i, n) in into.iter().enumerate() {
                    let mut one = t.clone();
                    one.at.clone_from(&n.to);
                    one.groups.extend(group.map(|g| (g, i as u32)));
                    self.tokens.insert(n.token, one);
                    self.next = self.next.max(n.token + 1);
                }
            }
            Fact::Shared { token, key, group, to, first, items, lanes, .. } => {
                let Some(mut t) = self.tokens.remove(token) else { return };
                (t.doing, t.since, t.tries) = (Doing::Ready, now, 0);
                t.steps += 1;
                let (values, groups) = (t.values.clone(), t.groups.clone());
                self.groups.insert(*group, Group { values, groups, lanes: *lanes, list: true });
                let mut id = *first;
                for (i, item) in items.iter().enumerate() {
                    let item = Arc::new(item.clone());
                    for to in to {
                        let mut one = t.clone();
                        one.at.clone_from(to);
                        one.groups.push((*group, id - first));
                        one.values.insert(key.clone(), item.clone());
                        one.values.insert("item".into(), item.clone());
                        one.values.insert("index".into(), Arc::new(i.into()));
                        if *lanes > 0 {
                            one.doing = Doing::Parked;
                        }
                        self.tokens.insert(id, one);
                        id += 1;
                    }
                }
                self.next = self.next.max(id).max(group + 1);
            }
            Fact::Called { token, call, .. } => self.change(*token, now, Doing::Calling(*call)),
            Fact::Failed { token, again, .. } => {
                self.change(*token, now, Doing::Retry(*again));
                if let Some(t) = self.tokens.get_mut(token) {
                    t.tries += 1;
                }
            }
            Fact::Slept { token, until, ear, out, .. } => {
                self.change(*token, now, Doing::Asleep { until: *until, ear: ear.clone(), out: out.clone() });
            }
            Fact::Held { token, value, .. } => self.change(*token, now, Doing::Held(value.clone())),
            Fact::Met { at, group, tokens } => {
                let Some(g) = self.groups.get(group) else { return };
                let mut values = g.values.clone();
                let mut steps = 0;
                for t in tokens.iter().filter_map(|id| self.tokens.remove(id)) {
                    steps = steps.max(t.steps);
                    // What the ways of a fork have found out stays known. The entries of a list would overwrite each other.
                    if !g.list {
                        values.extend(t.values);
                    }
                }
                let groups = g.groups.clone();
                let Some(first) = tokens.first() else { return };
                let one = Token { at: at.clone(), doing: Doing::Ready, since: now, tries: 0, steps, values, groups };
                self.tokens.insert(*first, one);
            }
            Fact::Died { token, why, .. } => self.change(*token, now, Doing::Dead(why.clone())),
            Fact::Revived { token, .. } => {
                self.change(*token, now, Doing::Ready);
                if let Some(t) = self.tokens.get_mut(token) {
                    t.tries = 0;
                }
            }
            Fact::Moved { .. } => {}
            Fact::Dropped { token, .. } => {
                self.tokens.remove(token);
            }
            Fact::Stopped => {
                self.tokens.clear();
                self.stopped = true;
            }
        }
        if !self.groups.is_empty() {
            self.settle(matches!(fact, Fact::Passed { .. } | Fact::Met { .. } | Fact::Dropped { .. } | Fact::Stopped));
        }
    }

    fn change(&mut self, token: Id, now: i64, doing: Doing) {
        if let Some(t) = self.tokens.get_mut(&token) {
            (t.doing, t.since) = (doing, now);
        }
    }

    /// Free lanes are taken by whoever stands first, and groups without anybody in them are forgotten.
    fn settle(&mut self, left: bool) {
        if left {
            let alive: BTreeSet<Id> = self.tokens.values().flat_map(|t| t.groups.iter().map(|g| g.0)).collect();
            self.groups.retain(|id, _| alive.contains(id));
        }
        for (id, g) in &self.groups {
            if g.lanes == 0 {
                continue;
            }
            let on_the_way = |t: &Token| match t.doing {
                Doing::Parked | Doing::Dead(_) => false,
                Doing::Held(_) => t.groups.last().is_none_or(|l| l.0 != *id),
                _ => true,
            };
            let mine = |t: &Token| t.groups.iter().any(|x| x.0 == *id);
            let places: BTreeSet<u32> = self
                .tokens
                .values()
                .filter(|t| on_the_way(t))
                .filter_map(|t| t.groups.iter().find(|x| x.0 == *id).map(|x| x.1))
                .collect();
            let mut free = (g.lanes as usize).saturating_sub(places.len());
            for t in self.tokens.values_mut().filter(|t| t.doing == Doing::Parked && mine(t)) {
                if free == 0 {
                    break;
                }
                t.doing = Doing::Ready;
                free -= 1;
            }
        }
    }

    #[must_use]
    pub fn status(&self) -> Status {
        let has = |f: fn(&Doing) -> bool| self.tokens.values().any(|t| f(&t.doing));
        if self.stopped {
            Status::Stopped
        } else if self.tokens.is_empty() {
            Status::Done
        } else if has(|d| matches!(d, Doing::Dead(_))) {
            Status::Dead
        } else if has(|d| matches!(d, Doing::Ready | Doing::Calling(_) | Doing::Retry(_))) {
            Status::Moving
        } else {
            Status::Waiting
        }
    }

    /// Who wants to be woken, when, and by which event.
    pub fn sleepers(&self) -> impl Iterator<Item = (Id, i64, Option<&Ear>)> {
        self.tokens.iter().filter_map(|(id, t)| match &t.doing {
            Doing::Retry(until) => Some((*id, *until, None)),
            Doing::Asleep { until, ear, .. } => Some((*id, *until, ear.as_ref())),
            _ => None,
        })
    }

    /// Everything a capsule knows, for looking at it.
    #[must_use]
    pub fn known(&self, token: Id) -> Option<&Values> {
        self.tokens.get(&token).map(|t| &t.values)
    }
}

/// A request that has to be sent. The same `key` always means the same request.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub token: Id,
    pub call: u32,
    pub key: String,
    pub request: Request,
    /// The time that the other side has for an answer.
    pub most: i64,
}

/// What somebody is asked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub yes: String,
    pub no: String,
    pub until: i64,
}

/// How a request ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Answer {
        status: u16,
        body: Value,
        after: Option<i64>,
    },
    /// Nobody answered.
    Silence(String),
    /// It was never sent, and it never will be.
    Refused(String),
}

/// Whoever keeps the journal and talks to the world.
pub trait Outside {
    fn note(&mut self, fact: &Fact);
    fn call(&mut self, job: Job);
    /// When may the next one go through this gate? Remembers that it did.
    fn gate(&mut self, station: &str, by: &str, many: u32, per: i64) -> i64;
    fn post(&mut self, ear: Ear, data: Value);
    /// Gives the code under which the question can be answered.
    fn person(&mut self, token: Id, question: Question) -> String;
}

/// Moves one run along.
pub struct Mover<'a, O: Outside> {
    pub graph: &'a Graph,
    pub run: &'a mut Run,
    /// What makes the numbers of its requests different from those of all other runs.
    pub name: &'a str,
    pub now: i64,
    pub east: i32,
    pub out: &'a mut O,
}

/// Stations that one capsule may pass, and facts of a whole run.
pub const STEPS: u32 = 1_000;
pub const FACTS: u32 = 30_000;
/// Entries that a list may have.
pub const LIST: usize = 1_000;

/// Something that went wrong in a field, with the name of the field.
struct Wrong(String);

type Worked<T> = Result<T, Wrong>;

fn within<T>(field: &str, r: Result<T, Oops>) -> Worked<T> {
    r.map_err(|o| Wrong(if field.is_empty() { o.text } else { format!("{field}: {}", o.text) }))
}

impl<O: Outside> Mover<'_, O> {
    fn note(&mut self, fact: Fact) {
        self.run.apply(self.now, &fact);
        self.out.note(&fact);
    }

    pub fn begin(&mut self, station: &str, data: Value, about: Value) {
        let Some(stop) = self.graph.stops.get(station) else { return };
        self.note(Fact::Began { at: stop.id.clone(), key: stop.key.clone(), data, run: about });
        self.go();
    }

    /// The time of a sleeper is over.
    pub fn wake(&mut self, token: Id) {
        let Some(t) = self.run.tokens.get(&token) else { return };
        match t.doing.clone() {
            Doing::Retry(until) if until <= self.now => self.visit(token),
            Doing::Asleep { until, out, .. } if until <= self.now => self.pass(token, &out, None),
            _ => return,
        }
        self.go();
    }

    /// The event that somebody has been waiting for.
    pub fn hear(&mut self, token: Id, ear: &Ear, data: Value) {
        let Some(t) = self.run.tokens.get(&token) else { return };
        if !matches!(&t.doing, Doing::Asleep { ear: Some(e), .. } if e == ear) {
            return;
        }
        let out = match (ear.event == ANSWER, truth(data.get("yes").unwrap_or(&Value::Null))) {
            (false, _) => "out",
            (true, true) => "yes",
            (true, false) => "no",
        };
        self.pass(token, out, Some(data));
        self.go();
    }

    /// An answer to a request. One that nobody waits for any more is ignored.
    pub fn done(&mut self, token: Id, call: u32, reply: Reply) {
        let Some(t) = self.run.tokens.get(&token) else { return };
        if t.doing != Doing::Calling(call) {
            return;
        }
        let (at, tries, steps) = (t.at.clone(), t.tries, t.steps);
        let graph = self.graph;
        let patience = match graph.stops.get(&at).map(|s| &s.work) {
            Some(Work::Ask { patience, .. } | Work::Tell { patience, .. }) => *patience,
            _ => Patience { times: 1, pause: time::SECOND, most: time::SECOND },
        };
        let reply = match reply {
            Reply::Answer { body, .. } if !fits(&body) => Reply::Refused("The answer is too big to be kept.".into()),
            r => r,
        };
        let (why, status, body, again, after) = match reply {
            Reply::Answer { status, body, .. } if (200..300).contains(&status) => {
                self.pass(token, "out", Some(json!({ "status": status, "body": body })));
                self.go();
                return;
            }
            Reply::Answer { status, body, after } => {
                let again = matches!(status, 408 | 425 | 429) || status >= 500;
                (format!("{status} {}", reason(status, &body)), Some(status), body, again, after)
            }
            Reply::Silence(why) => (why, None, Value::Null, true, None),
            Reply::Refused(why) => (why, None, Value::Null, false, None),
        };
        // “Your card was declined” is an answer. “Nobody is there” is none, however often it was tried.
        let asks = matches!(graph.stops.get(&at).map(|s| &s.work), Some(Work::Ask { .. }));
        let way = if asks && status.is_some() && !again { "no" } else { "failed" };
        if again && tries + 1 < patience.times {
            // Twice as long every time, and never all of them at the same moment.
            let long = patience.pause.saturating_mul(1 << tries.min(20)).min(time::DAY);
            let some = Dice::of(&format!("{}.{token}.{steps}.{tries}", self.name)).within(0, long / 4);
            let again = self.now + after.unwrap_or(0).clamp(0, time::DAY).max(long - long / 8 + some);
            self.note(Fact::Failed { token, at, why, again });
        } else if graph.stops.get(&at).is_some_and(|s| !s.next(way).is_empty()) {
            let value = json!({ "status": status, "body": body, "error": why, "tries": tries + 1 });
            self.pass(token, way, Some(value));
        } else {
            let why = if tries > 0 { format!("{why}, after {} tries", tries + 1) } else { why };
            self.note(Fact::Died { token, at, why });
        }
        self.go();
    }

    /// The requests that were on their way when the lights went out.
    pub fn resend(&mut self) {
        let calling: Vec<(Id, i64, u32)> = self
            .run
            .tokens
            .iter()
            .filter_map(|(id, t)| if let Doing::Calling(c) = t.doing { Some((*id, t.since, c)) } else { None })
            .collect();
        for (token, since, call) in calling {
            // The same request as before: also “now” in it is the time from before.
            let now = std::mem::replace(&mut self.now, since);
            let made = self.request(token);
            self.now = now;
            match made {
                Ok(Some((request, most))) => {
                    let key = self.key(token);
                    self.out.call(Job { token, call, key, request, most });
                }
                Ok(None) => {}
                Err(Wrong(why)) => self.die(token, why),
            }
        }
        self.go();
    }

    pub fn revive(&mut self, token: Id) {
        if let Some(t) = self.run.tokens.get(&token).filter(|t| matches!(t.doing, Doing::Dead(_) | Doing::Retry(_))) {
            let at = t.at.clone();
            self.note(Fact::Revived { token, at });
            self.go();
        }
    }

    /// Takes one capsule out. The others of its group do not wait for it any longer.
    pub fn drop(&mut self, token: Id) {
        if let Some(t) = self.run.tokens.get(&token) {
            let at = t.at.clone();
            self.note(Fact::Dropped { token, at });
            self.go();
        }
    }

    pub fn stop(&mut self) {
        if !self.run.tokens.is_empty() {
            self.note(Fact::Stopped);
        }
    }

    pub fn moved(&mut self, version: i64) {
        self.note(Fact::Moved { version });
    }

    /// Goes on until everybody waits for something.
    fn go(&mut self) {
        loop {
            let ready = self.run.tokens.iter().find(|t| t.1.doing == Doing::Ready).map(|t| *t.0);
            if let Some(token) = ready {
                self.visit(token);
            } else if !self.gather() {
                return;
            }
        }
    }

    /// A group of which everybody has arrived, or has come to an end somewhere else.
    fn gather(&mut self) -> bool {
        let mut waiting: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for (id, t) in &self.run.tokens {
            if let (Doing::Held(_), Some(g)) = (&t.doing, t.groups.last()) {
                waiting.entry(g.0).or_default().push(*id);
            }
        }
        for (group, mut tokens) in waiting {
            let all = self.run.tokens.values().filter(|t| t.groups.iter().any(|g| g.0 == group)).count();
            if all > tokens.len() {
                continue;
            }
            let place = |id: &Id| self.run.tokens.get(id).and_then(|t| t.groups.last()).map_or(0, |g| g.1);
            tokens.sort_by_key(place);
            // Two different stations may have gathered parts of the same group. Each of them goes on by itself.
            let Some(at) = self.run.tokens.get(&tokens[0]).map(|t| t.at.clone()) else { continue };
            tokens.retain(|id| self.run.tokens.get(id).is_some_and(|t| t.at == at));
            let held = |id: &Id| match self.run.tokens.get(id).map(|t| &t.doing) {
                Some(Doing::Held(v)) => v.clone(),
                _ => Value::Null,
            };
            let values: Vec<Value> = tokens.iter().map(held).collect();
            let first = tokens[0];
            self.note(Fact::Met { at, group, tokens });
            self.pass(first, "out", Some(values.into()));
            return true;
        }
        false
    }

    fn die(&mut self, token: Id, why: String) {
        let at = self.run.tokens.get(&token).map(|t| t.at.clone()).unwrap_or_default();
        self.note(Fact::Died { token, at, why });
    }

    fn pass(&mut self, token: Id, out: &str, value: Option<Value>) {
        let Some(at) = self.run.tokens.get(&token).map(|t| t.at.clone()) else { return };
        let graph = self.graph;
        let Some(stop) = graph.stops.get(&at) else { return };
        let to = stop.next(out);
        let mut id = self.run.next;
        let mut new = || {
            id += 1;
            id - 1
        };
        // Alone it keeps its number. Several of them are a group with numbers of their own.
        let (group, into) = match to {
            [one] => (None, vec![Next { token, to: one.clone() }]),
            [] => (None, vec![]),
            many => (Some(new()), many.iter().map(|to| Next { token: new(), to: to.clone() }).collect()),
        };
        self.note(Fact::Passed { token, at, key: stop.key.clone(), out: out.to_owned(), value, into, group });
    }

    fn key(&self, token: Id) -> String {
        format!("{}-{token}-{}", self.name, self.run.tokens.get(&token).map_or(0, |t| t.steps))
    }

    /// Does what this station does.
    fn visit(&mut self, token: Id) {
        let Some(t) = self.run.tokens.get(&token) else { return };
        if t.steps > STEPS || self.run.facts > FACTS {
            return self.die(
                token,
                "It has gone round too often. This capsule was taken out so that it does not go on for ever.".into(),
            );
        }
        let graph = self.graph;
        let Some(stop) = graph.stops.get(&t.at) else {
            return self.die(token, "This station does not exist in the workflow any more.".into());
        };
        if let Err(Wrong(why)) = self.work(token, stop) {
            self.die(token, why);
        }
    }

    fn eye<T>(&self, token: Id, look: impl FnOnce(&Scope) -> T) -> T {
        let mut values = self.run.tokens.get(&token).map(|t| t.values.clone()).unwrap_or_default();
        // A station that lies on another way has no result. That is nothing, and not a mistake.
        for s in self.graph.stops.values() {
            values.entry(s.key.clone()).or_default();
        }
        let fuel = Cell::new(Scope::FUEL);
        look(&Scope::new(&values, self.now, self.east, &fuel))
    }

    fn value(&self, token: Id, field: &str, w: &Words) -> Worked<Value> {
        let v = within(field, self.eye(token, |s| w.work_out(s)))?;
        if fits(&v) { Ok(v) } else { Err(Wrong(format!("{field}: this is too big to be kept."))) }
    }

    fn text(&self, token: Id, field: &str, t: &Text) -> Worked<String> {
        within(field, self.eye(token, |s| t.fill(s, &|_, v| show(v))))
    }

    /// The request that this station would send, and how long it waits for the answer.
    fn request(&self, token: Id) -> Worked<Option<(Request, i64)>> {
        let Some(stop) = self.run.tokens.get(&token).and_then(|t| self.graph.stops.get(&t.at)) else { return Ok(None) };
        Ok(Some(match &stop.work {
            Work::Ask { method, url, headers, body, patience } => {
                // What is put into an address must not change where it leads, unless the address begins with it.
                let write = |i: usize, v: &Value| if i == 0 { show(v) } else { quoted(&show(v)) };
                let url = within("Address", self.eye(token, |s| url.fill(s, &write)))?;
                let mut all = vec![];
                for (name, value) in headers {
                    let value = self.text(token, name, value)?.replace(['\r', '\n'], " ");
                    all.push((name.clone(), value));
                }
                let body = body.as_ref().map_or(Ok(Value::Null), |b| self.value(token, "Body", b))?;
                (Request { method: method.clone(), url, headers: all, body }, patience.most)
            }
            Work::Tell { by, to, from, subject, text, secret, patience } => {
                let (to, from) = (self.text(token, "To", to)?, self.text(token, "From", from)?);
                let (subject, text) = (self.text(token, "Subject", subject)?, self.text(token, "Text", text)?);
                let m = Message { to: to.trim(), from: from.trim(), subject: &subject, text: &text, secret };
                (tell::request(*by, &m), patience.most)
            }
            _ => return Ok(None),
        }))
    }

    fn sleep(&mut self, token: Id, stop: &Stop, until: i64, ear: Option<Ear>, out: &str) {
        self.note(Fact::Slept { token, at: stop.id.clone(), until, ear, out: out.to_owned() });
    }

    fn work(&mut self, token: Id, stop: &Stop) -> Worked<()> {
        match &stop.work {
            Work::Broken(why) => return Err(Wrong(why.clone())),
            Work::Start => self.pass(token, "out", None),
            Work::Ask { .. } | Work::Tell { .. } => {
                let Some((request, most)) = self.request(token)? else { return Ok(()) };
                let call = self.run.tokens.get(&token).map_or(0, |t| t.tries) + 1;
                let key = self.key(token);
                self.note(Fact::Called { token, at: stop.id.clone(), call, what: request.line() });
                self.out.call(Job { token, call, key, request, most });
            }
            Work::Split(rules) => {
                for (id, name, when) in rules {
                    if truth(&self.value(token, name, when)?) {
                        self.pass(token, id, Some(json!({ "way": name })));
                        return Ok(());
                    }
                }
                self.pass(token, "else", Some(json!({ "way": "otherwise" })));
            }
            Work::Sleep(long) => self.sleep(token, stop, self.now + long, None, "out"),
            Work::Until(when) => {
                let v = self.value(token, "Until", when)?;
                let ms = v.as_str().and_then(|t| time::read(t, self.east));
                let Some(ms) = ms else {
                    return Err(Wrong(format!(
                        "Until: “{}” is no time.",
                        show(&v).chars().take(40).collect::<String>()
                    )));
                };
                if ms <= self.now {
                    self.pass(token, "out", None);
                } else {
                    self.sleep(token, stop, ms, None, "out");
                }
            }
            Work::Listen { event, about, most } => {
                let about = self.text(token, "About", about)?.trim().to_owned();
                if about.is_empty() {
                    return Err(Wrong("About: this is empty, so nobody would know which event is meant.".into()));
                }
                let ear = Ear { event: event.clone(), about };
                self.sleep(token, stop, self.now + most, Some(ear), "late");
            }
            Work::Person { title, text, yes, no, most } => {
                let until = self.now + most;
                let question = Question {
                    title: self.text(token, "Question", title)?,
                    text: self.text(token, "Text", text)?,
                    yes: yes.clone(),
                    no: no.clone(),
                    until,
                };
                let about = self.out.person(token, question);
                self.sleep(token, stop, until, Some(Ear { event: ANSWER.into(), about }), "late");
            }
            Work::Shape(fields) => {
                let mut all = vec![];
                for (name, w) in fields {
                    all.push((name.clone(), self.value(token, name, w)?));
                }
                self.pass(token, "out", Some(Value::Object(all.into_iter().collect())));
            }
            Work::Each { list, lanes } => {
                let items = match self.value(token, "List", list)? {
                    Value::Array(all) => all,
                    Value::Null => vec![],
                    _ => return Err(Wrong("List: this is not a list.".into())),
                };
                if items.len() > LIST {
                    return Err(Wrong(format!("List: {} entries are too many. At most {LIST} at once.", items.len())));
                }
                let to = stop.next("item");
                if items.is_empty() || to.is_empty() {
                    self.pass(token, if items.is_empty() { "empty" } else { "item" }, None);
                    return Ok(());
                }
                let (group, to) = (self.run.next, to.to_vec());
                let (at, key) = (stop.id.clone(), stop.key.clone());
                self.note(Fact::Shared { token, at, key, group, to, first: group + 1, items, lanes: *lanes });
            }
            Work::Gather(value) => {
                let value = match value {
                    Some(w) => self.value(token, "Value", w)?,
                    None => self.run.known(token).and_then(|v| v.get("item")).map_or(Value::Null, |v| (**v).clone()),
                };
                if self.run.tokens.get(&token).is_none_or(|t| t.groups.is_empty()) {
                    self.pass(token, "out", Some(vec![value].into()));
                } else {
                    self.note(Fact::Held { token, at: stop.id.clone(), value });
                }
            }
            Work::Limit { many, per, by } => {
                let by = self.text(token, "Counted by", by)?;
                let at = self.out.gate(&stop.id, by.trim(), *many, *per);
                if at <= self.now {
                    self.pass(token, "out", None);
                } else {
                    self.sleep(token, stop, at, None, "out");
                }
            }
            Work::Post { event, about, data } => {
                let about = self.text(token, "About", about)?.trim().to_owned();
                let data = data.as_ref().map_or(Ok(Value::Null), |w| self.value(token, "Data", w))?;
                self.pass(token, "out", None);
                self.out.post(Ear { event: event.clone(), about }, data);
            }
        }
        Ok(())
    }
}

/// The words for a number that some server has answered with, or what it says itself.
fn reason(status: u16, body: &Value) -> String {
    let said = ["error", "message", "detail", "text"].iter().find_map(|k| match body.get(k)? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("message")?.as_str().map(str::to_owned),
        _ => None,
    });
    if let Some(s) = said.filter(|s| !s.trim().is_empty()) {
        return s.chars().take(160).collect();
    }
    match status {
        400 => "bad request",
        401 => "not signed in",
        402 => "payment required",
        403 => "forbidden",
        404 => "not found",
        408 => "too slow",
        409 => "conflict",
        422 => "not accepted",
        429 => "too many requests",
        500 => "broken",
        502 => "bad gateway",
        503 => "not available",
        504 => "gateway too slow",
        300..=399 => "it wants to send us somewhere else",
        _ => "no reason given",
    }
    .to_owned()
}

/// For the middle of an address. A secret keeps its marks until it is put in.
fn quoted(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || "-_.~".contains(c) || c == SECRET.0 || c == SECRET.1 {
            out.push(c);
        } else {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                out += &format!("%{b:02X}");
            }
        }
    }
    out
}

/// Reads the whole list again.
#[must_use]
pub fn replay<'a>(facts: impl IntoIterator<Item = (i64, &'a Fact)>) -> Run {
    let mut run = Run::default();
    for (at, fact) in facts {
        run.apply(at, fact);
    }
    run
}
