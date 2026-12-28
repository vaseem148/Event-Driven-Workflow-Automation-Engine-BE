//! The engine for the browser. The editor checks a workflow with it while somebody types, and tries it out before anything
//! is published. Everything goes over as JSON, and places in a text are counted as JavaScript counts them.

use std::{cell::Cell, sync::Arc};

use barid_engine::{
    SAMPLES,
    cron::Cron,
    dice::Dice,
    plan::{Plan, Problem},
    run::{Doing, Ear, Fact, Run, Token},
    sim::Sim,
    time, town,
    words::{METHODS, Oops, Scope, Text, Values, Words, show},
};
use serde_json::{Value, json};
use wasm_bindgen::prelude::wasm_bindgen;

/// Bytes on this side, halves of a character pair on the other.
fn place(text: &str, byte: usize) -> usize {
    text.char_indices().take_while(|(i, _)| *i < byte).map(|(_, c)| c.len_utf16()).sum()
}

fn wrong(text: &str, o: &Oops) -> Value {
    json!({ "wrong": o.text, "from": place(text, o.from), "to": place(text, o.to) })
}

/// The text of a field: `rules.2` is the condition of the third rule.
fn field<'a>(plan: &'a Plan, p: &Problem) -> &'a str {
    let Some(s) = plan.stations.iter().find(|s| s.id == p.station) else { return "" };
    let found = match p.field.split_once('.') {
        None => s.with.get(&p.field),
        Some((list, n)) => n.parse::<usize>().ok().and_then(|n| s.with.get(list)?.get(n)).and_then(|one| match list {
            "rules" => one.get("when"),
            _ => one.get(1),
        }),
    };
    found.and_then(Value::as_str).unwrap_or_default()
}

/// What is not right in a workflow yet.
#[wasm_bindgen]
#[must_use]
pub fn check(plan: &str) -> String {
    let plan: Plan = match serde_json::from_str(plan) {
        Ok(p) => p,
        Err(e) => return json!({ "wrong": e.to_string(), "problems": [] }).to_string(),
    };
    let problems = plan.build().1.into_iter().map(|p| {
        let text = field(&plan, &p);
        let (from, to) = (place(text, p.from), place(text, p.to));
        json!({ "station": p.station, "field": p.field, "text": p.text, "from": from, "to": to, "hard": p.hard })
    });
    json!({ "problems": problems.collect::<Vec<_>>() }).to_string()
}

fn values(text: &str) -> Values {
    let all: serde_json::Map<String, Value> = serde_json::from_str(text).unwrap_or_default();
    all.into_iter().map(|(k, v)| (k, Arc::new(v))).collect()
}

/// `{value}` or `{wrong, from, to}`.
#[wasm_bindgen]
#[must_use]
pub fn work_out(text: &str, known: &str, now: f64, east: i32) -> String {
    let (values, fuel) = (values(known), Cell::new(Scope::FUEL));
    let scope = Scope::new(&values, now as i64, east, &fuel);
    let out = match Words::read(text).and_then(|w| w.work_out(&scope)) {
        Ok(v) => json!({ "value": v }),
        Err(o) => wrong(text, &o),
    };
    out.to_string()
}

/// `{text}` or `{wrong, from, to}`. The secrets are only shown by their names.
#[wasm_bindgen]
#[must_use]
pub fn fill(text: &str, known: &str, now: f64, east: i32) -> String {
    let (values, fuel) = (values(known), Cell::new(Scope::FUEL));
    let scope = Scope::new(&values, now as i64, east, &fuel);
    let out = match Text::read(text).and_then(|t| t.fill(&scope, &|_, v| show(v))) {
        Ok(t) => json!({ "text": t }),
        Err(o) => wrong(text, &o),
    };
    out.to_string()
}

