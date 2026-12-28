//! A workflow as somebody has drawn it, and the same thing ready to run.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::{
    cron::Cron,
    tell::By,
    time,
    words::{Node, Oops, Text, Words, names},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub stations: Vec<Station>,
    pub tubes: Vec<Tube>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Station {
    pub id: String,
    pub kind: String,
    /// What it is called in expressions: `bank` in `bank.body.receipt`.
    pub key: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub with: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tube {
    pub from: String,
    pub out: String,
    pub to: String,
}

/// Something that is not right yet. With a hard one, a workflow cannot be published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub station: String,
    pub field: String,
    pub text: String,
    pub from: usize,
    pub to: usize,
    pub hard: bool,
}

// ---- what can be filled in ----------------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Hook {
    /// The same letter twice counts once. This says what makes two letters the same.
    pub once: String,
    /// The secret with which the sender signs.
    pub secret: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Clock {
    cron: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Heard {
    event: String,
}

#[derive(Deserialize)]
#[serde(default)]
struct Ask {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: String,
    times: u32,
    pause: String,
    most: String,
}

impl Default for Ask {
    fn default() -> Self {
        Self {
            method: "POST".into(),
            url: String::new(),
            headers: vec![],
            body: String::new(),
            times: 5,
            pause: "10 seconds".into(),
            most: "20 seconds".into(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Tell {
    by: String,
    to: String,
    from: String,
    subject: String,
    text: String,
    secret: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Split {
    rules: Vec<Rule>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Rule {
    id: String,
    name: String,
    when: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Wait {
    mode: String,
    long: String,
    until: String,
    event: String,
    about: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Person {
    title: String,
    text: String,
    yes: String,
    no: String,
    long: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Shape {
    fields: Vec<(String, String)>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Each {
    list: String,
    lanes: u32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Gather {
    value: String,
}

#[derive(Deserialize)]
#[serde(default)]
struct Limit {
    many: u32,
    per: String,
    by: String,
}

impl Default for Limit {
    fn default() -> Self {
        Self { many: 1, per: "1 minute".into(), by: String::new() }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Post {
    event: String,
    about: String,
    data: String,
}

// ---- ready to run -------------------------------------------------------------------------------------------------

/// How often something is tried, and how long it waits in between.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    pub times: u32,
    pub pause: i64,
    /// For one answer.
    pub most: i64,
}

#[derive(Debug)]
pub enum Work {
    /// Something in it cannot be read. Whoever comes here learns why.
    Broken(String),
    Start,
    Ask {
        method: String,
        url: Text,
        headers: Vec<(String, Text)>,
        body: Option<Words>,
        patience: Patience,
    },
    Tell {
        by: By,
        to: Text,
        from: Text,
        subject: Text,
        text: Text,
        secret: String,
        patience: Patience,
    },
    /// The outlet, its name and when it is taken.
    Split(Vec<(String, String, Words)>),
    Sleep(i64),
    Until(Words),
    Listen {
        event: String,
        about: Text,
        most: i64,
    },
    Person {
        title: Text,
        text: Text,
        yes: String,
        no: String,
        most: i64,
    },
    Shape(Vec<(String, Words)>),
    Each {
        list: Words,
        lanes: u32,
    },
    Gather(Option<Words>),
    Limit {
        many: u32,
        per: i64,
        by: Text,
    },
    Post {
        event: String,
        about: Text,
        data: Option<Words>,
    },
}

#[derive(Debug)]
pub struct Stop {
    pub id: String,
    pub kind: String,
    pub key: String,
    pub name: String,
    pub work: Work,
    /// Which outlet leads where.
    pub tubes: Vec<(String, Vec<String>)>,
}

impl Stop {
    #[must_use]
    pub fn next(&self, out: &str) -> &[String] {
        self.tubes.iter().find(|t| t.0 == out).map_or(&[], |t| &t.1)
    }
}

#[derive(Debug, Default)]
pub struct Graph {
    pub stops: HashMap<String, Stop>,
}

pub const STARTS: [&str; 4] = ["hook", "clock", "hand", "heard"];
pub const KINDS: [&str; 14] = [
    "hook", "clock", "hand", "heard", "ask", "tell", "split", "wait", "person", "shape", "each", "gather", "limit",
    "post",
];
const TAKEN: [&str; 15] = [
    "event", "item", "index", "run", "secret", "now", "min", "max", "true", "false", "null", "nothing", "and", "or",
    "not",
];

/// A name that expressions can use.
#[must_use]
pub fn good_key(key: &str) -> bool {
    key.len() <= 40
        && key.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !TAKEN.contains(&key)
}

impl Station {
    /// The outlets of this station.
    #[must_use]
    pub fn outs(&self) -> Vec<String> {
        let all: &[&str] = match self.kind.as_str() {
            "ask" => &["out", "no", "failed"],
            "tell" => &["out", "failed"],
            "wait" if self.with.get("mode").and_then(Value::as_str) == Some("event") => &["out", "late"],
            "person" => &["yes", "no", "late"],
            "each" => &["item", "empty"],
            "split" => {
                let rules = self.with.get("rules").and_then(Value::as_array);
                let ids = rules.into_iter().flatten().filter_map(|r| r.get("id")?.as_str().map(str::to_owned));
                return ids.chain(["else".to_owned()]).collect();
            }
            _ => &["out"],
        };
        all.iter().map(|s| (*s).to_owned()).collect()
    }
}

struct Checker<'a> {
    station: &'a Station,
    /// What the keys mean, and which of them have been filled when somebody arrives here.
    keys: &'a HashSet<&'a str>,
    before: HashSet<&'a str>,
    listed: bool,
    found: Vec<Problem>,
}

impl Checker<'_> {
    fn say(&mut self, field: &str, text: impl Into<String>, hard: bool) {
        self.at(field, &Oops { text: text.into(), from: 0, to: 0 }, hard);
    }
    fn at(&mut self, field: &str, o: &Oops, hard: bool) {
        self.found.push(Problem {
            station: self.station.id.clone(),
            field: field.to_owned(),
            text: o.text.clone(),
            from: o.from,
            to: o.to,
            hard,
        });
    }

    fn known(&mut self, field: &str, node: &Node) {
        for (name, from, to) in names(node) {
            let text = match name.as_str() {
                "event" | "run" | "secret" => continue,
                "item" | "index" if self.listed => continue,
                "item" | "index" => format!("“{name}” only means something after a station that hands out a list."),
                n if self.before.contains(n) => continue,
                n if n == self.station.key => "This station has no result yet when it begins.".into(),
                n if self.keys.contains(n) => format!("“{n}” is not on the way here, so it is always empty."),
                n => {
                    let near = crate::words::near(n, self.before.iter().copied());
                    let hint = near.map_or(String::new(), |w| format!(" Did you mean “{w}”?"));
                    self.at(field, &Oops { text: format!("There is no “{n}” here.{hint}"), from, to }, true);
                    continue;
                }
            };
            self.at(field, &Oops { text, from, to }, false);
        }
    }

    fn words(&mut self, field: &str, text: &str) -> Option<Words> {
        match Words::read(text) {
            Ok(w) => {
                self.known(field, &w.node);
                Some(w)
            }
            Err(o) => {
                self.at(field, &o, true);
                None
            }
        }
    }

    /// Something that may be left out.
    fn maybe(&mut self, field: &str, text: &str) -> Option<Words> {
        if text.trim().is_empty() { None } else { self.words(field, text) }
    }

    fn text(&mut self, field: &str, text: &str, needed: &str) -> Text {
        if text.trim().is_empty() && !needed.is_empty() {
            self.say(field, needed, true);
        }
        match Text::read(text) {
            Ok(t) => {
                let holes: Vec<Node> = t.holes().cloned().collect();
                holes.iter().for_each(|n| self.known(field, n));
                t
            }
            Err(o) => {
                self.at(field, &o, true);
                Text { parts: vec![] }
            }
        }
    }

    fn span(&mut self, field: &str, text: &str, most: i64) -> i64 {
        match time::span(text) {
            Some(ms) if ms > 0 && ms <= most => ms,
            Some(0) => {
                self.say(field, "This is no time at all.", true);
                0
            }
            Some(_) => {
                self.say(field, format!("At most {}.", time::say(most)), true);
                0
            }
            None => {
                self.say(field, "How long? For example “2 days” or “30 minutes”.", true);
                0
            }
        }
    }

    fn event(&mut self, field: &str, name: &str) -> String {
        let name = name.trim();
        if name.is_empty() {
            self.say(field, "Which event? For example parcel.delivered.", true);
        } else if name.len() > 80 || !name.chars().all(|c| c.is_alphanumeric() || "._-/".contains(c)) {
            self.say(field, "The name of an event has letters, numbers, dots and dashes.", true);
        }
        name.to_owned()
    }

    fn read<T: DeserializeOwned>(&mut self) -> Option<T> {
        match serde_json::from_value(Value::Object(self.station.with.clone())) {
            Ok(v) => Some(v),
            Err(e) => {
                self.say("", format!("The settings of this station cannot be read: {e}."), true);
                None
            }
        }
    }

    fn work(&mut self) -> Option<Work> {
        const YEAR: i64 = 400 * time::DAY;
        Some(match self.station.kind.as_str() {
            "hook" => {
                let h: Hook = self.read()?;
                self.maybe("once", &h.once);
                Work::Start
            }
            "hand" => Work::Start,
            "clock" => {
                let c: Clock = self.read()?;
                if let Err(e) = Cron::read(&c.cron) {
                    self.say("cron", e, true);
                }
                Work::Start
            }
            "heard" => {
                let h: Heard = self.read()?;
                self.event("event", &h.event);
                Work::Start
            }
            "ask" => {
                let a: Ask = self.read()?;
                let method = a.method.trim().to_uppercase();
                if !["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&method.as_str()) {
                    self.say("method", "GET, POST, PUT, PATCH or DELETE.", true);
                }
                let url = self.text("url", &a.url, "Which address should be asked?");
                let web = a.url.trim_start();
                if !web.is_empty() && !["http://", "https://", "{{"].iter().any(|p| web.starts_with(p)) {
                    self.say("url", "An address begins with https://", true);
                }
                let mut headers = vec![];
                for (i, (name, value)) in a.headers.iter().enumerate() {
                    let name = name.trim().to_lowercase();
                    if name.is_empty() {
                        continue;
                    }
                    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                        self.say(&format!("headers.{i}"), format!("“{name}” is no name for a header."), true);
                    }
                    headers.push((name, self.text(&format!("headers.{i}"), value, "")));
                }
                let body = if method == "GET" { None } else { self.maybe("body", &a.body) };
                let patience = self.patience(a.times, &a.pause, &a.most);
                Work::Ask { method, url, headers, body, patience }
            }
            "tell" => {
                let t: Tell = self.read()?;
                let Some(by) = By::named(&t.by) else {
                    self.say("by", "How should the message go out?", true);
                    return None;
                };
                let (secret, from, subject) = by.needs();
                if secret && t.secret.trim().is_empty() {
                    self.say("secret", "This service wants a key. Which secret is it?", true);
                }
                let to = if by == By::Slack { "" } else { "Who should get it?" };
                Work::Tell {
                    by,
                    to: self.text("to", &t.to, to),
                    from: self.text("from", &t.from, if from { "Who is it from?" } else { "" }),
                    subject: self.text("subject", &t.subject, if subject { "What is it about?" } else { "" }),
                    text: self.text("text", &t.text, "What should it say?"),
                    secret: t.secret.trim().to_owned(),
                    patience: Patience { times: 5, pause: 10 * time::SECOND, most: 20 * time::SECOND },
                }
            }
            "split" => {
                let s: Split = self.read()?;
                if s.rules.is_empty() {
                    self.say("rules", "It needs at least one rule.", true);
                }
                let mut rules = vec![];
                for (i, r) in s.rules.iter().enumerate() {
                    if r.id.is_empty() || r.id == "else" || s.rules[..i].iter().any(|o| o.id == r.id) {
                        self.say("rules", "Every rule needs an outlet of its own.", true);
                    }
                    let field = format!("rules.{i}");
                    if r.when.trim().is_empty() {
                        self.say(&field, "When should a capsule go this way?", true);
                    } else if let Some(w) = self.words(&field, &r.when) {
                        rules.push((r.id.clone(), r.name.clone(), w));
                    }
                }
                Work::Split(rules)
            }
            "wait" => {
                let w: Wait = self.read()?;
                match w.mode.as_str() {
                    "" | "time" => Work::Sleep(self.span("long", &w.long, YEAR)),
                    "until" => {
                        if w.until.trim().is_empty() {
                            self.say("until", "Until when?", true);
                        }
                        Work::Until(self.maybe("until", &w.until)?)
                    }
                    "event" => Work::Listen {
                        event: self.event("event", &w.event),
                        about: self.text("about", &w.about, "About what? For example {{ order.number }}."),
                        most: self.span("long", &w.long, YEAR),
                    },
                    _ => {
                        self.say("mode", "It waits for a time or for an event.", true);
                        return None;
                    }
                }
            }
            "person" => {
                let p: Person = self.read()?;
                let or =
                    |t: &str, usual: &str| if t.trim().is_empty() { usual.to_owned() } else { t.trim().to_owned() };
                Work::Person {
                    title: self.text("title", &p.title, "What is the question?"),
                    text: self.text("text", &p.text, ""),
                    yes: or(&p.yes, "Yes"),
                    no: or(&p.no, "No"),
                    most: self.span("long", &or(&p.long, "7 days"), YEAR),
                }
            }
            "shape" => {
                let s: Shape = self.read()?;
                let mut fields = vec![];
                for (i, (name, text)) in s.fields.iter().enumerate() {
                    let field = format!("fields.{i}");
                    if name.trim().is_empty() {
                        self.say(&field, "This field needs a name.", true);
                    }
                    if let Some(w) = self.words(&field, text) {
                        fields.push((name.trim().to_owned(), w));
                    }
                }
                if s.fields.is_empty() {
                    self.say("fields", "It needs at least one field.", true);
                }
                Work::Shape(fields)
            }
            "each" => {
                let e: Each = self.read()?;
                if e.list.trim().is_empty() {
                    self.say("list", "Which list? For example order.items.", true);
                }
                Work::Each { list: self.maybe("list", &e.list)?, lanes: e.lanes.min(1000) }
            }
            "gather" => {
                let g: Gather = self.read()?;
                Work::Gather(self.maybe("value", &g.value))
            }
            "limit" => {
                let l: Limit = self.read()?;
                if !(1..=10_000).contains(&l.many) {
                    self.say("many", "Between 1 and 10,000.", true);
                }
                Work::Limit {
                    many: l.many.max(1),
                    per: self.span("per", &l.per, 31 * time::DAY),
                    by: self.text("by", &l.by, ""),
                }
            }
            "post" => {
                let p: Post = self.read()?;
                Work::Post {
                    event: self.event("event", &p.event),
                    about: self.text("about", &p.about, ""),
                    data: self.maybe("data", &p.data),
                }
            }
            _ => {
                self.say("", "Nobody knows this kind of station.", true);
                return None;
            }
        })
    }

    fn patience(&mut self, times: u32, pause: &str, most: &str) -> Patience {
        if !(1..=20).contains(&times) {
            self.say("times", "Between 1 and 20 times.", true);
        }
        Patience {
            times: times.clamp(1, 20),
            pause: self.span("pause", pause, time::DAY),
            most: self.span("most", most, 2 * time::MINUTE),
        }
    }
}

/// Everybody who can be reached from here along these ways.
fn reach<'a>(from: &'a str, ways: &HashMap<&'a str, Vec<&'a str>>) -> HashSet<&'a str> {
    let (mut seen, mut todo) = (HashSet::new(), vec![from]);
    while let Some(at) = todo.pop() {
        for to in ways.get(at).into_iter().flatten() {
            if seen.insert(*to) {
                todo.push(to);
            }
        }
    }
    seen
}

impl Plan {
    /// Makes it ready to run, and says everything that is not right. A station with a mistake in it stays where it is, and
    /// says so to whoever arrives there.
    #[must_use]
    pub fn build(&self) -> (Graph, Vec<Problem>) {
        let mut found = vec![];
        let say = |station: &str, field: &str, text: &str, hard: bool| Problem {
            station: station.to_owned(),
            field: field.to_owned(),
            text: text.to_owned(),
            from: 0,
            to: 0,
            hard,
        };
        let by_id: HashMap<&str, &Station> = self.stations.iter().map(|s| (s.id.as_str(), s)).collect();
        if by_id.len() < self.stations.len() {
            found.push(say("", "", "Two stations have the same number.", true));
        }
        if self.stations.len() > 150 || self.tubes.len() > 400 {
            found.push(say(
                "",
                "",
                "This is too big for one workflow. Send an event from one to the next instead.",
                true,
            ));
        }
        let start = |s: &Station| STARTS.contains(&s.kind.as_str());
        if !self.stations.iter().any(start) {
            found.push(say("", "", "It needs a station where a capsule comes in.", true));
        }
        let mut keys = HashSet::new();
        for s in &self.stations {
            if !good_key(&s.key) {
                found.push(say(
                    &s.id,
                    "key",
                    "Letters and numbers, without spaces, and none of the words that mean something else.",
                    true,
                ));
            } else if !keys.insert(s.key.as_str()) {
                found.push(say(&s.id, "key", "Another station has this short name already.", true));
            }
        }
        type Ways<'a> = HashMap<&'a str, Vec<&'a str>>;
        let (mut on, mut back) = (Ways::new(), Ways::new());
        let mut tubes: HashMap<&str, Vec<(String, Vec<String>)>> = HashMap::new();
        let mut seen = HashSet::new();
        for t in &self.tubes {
            let ends = by_id.get(t.from.as_str()).zip(by_id.get(t.to.as_str()));
            let Some((from, to)) = ends.filter(|(f, to)| !start(to) && f.outs().contains(&t.out)) else {
                found.push(say(&t.from, "", "A tube of this station ends nowhere.", true));
                continue;
            };
            if !seen.insert(t) {
                continue;
            }
            on.entry(&from.id).or_default().push(&to.id);
            back.entry(&to.id).or_default().push(&from.id);
            let mine = tubes.entry(&from.id).or_default();
            match mine.iter_mut().find(|m| m.0 == t.out) {
                Some(m) => m.1.push(t.to.clone()),
                None => mine.push((t.out.clone(), vec![t.to.clone()])),
            }
        }
        // Going back to try again is fine, as long as there is a pause on the way.
        let pause = |id: &str| by_id.get(id).is_some_and(|s| matches!(s.kind.as_str(), "wait" | "person"));
        let quick: HashMap<&str, Vec<&str>> = on
            .iter()
            .filter(|(from, _)| !pause(from))
            .map(|(from, to)| (*from, to.iter().copied().filter(|t| !pause(t)).collect()))
            .collect();
        if let Some(s) = self.stations.iter().find(|s| reach(&s.id, &quick).contains(s.id.as_str())) {
            found.push(say(
                &s.id,
                "",
                "From here it goes round in a circle without a pause. Put a waiting station into it.",
                true,
            ));
        }
        let mut stops = HashMap::new();
        for s in &self.stations {
            let before = reach(&s.id, &back);
            if !start(s) && !before.iter().any(|b| by_id.get(b).is_some_and(|b| start(b))) {
                found.push(say(&s.id, "", "No tube leads here.", false));
            }
            let above: Vec<&Station> = before.iter().filter_map(|b| by_id.get(b).copied()).collect();
            let many = |s: &&Station| {
                s.kind == "each" || tubes.get(s.id.as_str()).is_some_and(|t| t.iter().any(|t| t.1.len() > 1))
            };
            if s.kind == "gather" && !above.is_empty() && !above.iter().any(many) {
                found.push(say(
                    &s.id,
                    "",
                    "There is only one capsule on the way here, so there is nothing to wait for.",
                    false,
                ));
            }
            let mut c = Checker {
                station: s,
                keys: &keys,
                before: above.iter().map(|b| b.key.as_str()).collect(),
                listed: above.iter().any(|b| b.kind == "each"),
                found: vec![],
            };
            let work = c.work();
            let hard = c.found.iter().find(|p| p.hard).map(|p| p.text.clone());
            let work = match (work, hard) {
                (Some(w), None) => w,
                (_, why) => Work::Broken(why.unwrap_or_else(|| "Something is missing here.".into())),
            };
            found.append(&mut c.found);
            stops.insert(
                s.id.clone(),
                Stop {
                    id: s.id.clone(),
                    kind: s.kind.clone(),
                    key: s.key.clone(),
                    name: s.name.clone(),
                    work,
                    tubes: tubes.remove(s.id.as_str()).unwrap_or_default(),
                },
            );
        }
        (Graph { stops }, found)
    }
}
