//! The four workflows that come with Barid, and some small ones with a trap in them.
#![allow(clippy::unwrap_used)]

use barid_engine::{
    SAMPLES,
    plan::{Graph, Plan, Tube},
    run::{Doing, Fact, Status, replay},
    sim::Sim,
    time::{self, DAY, HOUR, MINUTE, SECOND},
    town::Mood,
};
use serde_json::{Value, json};

fn sample(name: &str) -> Plan {
    let s = SAMPLES.iter().find(|s| s.0 == name).unwrap();
    serde_json::from_str(s.3).unwrap()
}

fn start() -> i64 {
    time::read("2026-12-28T09:00", 240).unwrap()
}

fn first(plan: &Plan) -> Value {
    plan.stations.iter().find_map(|s| s.with.get("sample")).cloned().unwrap_or_default()
}

/// Whether the bank likes a card is chance. This finds a number with which an order gets to this station.
fn lucky(plan: &Plan, order: &Value, station: &str) -> String {
    let good = |seed: &String| {
        let mut sim = Sim::new(plan, start(), 240);
        sim.begin("order", order.clone(), seed);
        sim.until(start() + 20 * MINUTE);
        way(&sim, 0).iter().any(|w| w == station)
    };
    (0..50).map(|i| format!("lucky {i} ")).find(good).unwrap()
}

/// The keys of the stations that a run has left, one after the other, with the outlets it took.
fn way(sim: &Sim, run: usize) -> Vec<String> {
    let of = |f: &Fact| match f {
        Fact::Passed { at, out, .. } => Some(if out == "out" { at.clone() } else { format!("{at}.{out}") }),
        Fact::Shared { at, .. } => Some(format!("{at}.item")),
        Fact::Died { at, .. } => Some(format!("{at} died")),
        _ => None,
    };
    sim.flights[run].facts.iter().filter_map(|(_, f)| of(f)).collect()
}

#[test]
fn the_samples_are_good() {
    for (name, title, about, text) in SAMPLES {
        let plan: Plan = serde_json::from_str(text).unwrap();
        let (_, problems) = plan.build();
        assert_eq!(problems, [], "{name}");
        assert!(!title.is_empty() && about.ends_with('.'));
        for (i, a) in plan.stations.iter().enumerate() {
            for b in &plan.stations[..i] {
                assert!((a.x - b.x).abs() >= 7 || (a.y - b.y).abs() >= 8, "{name}: {} stands on {}", a.id, b.id);
            }
        }
    }
}

#[test]
fn an_order_reaches_the_door() {
    let plan = sample("door");
    let mut ends = std::collections::BTreeMap::new();
    for i in 0..200 {
        let mut sim = Sim::new(&plan, start(), 240);
        sim.manager = true;
        sim.begin("order", first(&plan), &format!("order {i} "));
        sim.until(start() + 6 * DAY);
        let f = &sim.flights[0];
        assert_eq!(f.run.status(), Status::Done, "{:?}", f.facts.last());
        assert_eq!(replay(f.facts.iter().map(|(at, f)| (*at, f))), f.run);
        *ends.entry(way(&sim, 0).last().unwrap().clone()).or_insert(0) += 1;
        for (_, _, l) in &sim.letters {
            assert!(!l.text.contains("{{") && !l.text.contains("null") && l.text.len() > 20, "{}", l.text);
        }
    }
    // Most arrive, and each of the other ends is seen as well.
    assert!(ends["thanks"] > 130, "{ends:?}");
    for end in ["sold_out", "declined", "lost"] {
        assert!(ends[end] > 0, "{ends:?}");
    }
}

#[test]
fn the_bank_is_down_for_a_while() {
    let plan = sample("door");
    let mut sim = Sim::new(&plan, start(), 240);
    sim.moods.insert("bank".into(), Mood::Down);
    let run = sim.begin("order", first(&plan), &lucky(&plan, &first(&plan), "sent"));
    sim.until(start() + 70 * SECOND);
    let tries = |sim: &Sim| sim.flights[run].facts.iter().filter(|(_, f)| matches!(f, Fact::Failed { .. })).count();
    assert_eq!(sim.flights[run].run.status(), Status::Moving);
    assert!(tries(&sim) >= 2, "{:?}", way(&sim, run));
    sim.moods.clear();
    sim.until(start() + 10 * MINUTE);
    assert!(way(&sim, run).contains(&"sent".to_owned()), "{:?}", sim.flights[run].facts);
    // The pauses grow.
    let failed: Vec<i64> = sim.flights[run]
        .facts
        .iter()
        .filter_map(|(at, f)| if let Fact::Failed { again, .. } = f { Some(again - at) } else { None })
        .collect();
    assert!(failed.windows(2).all(|p| p[1] > p[0]), "{failed:?}");
}

