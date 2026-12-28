//! Workflows that nobody would draw, houses in which the lights go out all the time, and what has to stay true in them.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use barid_engine::{
    dice::Dice,
    plan::Plan,
    run::{Fact, Id, Run, Status, replay},
    sim::Sim,
    time::{DAY, MINUTE},
};
use serde_json::{Value, json};

const ALL: [&str; 11] = ["ask", "ask", "split", "wait", "shape", "each", "gather", "gather", "limit", "post", "wait"];
/// Without those for whom it matters who comes first.
const CALM: [&str; 8] = ["ask", "ask", "split", "shape", "each", "gather", "gather", "limit"];

/// A workflow of up to twenty stations. Tubes only lead to stations further down, so everything comes to an end.
fn plan(dice: &mut Dice, kinds: &[&'static str]) -> Plan {
    let many = dice.within(4, 20);
    let mut stations = vec![json!({ "id": "s0", "kind": "hand", "key": "s0", "name": "start", "x": 0, "y": 0 })];
    let mut tubes = vec![];
    for i in 1..many {
        let kind = *dice.one(kinds);
        // The bank has good and bad moments, all others always say the same.
        let ask: &[&str] = if kinds.len() == CALM.len() {
            &["stock/check", "shelf", "nobody"]
        } else {
            &["shelf", "bank/charge", "nobody"]
        };
        let with = match kind {
            "ask" => json!({
                "url": format!("http://town/{}", dice.one(ask)),
                "body": "{ amount: 5, items: [1, 2, 3] }", "times": dice.within(1, 4), "pause": "5 seconds",
            }),
            "split" => {
                json!({ "rules": [{ "id": "a", "name": "a", "when": format!("s0.n % {} == 0", dice.within(1, 3)) }] })
            }
            "wait" if dice.chance(0.3) => {
                json!({ "mode": "event", "event": "e", "about": "{{ s0.n }}", "long": "2 hours" })
            }
            "wait" => json!({ "long": format!("{} minutes", dice.within(1, 90)) }),
            "shape" => json!({ "fields": [["n", "s0.n + 1"], ["m", "s0.list.length"]] }),
            "each" => {
                json!({ "list": *dice.one(&["s0.list", "[1, 2]", "[]", "s0.list.slice(0, 1)"]), "lanes": dice.within(0, 2) })
            }
            "limit" => json!({ "many": dice.within(1, 3), "per": "1 minute" }),
            "post" => json!({ "event": "e", "about": "{{ s0.n }}", "data": "{ a: 1 }" }),
            _ => json!({ "value": "{ i: s0.n }" }),
        };
        let id = format!("s{i}");
        stations.push(json!({ "id": id, "kind": kind, "key": id, "name": id, "x": 0, "y": 0, "with": with }));
    }
    let mut plan: Plan = serde_json::from_value(json!({ "stations": stations, "tubes": [] })).unwrap();
    for i in 0..many - 1 {
        for out in plan.stations[i as usize].outs() {
            for _ in 0..*dice.one(&[0, 1, 1, 1, 2, 3]) {
                let to = dice.within(i + 1, (i + 5).min(many - 1));
                tubes.push(json!({ "from": format!("s{i}"), "out": out, "to": format!("s{to}") }));
            }
        }
    }
    plan.tubes = serde_json::from_value(tubes.into()).unwrap();
    plan
}

/// Which stations were left through which outlets, and how often.
fn ways(sim: &Sim, run: usize) -> BTreeMap<(String, String), u32> {
    let mut all = BTreeMap::new();
    for (_, f) in &sim.flights[run].facts {
        let way = match f {
            Fact::Passed { at, out, .. } => (at.clone(), out.clone()),
            Fact::Shared { at, items, .. } => (at.clone(), items.len().to_string()),
            Fact::Died { at, .. } => (at.clone(), "died".to_owned()),
            _ => continue,
        };
        *all.entry(way).or_insert(0) += 1;
    }
    all
}

fn check(sim: &Sim, run: usize, seed: i64) {
    let f = &sim.flights[run];
    assert_eq!(replay(f.facts.iter().map(|(at, f)| (*at, f))), f.run, "seed {seed}: read again it looks different");
    let mut met: BTreeSet<Id> = BTreeSet::new();
    let mut born: BTreeSet<Id> = BTreeSet::from([0]);
    let mut keys: BTreeMap<String, String> = BTreeMap::new();
    let mut state = Run::default();
    for (at, fact) in &f.facts {
        if let Fact::Called { token, what, .. } = fact {
            let key = format!("{token}-{}", state.tokens[token].steps);
            let before = keys.insert(key, what.clone());
            assert!(before.is_none_or(|w| w == *what), "seed {seed}: one key for two requests");
        }
        state.apply(*at, fact);
        match fact {
            Fact::Passed { token, into, group, .. } => {
                assert!(born.contains(token));
                if let Some(g) = group {
                    assert!(born.insert(*g), "seed {seed}: group {g} has a number that was given before");
                    into.iter()
                        .for_each(|n| assert!(born.insert(n.token), "seed {seed}: token {} is there twice", n.token));
                }
            }
            Fact::Shared { group, first, items, to, .. } => {
                assert!(born.insert(*group));
                (*first..first + (items.len() * to.len()) as u32).for_each(|id| assert!(born.insert(id)));
            }
            // Several stations may gather parts of one group, but nobody is gathered twice.
            Fact::Met { tokens, .. } => tokens.iter().skip(1).for_each(|id| assert!(met.insert(*id), "seed {seed}")),
            _ => {}
        }
    }
    let text = serde_json::to_string(&f.facts).unwrap();
    let again: Vec<(i64, Fact)> = serde_json::from_str(&text).unwrap();
    assert_eq!(again, f.facts, "seed {seed}: written down and read again it is not the same");
}

fn input(dice: &mut Dice) -> Value {
    json!({ "n": dice.within(0, 6), "list": (0..dice.within(0, 6)).collect::<Vec<_>>() })
}

#[test]
fn everything_comes_to_an_end() {
    let mut ends = BTreeMap::new();
    for seed in 0..3_000 {
        let mut dice = Dice::new(seed as u64);
        let plan = plan(&mut dice, &ALL);
        let mut sim = Sim::new(&plan, 0, 0);
        let run = sim.begin("s0", input(&mut dice), &format!("{seed}-"));
        sim.until(20 * DAY);
        check(&sim, run, seed);
        let status = sim.flights[run].run.status();
        assert!(matches!(status, Status::Done | Status::Dead), "seed {seed}: {:?}", sim.flights[run].run);
        *ends.entry(status.name()).or_insert(0) += 1;
    }
    assert!(ends["done"] > 500 && ends["dead"] > 100, "{ends:?}");
}

/// The lights go out again and again, and in the end the same has been done as in a house where they never did.
#[test]
fn the_lights_go_out() {
    let mut outages = 0;
    for seed in 0..1_500 {
        let mut dice = Dice::new(seed as u64);
        let plan = plan(&mut dice, &CALM);
        let data = input(&mut dice);
        let mut quiet = Sim::new(&plan, 0, 0);
        quiet.begin("s0", data.clone(), "same");
        quiet.until(20 * DAY);
        let mut sim = Sim::new(&plan, 0, 0);
        let run = sim.begin("s0", data, "same");
        for _ in 0..12 {
            let Some(next) = sim.next() else { break };
            sim.until(next + dice.within(0, 300));
            sim.restart(run);
            outages += 1;
            check(&sim, run, seed);
        }
        sim.until(20 * DAY);
        check(&sim, run, seed);
        assert_eq!(ways(&quiet, 0), ways(&sim, run), "seed {seed}");
        assert!(matches!(sim.flights[run].run.status(), Status::Done | Status::Dead), "seed {seed}");
    }
    assert!(outages > 2_000, "{outages}");
}

/// Dead ones are sent again or dropped, until nobody is left.
#[test]
fn nobody_is_left_behind() {
    for seed in 0..1_000 {
        let mut dice = Dice::new(seed as u64);
        let plan = plan(&mut dice, &ALL);
        let mut sim = Sim::new(&plan, 0, 0);
        let run = sim.begin("s0", input(&mut dice), &format!("{seed}-"));
        for _ in 0..200 {
            sim.until(sim.now + DAY);
            let dead = |s: &Sim| s.flights[run].run.tokens.keys().next().copied();
            let Some(token) = dead(&sim) else { break };
            if dice.chance(0.5) { sim.revive(run, token) } else { sim.drop(run, token) }
        }
        check(&sim, run, seed);
        assert_eq!(sim.flights[run].run.status(), Status::Done, "seed {seed}: {:?}", sim.flights[run].run);
    }
}

/// With two lanes there are never more than two of a list on the way.
#[test]
fn lanes_are_kept() {
    let plan: Plan = serde_json::from_value(json!({
        "stations": [
            { "id": "a", "kind": "hand", "key": "a", "name": "a", "x": 0, "y": 0 },
            { "id": "b", "kind": "each", "key": "b", "name": "b", "x": 0, "y": 0, "with": { "list": "a.list", "lanes": 2 } },
            { "id": "c", "kind": "wait", "key": "c", "name": "c", "x": 0, "y": 0, "with": { "long": "1 minute" } },
            { "id": "d", "kind": "gather", "key": "d", "name": "d", "x": 0, "y": 0, "with": { "value": "item * 2" } },
            { "id": "e", "kind": "shape", "key": "e", "name": "e", "x": 0, "y": 0, "with": { "fields": [["all", "d"]] } },
        ],
        "tubes": [
            { "from": "a", "out": "out", "to": "b" }, { "from": "b", "out": "item", "to": "c" },
            { "from": "c", "out": "out", "to": "d" }, { "from": "d", "out": "out", "to": "e" },
        ],
    }))
    .unwrap();
    let mut sim = Sim::new(&plan, 0, 0);
    let run = sim.begin("a", json!({ "list": [1, 2, 3, 4, 5] }), "x");
    let mut most = 0;
    while let Some(next) = sim.next() {
        most = most.max(sim.flights[run].run.sleepers().count());
        sim.until(next);
    }
    assert_eq!((most, sim.now), (2, 3 * MINUTE));
    let last = sim.flights[run].facts.iter().rev().find_map(|(_, f)| match f {
        Fact::Passed { at, value, .. } if at == "e" => value.clone(),
        _ => None,
    });
    assert_eq!(last, Some(json!({ "all": [2, 4, 6, 8, 10] })));
}
