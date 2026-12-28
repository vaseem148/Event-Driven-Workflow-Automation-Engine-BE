//! The little language in the fields of a station.
#![allow(clippy::unwrap_used)]

use std::{cell::Cell, sync::Arc};

use barid_engine::{
    time,
    words::{Scope, Text, Values, Words, unseal},
};
use serde_json::{Value, json};

fn values() -> Values {
    let order = json!({
        "number": "N1042", "name": "Noor Rahman", "total": 430, "vat": 0.05, "at": "2026-12-28T13:05:00+04:00", "note": null,
        "items": [{ "name": "Kettle", "price": 240, "many": 1 }, { "name": "Cups", "price": 95, "many": 2 }],
    });
    [("order".to_owned(), Arc::new(order)), ("event".to_owned(), Arc::new(json!({ "a b": 1 })))].into()
}

fn work(text: &str) -> Result<Value, String> {
    let (values, fuel) = (values(), Cell::new(Scope::FUEL));
    let now = time::read("2026-12-28T13:30", 240).unwrap();
    let words = Words::read(text).map_err(|o| o.text)?;
    words.work_out(&Scope::new(&values, now, 240, &fuel)).map_err(|o| o.text)
}

#[test]
fn works_things_out() {
    for (text, value) in [
        ("0.1 + 0.2", json!(0.3)),
        ("0.1 + 0.2 == 0.3", json!(true)),
        ("order.total * (1 + order.vat)", json!(451.5)),
        ("2 + 3 * 4 - 6 / 2", json!(11)),
        ("-3 + 5", json!(2)),
        ("10 % 4", json!(2)),
        ("\"N\" + 7", json!("N7")),
        ("order.total > 400 and order.name.contains(\"noor\")", json!(true)),
        ("not order.total > 400", json!(false)),
        ("!order.note", json!(true)),
        ("order.nothing.at.all", json!(null)),
        ("order.nothing.map(x => x.y)", json!(null)),
        ("order.note ?? \"none\"", json!("none")),
        ("order.total > 500 ? \"big\" : order.total > 100 ? \"middle\" : \"small\"", json!("middle")),
        ("order.items.sum(i => i.price * i.many)", json!(430)),
        ("order.items.filter(i => i.many > 1).map(i => i.name)", json!(["Cups"])),
        ("order.items.map(i => order.items.count(j => j.price <= i.price))", json!([2, 1])),
        ("order.items.sort(i => i.price).first().name", json!("Cups")),
        ("order.items[-1].price", json!(95)),
        ("order[\"name\"].split(\" \").last().upper()", json!("RAHMAN")),
        ("event[\"a b\"]", json!(1)),
        ("(1234567.891).round(2).money(\"AED\")", json!("AED 1,234,567.89")),
        ("2.675.round(2)", json!(2.68)),
        ("order.at.plus(\"2 days\").format(\"dddd D MMM, HH:mm\")", json!("Wednesday 30 Dec, 13:05")),
        ("now()", json!("2026-12-28T13:30:00+04:00")),
        (
            "{ total: order.total, \"in words\": [1, true, nothing] }",
            json!({ "total": 430, "in words": [1, true, null] }),
        ),
        ("\"050 000 47 11\".digits()", json!("0500004711")),
        ("secret.BANK_KEY", json!("⟦BANK_KEY⟧")),
        ("[3, 1, 2].sort().join(\"-\")", json!("1-2-3")),
        ("max(3, 9, 4) - min(3, 9, 4)", json!(6)),
    ] {
        assert_eq!(work(text), Ok(value), "{text}");
    }
}

#[test]
fn says_what_is_wrong() {
    for (text, why) in [
        ("order.total >", "Something is missing here."),
        ("order.total = 5", "Two signs compare: =="),
        ("ordre.total", "There is no “ordre” here. Did you mean “order”?"),
        ("order.name * 2", "A text is not a number, so there is nothing to work out."),
        ("order.total / 0", "Nothing can be divided by zero."),
        ("order.name.uper()", "A text has no uper(). Did you mean upper()?"),
        ("order.total > \"a\"", "A number and a text cannot be compared."),
        ("\"open", "The text has no end. It needs another quotation mark."),
        ("order.items.sum(i => i.name)", "sum() adds numbers, and one of these is a text."),
        ("order total", "Before this, something is missing: a sign like + or “and”."),
        ("order.at.plus(\"two days\")", "“two days” is no length of time. Try “2 days”."),
    ] {
        assert_eq!(work(text), Err(why.to_owned()), "{text}");
    }
    assert!(work(&"(".repeat(500)).is_err());
    assert_eq!(work(&format!("1{}", " + 1".repeat(98))), Ok(json!(99)));
    assert!(work(&format!("1{}", " + 1".repeat(1500))).is_err());
    assert!(work(&format!("order{}", ".a".repeat(1500))).is_err());
}

/// Somebody else's expression must not keep the house busy.
#[test]
fn stops_in_time() {
    let list = format!("[{}]", vec!["1"; 1000].join(","));
    let slow = format!("{list}.map(a => {list}.map(b => {list}.sum(c => a * b * c)))");
    let start = std::time::Instant::now();
    assert_eq!(work(&slow), Err("This takes too long to work out.".into()));
    let long = format!("{}{}", "\"xxxxxxxxxxxxxxxx\"", ".split(\"\").map(x => x + x + x + x)".repeat(40));
    assert!(work(&format!("{long}.join(\"\").replace(\"x\", \"{}\")", "y".repeat(5000))).is_err());
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn texts_with_holes() {
    let (values, fuel) = (values(), Cell::new(Scope::FUEL));
    let scope = Scope::new(&values, 0, 0, &fuel);
    let fill = |t: &str| Text::read(t).unwrap().value(&scope).unwrap();
    assert_eq!(fill("Hello {{ order.name }}, {{ {a: \"}}\"}.a }}!"), json!("Hello Noor Rahman, }}!"));
    assert_eq!(fill("{{ order.items.length }}"), json!(2));
    assert_eq!(fill("{{ order.note }}."), json!("."));
    let o = Text::read("Dear {{ order. }}").unwrap_err();
    assert_eq!(&"Dear {{ order. }}"[o.from..o.to], ".");
    assert!(Text::read("Dear {{ order").is_err());
}

#[test]
fn secrets_are_put_in_at_the_end() {
    let find = |name: &str| (name == "KEY").then(|| "s3cret".to_owned());
    assert_eq!(unseal("Bearer ⟦KEY⟧!", &find), Ok("Bearer s3cret!".into()));
    assert_eq!(unseal("⟦OTHER⟧", &find), Err("There is no secret called “OTHER”.".into()));
    assert_eq!(unseal("⟦open", &find), Ok("⟦open".into()));
}