#[test]
fn a_dead_letter_can_be_sent_again() {
    let plan = sample("door");
    let mut sim = Sim::new(&plan, start(), 240);
    sim.moods.insert("bank".into(), Mood::Down);
    let run = sim.begin("order", first(&plan), &lucky(&plan, &first(&plan), "sent"));
    sim.until(start() + 5 * HOUR);
    assert_eq!(sim.flights[run].run.status(), Status::Dead);
    let (id, token) = sim.flights[run].run.tokens.iter().next().unwrap();
    assert_eq!(token.doing, Doing::Dead("503 closed at the moment, after 6 tries".into()));
    let id = *id;
    sim.moods.clear();
    sim.revive(run, id);
    sim.until(start() + 6 * HOUR);
    assert!(way(&sim, run).contains(&"courier".to_owned()), "{:?}", way(&sim, run));
}

#[test]
fn a_no_is_an_answer_and_silence_is_none() {
    let mut plan = sample("door");
    let ask = |plan: &Plan, seed: &str, mood: Mood| {
        let mut sim = Sim::new(plan, start(), 240);
        sim.moods.insert("bank".into(), mood);
        let run = sim.begin("order", first(plan), seed);
        sim.until(start() + 5 * HOUR);
        let tries =
            sim.flights[run].facts.iter().filter(|(_, f)| matches!(f, Fact::Called { at, .. } if at == "bank")).count();
        (way(&sim, run), tries, sim.flights[run].run.status())
    };
    let declined = lucky(&plan, &first(&plan), "declined");
    // The card is declined: nobody asks a second time, and the customer hears of it.
    let (stops, tries, _) = ask(&plan, &declined, Mood::Fine);
    assert_eq!(stops[stops.len() - 2..], ["bank.no", "declined"]);
    assert_eq!(tries, 1);
    // Nobody is there: that is no reason to ask for another card.
    let (stops, tries, status) = ask(&plan, &declined, Mood::Down);
    assert_eq!(stops.last().unwrap(), "bank died");
    assert_eq!((tries, status), (6, Status::Dead));
    // Unless somebody has laid a tube for it.
    plan.tubes.push(Tube { from: "bank".into(), out: "failed".into(), to: "declined".into() });
    let (stops, tries, _) = ask(&plan, &declined, Mood::Down);
    assert_eq!(stops[stops.len() - 2..], ["bank.failed", "declined"]);
    assert_eq!(tries, 6);
}

#[test]
fn the_manager_says_no() {
    let plan = sample("door");
    let mut order = first(&plan);
    order["total"] = json!(900);
    let mut sim = Sim::new(&plan, start(), 240);
    let seed = lucky(&plan, &order, "big.big");
    let run = sim.begin("order", order.clone(), &seed);
    sim.until(start() + HOUR);
    assert_eq!(sim.flights[run].run.status(), Status::Waiting);
    let open = sim.open[0].clone();
    assert_eq!(open.question.title, "Send order N1042 for AED 900.00?");
    assert!(open.question.text.contains("1 × Copper kettle, 2 × Six tea cups"));
    sim.answer(&open.code, false);
    // A second answer changes nothing any more.
    sim.answer(&open.code, true);
    sim.until(start() + 2 * HOUR);
    assert_eq!(way(&sim, run)[5..], ["boss.no", "refund", "sorry"]);
    // Nobody answers the next one, and after a day it goes the same way.
    let mut sim = Sim::new(&plan, start(), 240);
    sim.begin("order", order, &seed);
    sim.until(start() + 2 * DAY);
    assert!(sim.open.is_empty());
    assert_eq!(way(&sim, run)[5..], ["boss.late", "refund", "sorry"]);
}

#[test]
fn bills_are_counted_together() {
    let plan = sample("bills");
    let mut sim = Sim::new(&plan, start(), 240);
    let run = sim.begin("morning", Value::Null, "bills");
    sim.until(start() + 5 * DAY);
    let f = &sim.flights[run];
    assert_eq!(f.run.status(), Status::Done);
    let met: Vec<usize> = f
        .facts
        .iter()
        .filter_map(|(_, f)| if let Fact::Met { tokens, .. } = f { Some(tokens.len()) } else { None })
        .collect();
    let shared =
        f.facts.iter().find_map(|(_, f)| if let Fact::Shared { items, .. } = f { Some(items.len()) } else { None });
    assert_eq!(met, [shared.unwrap()]);
    let report = &sim.letters.last().unwrap().2;
    assert!(report.subject.ends_with("bills are paid") && report.text.starts_with("Came in: AED "), "{report:?}");
}