/// `{say, next}`: in words, and the next five times.
#[wasm_bindgen]
#[must_use]
pub fn clock(text: &str, now: f64, east: i32) -> String {
    let cron = match Cron::read(text) {
        Ok(c) => c,
        Err(e) => return json!({ "wrong": e }).to_string(),
    };
    let next: Vec<i64> = std::iter::successors(cron.next(now as i64, east), |t| cron.next(*t, east)).take(5).collect();
    json!({ "say": cron.say(), "next": next }).to_string()
}

/// Milliseconds, or -1 when it is no span of time.
#[wasm_bindgen]
#[must_use]
pub fn span(text: &str) -> f64 {
    time::span(text).map_or(-1.0, |ms| ms as f64)
}

/// Everything that can be done with a value: `[name, for what, how, what it does]`.
#[wasm_bindgen]
#[must_use]
pub fn methods() -> String {
    json!(METHODS).to_string()
}

#[wasm_bindgen]
#[must_use]
pub fn samples() -> String {
    let all = SAMPLES.iter().map(|s| {
        let plan: Value = serde_json::from_str(s.3).unwrap_or_default();
        json!({ "id": s.0, "name": s.1, "about": s.2, "plan": plan })
    });
    Value::Array(all.collect()).to_string()
}

fn capsule((id, t): (&u32, &Token)) -> Value {
    let (doing, wake, why) = match &t.doing {
        Doing::Ready => ("ready", None, None),
        Doing::Calling(_) => ("calling", None, None),
        Doing::Retry(at) => ("retry", Some(*at), None),
        Doing::Asleep { until, .. } => ("asleep", Some(*until), None),
        Doing::Held(_) => ("held", None, None),
        Doing::Parked => ("parked", None, None),
        Doing::Dead(why) => ("dead", None, Some(why.as_str())),
    };
    json!({ "token": id, "at": t.at, "doing": doing, "since": t.since, "wake": wake, "tries": t.tries, "why": why })
}

fn known(run: &Run, token: u32) -> Option<Value> {
    let all = run.known(token)?;
    Some(Value::Object(all.iter().map(|(k, v)| (k.clone(), v.as_ref().clone())).collect()))
}

/// What the last capsule knew that came to this station. The facts are `[[time, fact], …]`.
fn arrived<'a>(facts: impl IntoIterator<Item = &'a (i64, Fact)>, station: &str) -> Option<Value> {
    let mut run = Run::default();
    let mut found = None;
    for (at, fact) in facts {
        run.apply(*at, fact);
        let here = match fact {
            Fact::Began { .. } => Some(0),
            Fact::Passed { into, .. } => into.iter().find(|n| n.to == station).map(|n| n.token),
            Fact::Shared { to, first, .. } => to.iter().position(|t| t == station).map(|i| first + i as u32),
            Fact::Met { tokens, .. } => tokens.first().copied(),
            _ => None,
        };
        if let Some(id) = here.filter(|id| run.tokens.get(id).is_some_and(|t| t.at == station)) {
            found = known(&run, id);
        }
    }
    found
}

/// A run to look at, forwards and backwards.
#[wasm_bindgen]
pub struct Tape(Vec<(i64, Fact)>);

#[wasm_bindgen]
impl Tape {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new(facts: &str) -> Self {
        let all: Vec<(i64, Value)> = serde_json::from_str(facts).unwrap_or_default();
        Self(all.into_iter().filter_map(|(at, f)| Some((at, serde_json::from_value(f).ok()?))).collect())
    }

    /// Where the capsules are after so many facts.
    #[must_use]
    pub fn at(&self, many: usize) -> String {
        let run = barid_engine::run::replay(self.0.iter().take(many).map(|(at, f)| (*at, f)));
        let all: Vec<Value> = run.tokens.iter().map(capsule).collect();
        json!({ "status": run.status().name(), "capsules": all }).to_string()
    }

    /// What was known when a capsule came to this station. `null` if none did.
    #[must_use]
    pub fn known(&self, station: &str) -> String {
        arrived(&self.0, station).unwrap_or_default().to_string()
    }
}

/// A workflow in a small world of its own. Nothing leaves it.
#[wasm_bindgen]
pub struct Trial {
    sim: Sim,
    told: Vec<usize>,
    letters: usize,
}

#[wasm_bindgen]
impl Trial {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new(plan: &str, now: f64, east: i32) -> Self {
        let plan: Plan = serde_json::from_str(plan).unwrap_or_default();
        Self { sim: Sim::new(&plan, now as i64, east), told: vec![], letters: 0 }
    }

    /// Puts something in at a start, and gives the number of the run.
    pub fn send(&mut self, station: &str, data: &str, seed: &str) -> usize {
        self.sim.begin(station, serde_json::from_str(data).unwrap_or_default(), seed)
    }

    /// `fine`, `slow` or `down`.
    pub fn mood(&mut self, service: &str, mood: &str) {
        if let Ok(mood) = serde_json::from_value(mood.into()) {
            self.sim.moods.insert(service.to_owned(), mood);
        }
    }

    /// Whether somebody answers the questions after a while.
    pub fn manager(&mut self, there: bool) {
        self.sim.manager = there;
    }

    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn now(&self) -> f64 {
        self.sim.now as f64
    }

    /// When something happens next, or -1.
    #[must_use]
    pub fn next(&self) -> f64 {
        self.sim.next().map_or(-1.0, |ms| ms as f64)
    }

    /// Lets the time go on, and tells what has happened since it was asked the last time.
    pub fn until(&mut self, ms: f64) -> String {
        self.sim.until(ms as i64);
        self.told.resize(self.sim.flights.len(), 0);
        let mut all = vec![];
        for (run, (f, told)) in self.sim.flights.iter().zip(&mut self.told).enumerate() {
            if f.facts.len() > *told {
                all.push(json!({ "run": run, "status": f.run.status().name(), "facts": &f.facts[*told..] }));
                *told = f.facts.len();
            }
        }
        let letters = self.sim.letters[self.letters..].iter().map(|(at, run, l)| {
            json!({ "at": at, "run": run, "way": l.by, "who": l.to, "subject": l.subject, "text": l.text })
        });
        let letters: Vec<Value> = letters.collect();
        self.letters = self.sim.letters.len();
        let open = self.sim.open.iter().map(|o| {
            let q = &o.question;
            json!({
                "code": o.code, "run": o.run, "token": o.token, "title": q.title, "text": q.text, "yes": q.yes, "no": q.no,
                "until": q.until,
            })
        });
        json!({ "now": self.sim.now, "runs": all, "letters": letters, "open": open.collect::<Vec<_>>() }).to_string()
    }

    /// Everything that is on its way: `[{run, token, at, doing, …}]`.
    #[must_use]
    pub fn capsules(&self) -> String {
        let of = |(run, f): (usize, &barid_engine::sim::Flight)| {
            let all = f.run.tokens.iter().map(capsule).map(move |mut c| {
                c["run"] = run.into();
                c
            });
            all.collect::<Vec<_>>()
        };
        Value::Array(self.sim.flights.iter().enumerate().flat_map(of).collect()).to_string()
    }

    /// All that has happened to a run.
    #[must_use]
    pub fn facts(&self, run: usize) -> String {
        json!(self.sim.flights.get(run).map(|f| &f.facts)).to_string()
    }

    /// What was known when a capsule came to this station. The newest run comes first, and `null` means that none did.
    #[must_use]
    pub fn known(&self, station: &str) -> String {
        self.sim.flights.iter().rev().find_map(|f| arrived(&f.facts, station)).unwrap_or_default().to_string()
    }

    pub fn answer(&mut self, code: &str, yes: bool) {
        self.sim.answer(code, yes);
    }