#[test]
fn the_limit_holds() {
    let plan = sample("night");
    let mut sim = Sim::new(&plan, start(), 240);
    for i in 0..4 {
        sim.begin("two", Value::Null, &format!("night {i} "));
    }
    sim.until(start() + 5 * DAY);
    let mut went: Vec<i64> = vec![];
    for f in &sim.flights {
        assert_eq!(f.run.status(), Status::Done);
        went.extend(
            f.facts
                .iter()
                .filter(|(_, f)| matches!(f, Fact::Called { at, call: 1, .. } if at == "supplier"))
                .map(|x| x.0),
        );
    }
    went.sort_unstable();
    assert!(went.len() > 6, "{went:?}");
    assert!(went.windows(3).all(|w| w[2] - w[0] >= MINUTE), "{went:?}");
}

#[test]
fn a_big_question_comes_twice_and_a_small_one_not() {
    let plan = sample("lead");
    let mut sim = Sim::new(&plan, start(), 240);
    let run = sim.begin("form", first(&plan), "lead");
    sim.until(start() + MINUTE);
    assert_eq!(sim.open[0].question.title, "Will you call Emma Clarke?");
    let code = sim.open[0].code.clone();
    sim.answer(&code, true);
    sim.until(start() + 5 * HOUR);
    assert_eq!(sim.flights[run].run.status(), Status::Done);
    let to: Vec<&str> = sim.letters.iter().map(|l| l.2.to.as_str()).collect();
    assert_eq!(to, ["sales@shop.example", "0500004711"]);
    let run = sim.begin("form", json!({ "name": "Tarek", "phone": "1", "text": "?" }), "lead");
    sim.until(start() + 6 * HOUR);
    assert!(way(&sim, run).contains(&"size.else".to_owned()), "{:?}", way(&sim, run));
}

// ---- what is not right ------------------------------------------------------------------------------------------------

fn build(v: Value) -> (Graph, Vec<String>) {
    let plan: Plan = serde_json::from_value(v).unwrap();
    let (graph, found) = plan.build();
    (
        graph,
        found
            .into_iter()
            .map(|p| format!("{}.{}{}: {}", p.station, p.field, if p.hard { "!" } else { "" }, p.text))
            .collect(),
    )
}

fn s(id: &str, kind: &str, with: Value) -> Value {
    json!({ "id": id, "kind": kind, "key": id, "name": id, "x": 0, "y": 0, "with": with })
}

#[test]
fn mistakes_are_found_before_they_happen() {
    let (_, found) = build(json!({
        "stations": [
            s("a", "hook", json!({})),
            s("b", "ask", json!({ "url": "town/bank", "times": 90 })),
            s("c", "split", json!({ "rules": [{ "id": "x", "name": "big", "when": "a.total > " }] })),
            s("d", "tell", json!({ "by": "phone", "to": "{{ aa.phone }}", "text": "Item {{ item }} {{ e.body }}" })),
            s("e", "wait", json!({ "long": "a while" })),
            s("f", "tell", json!({ "by": "telegram", "to": "1", "text": "?" })),
        ],
        "tubes": [
            { "from": "a", "out": "out", "to": "b" }, { "from": "b", "out": "out", "to": "c" },
            { "from": "c", "out": "x", "to": "d" }, { "from": "c", "out": "gone", "to": "d" },
        ],
    }));
    assert_eq!(
        found,
        [
            "c.!: A tube of this station ends nowhere.",
            "b.url!: An address begins with https://",
            "b.times!: Between 1 and 20 times.",
            "c.rules.0!: Something is missing here.",
            "d.to!: There is no “aa” here. Did you mean “a”?",
            "d.text: “item” only means something after a station that hands out a list.",
            "d.text: “e” is not on the way here, so it is always empty.",
            "e.: No tube leads here.",
            "e.long!: How long? For example “2 days” or “30 minutes”.",
            "f.: No tube leads here.",
            "f.secret!: This service wants a key. Which secret is it?",
        ]
    );
    let (_, found) = build(json!({
        "stations": [s("a", "hand", json!({})), s("b", "shape", json!({ "fields": [["x", "1"]] })), s("c", "limit", json!({}))],
        "tubes": [{ "from": "a", "out": "out", "to": "b" }, { "from": "b", "out": "out", "to": "c" }, { "from": "c", "out": "out", "to": "b" }],
    }));
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("goes round in a circle"), "{found:?}");
}

#[test]
fn a_broken_station_is_where_it_ends() {
    let plan = json!({
        "stations": [s("a", "hand", json!({})), s("b", "shape", json!({ "fields": [["x", "a.y.z("]] }))],
        "tubes": [{ "from": "a", "out": "out", "to": "b" }],
    });
    let mut sim = Sim::new(&serde_json::from_value(plan).unwrap(), 0, 0);
    let run = sim.begin("a", json!({ "y": 1 }), "x");
    assert_eq!(way(&sim, run), ["a", "b died"]);
}