    pub fn post(&mut self, event: &str, about: &str, data: &str) {
        let ear = Ear { event: event.to_owned(), about: about.to_owned() };
        self.sim.post(&ear, &serde_json::from_str(data).unwrap_or_default());
    }

    pub fn revive(&mut self, run: usize, token: u32) {
        self.sim.revive(run, token);
    }

    /// The lights go out and come back: every run is read from its journal again, and goes on.
    pub fn restart(&mut self) {
        (0..self.sim.flights.len()).for_each(|run| self.sim.restart(run));
    }

    pub fn discard(&mut self, run: usize, token: u32) {
        self.sim.drop(run, token);
    }
}

/// An order as the people in the practice town send them.
#[wasm_bindgen]
#[must_use]
pub fn order(seed: &str, number: f64) -> String {
    town::order(&mut Dice::of(seed), number as i64).to_string()
}

/// How a bank or a shop in the practice town is called.
#[wasm_bindgen]
#[must_use]
pub fn services() -> String {
    json!(town::SERVICES).to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn read(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn places_are_counted_as_the_browser_does() {
        let text = "“📨” + nobody";
        let v = read(&work_out(text, "{}", 0.0, 0));
        let units: Vec<u16> = text.encode_utf16().collect();
        let (from, to) = (v["from"].as_u64().unwrap() as usize, v["to"].as_u64().unwrap() as usize);
        assert!(from < to && to <= units.len(), "{v}");
        let v = read(&work_out("\"📨📨\" + nobody", "{}", 0.0, 0));
        assert_eq!((v["from"].as_u64(), v["to"].as_u64()), (Some(9), Some(15)), "{v}");
        let v = read(&fill("Hallo {{ name }}, {{ total * 2 }}", r#"{"name":"Zoë","total":1.1}"#, 0.0, 0));
        assert_eq!(v["text"], "Hallo Zoë, 2.2");
    }

    #[test]
    fn a_trial_tells_everything_once() {
        let plan = SAMPLES[0].3;
        let now = 1_798_441_200_000.0;
        let mut t = Trial::new(plan, now, 240);
        t.manager(true);
        let hook = read(plan)["stations"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(t.send(&hook, &order("a", 7.0), "x"), 0);
        let mut facts = 0;
        while t.next() > 0.0 {
            let next = t.next();
            let v = read(&t.until(next));
            facts += v["runs"].as_array().unwrap().iter().map(|r| r["facts"].as_array().unwrap().len()).sum::<usize>();
        }
        let all = t.facts(0);
        assert_eq!(read(&all).as_array().unwrap().len(), facts);
        assert_eq!(read(&t.capsules()), json!([]));
        let tape = Tape::new(&all);
        assert_eq!(read(&tape.at(facts))["status"], "done");
        assert_eq!(read(&tape.at(1))["capsules"][0]["at"], hook.as_str());
        let last = read(plan)["stations"].as_array().unwrap().len() - 1;
        let _ = tape.known(&last.to_string());
        assert_eq!(read(&tape.known(&hook))["event"]["number"], read(&order("a", 7.0))["number"]);
    }

    #[test]
    fn what_is_wrong_has_a_place() {
        let mut plan = read(SAMPLES[0].3);
        let at = plan["stations"].as_array().unwrap().iter().position(|s| s["kind"] == "split").unwrap();
        plan["stations"][at]["with"]["rules"][0]["when"] = "\"ü\" == nobody".into();
        let v = read(&check(&plan.to_string()));
        let p = v["problems"].as_array().unwrap().iter().find(|p| p["field"] == "rules.0").unwrap();
        assert_eq!((p["from"].as_u64(), p["to"].as_u64(), p["hard"].as_bool()), (Some(7), Some(13), Some(true)), "{v}");
        assert!(read(&clock("0 9 * * 1-5", 0.0, 240))["next"].as_array().unwrap().len() == 5);
        assert!((span("2 days") - 172_800_000.0).abs() < 1.0 && span("soon") < 0.0);
    }
}
