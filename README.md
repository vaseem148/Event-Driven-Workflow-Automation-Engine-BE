# Barid, the server

An order comes in. Charge the card, ask the manager if it is a big one, call the courier, wait until the parcel has arrived,
write to the customer. Somebody draws that as stations on a wall, joined by glass tubes, and from then on every order flies
through it on its own. It also gets there when the bank is closed for an hour, when a parcel is lost, and when the server
loses its power in the middle.

![One order on its way through “Order to door”: the bank's line broke twice, and the third try went through](docs/run.webp)

*Barid* (بريد) is Arabic for post. This is the half that does the work: one program in Rust with SQLite inside, and no queue,
cache or worker next to it. The half in the picture is
[the web app](https://github.com/vaseem148/Event-Driven-Workflow-Automation-Engine-FE).

```sh
cargo run --release                                                               # http://localhost:4026
WEB_DIR=../Event-Driven-Workflow-Automation-Engine-FE/dist cargo run --release    # the same address, with the pages
```

It needs Rust 1.95 and a C compiler. A new office opens in a practice town with two days behind it: a shop sends orders, a bank
takes money and sometimes does not, and an hour lasts a minute. Nothing in the town is real, so everything can be tried.

## One order, word for word

`cargo run --example order` sends one order through a house in memory. The bank is closed for the first two minutes. After
every step the lights go out, and all that is left is the list of what has happened so far.

```
Mon 10:00:00  An order comes in          {"number":"N1042","name":"Noor Rahman","phone":"+97…
Mon 10:00:00  Look in the stock room     {"status":200,"body":{"available":true,"missing":[]…
Mon 10:00:00  Is everything there?       {"way":"yes"}
Mon 10:00:00  Charge the card            503 closed at the moment. Again in 18 seconds
Mon 10:00:19  Charge the card            503 closed at the moment. Again in 39 seconds
Mon 10:00:59  Charge the card            503 closed at the moment. Again in 1 minute 23 seconds
Mon 10:02:22  Charge the card            {"status":200,"body":{"receipt":"R-369819","paid":4…
Mon 10:02:22  Is it a big one?           {"way":"otherwise"}
Mon 10:02:23  Call the courier           {"status":201,"body":{"parcel":"P-69218","arrives":…
Mon 10:02:24  Say that it is on its way  {"status":200,"body":{"message":"M-40812"}}
Mon 10:02:24  Wait until it has arrived  waits, 2 days at most
Tue 13:15:24  Wait until it has arrived  {"parcel":"P-69218","order":"N1042","at":"2026-12-2…
Tue 13:15:24  Say thank you              {"status":200,"body":{"message":"M-40966"}}

What people have heard of it:
Mon 10:02  Hello Noor, parcel P-69218 is on its way. It should be with you by Tuesday.
Tue 13:15  Hello Noor, your parcel was delivered at 13:15. Is everything all right? Just write back.

The lights went out 12 times. The card was charged once, and the order is done.
```

## What is promised

| Promise | How it is kept | Where it is tested |
| --- | --- | --- |
| `202` means that it is on the disk | The answer leaves after the commit, with `synchronous = FULL`. Whatever came in while the disk was busy is written down together, so a hundred orders cost it as much as one. | `kill.rs` |
| The program may stop at any moment | A run is a list of facts, and where it stands is worked out from the list. After a start, timers that are due ring, and requests that were on their way go out again. | `the_lights_go_out`: 1,500 made-up workflows lose their memory up to 12 times each |
| Nobody pays twice | Every request carries an `Idempotency-Key` made of office, run, capsule and step. The second attempt has the same one, also after a restart. | `kill.rs`: 80 orders, 8 kills, and a bank that fails 3 times out of 10, half of them after it has taken the money. About 350 requests for 240 things to do, each done once |
| The same order sent twice is one run | A letter box can say what makes two letters the same, for example `event.number`. The second one gets `200` and the number of the first run. | `letters_come_in_once_and_signed` |
| Closed is not the end | Silence, 408, 425, 429 and 5xx are tried again after pauses that double, up to a day. Each is a little longer or shorter, so that not everybody comes back at once, and none is shorter than `Retry-After` asks for. | `the_bank_is_down_for_a_while` |
| No is an answer | A declined card leaves through an outlet of its own, and is not asked again. | `a_no_is_an_answer_and_silence_is_none` |
| Nothing disappears | What cannot go on stays at its station as a dead letter, with the reason. One button sends all of them on from there, and not from the start. | `a_dead_letter_flies_again` |
| A change does not touch what is on its way | Published versions never change. An order ends on the one it began with, unless somebody moves it. | `capsules_stay_on_their_version` |

## How a step is taken

```mermaid
sequenceDiagram
    participant S as Shop
    participant O as Office, one thread
    participant D as Disk
    participant B as Bank
    S->>O: POST /in/cyfpxab1fkn7…
    O->>D: began, passed, called
    D-->>O: written
    O-->>S: 202 {"run": 275}
    O->>B: charge, key cyfpxab-275-0-1
    Note over O: the lights go out
    O->>D: what was on its way?
    O->>B: charge, key cyfpxab-275-0-1
    B-->>O: 200, and the receipt from the first time
    O->>D: passed, called
```

Every office is a file, and has one thread that writes in it. So there are no locks, and nothing happens at the same time as
something else. The thread takes whatever is waiting, asks the engine what follows from it, writes all of it down in one
transaction, and only then talks to anybody.

The engine does not know about any of that. `engine/` is a crate without a clock, a disk or a network: a function from what has
happened to what happens next. The server uses it, the editor in the browser uses it to try a workflow out before it is
published (as WebAssembly, 267 KB), and the tests use it to live through thousands of made-up workflows in a second or two.

## A run is a list

This is all that is kept of an order whose card was declined. Nothing in it is ever changed, and `into` says which capsule goes
where.

```json
{"is":"began","at":"order","key":"order","data":{"number":"N1243","name":"Noor Rahman","total":80,"card":"**** 9396"}}
{"is":"passed","token":0,"at":"order","key":"order","out":"out","into":[{"token":0,"to":"stock"}]}
{"is":"called","token":0,"at":"stock","call":1,"what":"POST town/stock/check"}
{"is":"passed","token":0,"at":"stock","key":"stock","out":"out","value":{"status":200,"body":{"available":true}},"into":[{"token":0,"to":"there"}]}
{"is":"passed","token":0,"at":"there","key":"all_there","out":"yes","value":{"way":"yes"},"into":[{"token":0,"to":"bank"}]}
{"is":"called","token":0,"at":"bank","call":1,"what":"POST town/bank/charge"}
{"is":"passed","token":0,"at":"bank","key":"bank","out":"no","value":{"status":402,"error":"402 the card was declined","tries":1},"into":[{"token":0,"to":"declined"}]}
```

The slider under a run in the web app plays exactly this list, forwards and backwards.

## Fourteen signs

| | |
| --- | --- |
| **Something begins** | `hook` a letter comes in · `clock` the clock strikes, with five cron fields · `hand` somebody presses a button · `heard` another workflow has called something out |
| **Somebody is asked** | `ask` a service over HTTP · `tell` somebody by text message, mail, Slack, Telegram or WhatsApp · `person` gets a link and says yes or no |
| **Where to go** | `split` the first way that fits · `each` one capsule for every entry of a list, all at once or a few at a time · `gather` waits until all of them are back |
| **When to go** | `wait` for an hour, until Monday, or until something happens, but not for ever · `limit` lets ten a minute through |
| **What to take along** | `shape` works something out · `post` calls something out, for everybody who waits for it |

A tube that splits sends a capsule down each way, and `gather` makes one out of them again. A plan is checked before it is
published: *Say hello: There is no “gast” here. Did you mean “guest”?*

## The language in the fields

Fields can work things out: `{{ order.total }}` in a text, or a whole expression. There are no loops and no way out of it, and
200,000 steps are the end of any calculation. Money is counted in decimals.

```js
0.1 + 0.2 == 0.3                                          // true
order.total > 500 ? "ask the manager" : "send it"         // "send it"
order.items.filter(i => i.price > 100).map(i => i.name)   // ["Copper kettle"]
(order.total * 5 / 105).money("AED")                      // "AED 20.48"
now().plus("3 days").format("dddd, D MMMM")               // "Thursday, 31 December"
order.coupon.percent ?? 0                                 // 0
ordre.total * 2                                           // There is no “ordre” here. Did you mean “order”?
order.total.monny("AED")                                  // A number has no monny(). Did you mean money()?
```

## From a terminal

```sh
at=http://localhost:4026 json='content-type: application/json'
key=$(curl -s $at/api/offices -H "$json" -d '{"name":"Harbour Goods"}' | jq -r .key)
ask() { curl -s -H "authorization: Bearer $key" -H "$json" "$@"; }

flow=$(ask $at/api/flows -d '{"name":"Hello", "plan":{
  "stations":[
    {"id":"in",   "kind":"hook", "key":"guest", "name":"Somebody writes", "x":0,  "y":0, "with":{"once":"event.id"}},
    {"id":"rest", "kind":"wait", "key":"rest",  "name":"Wait a day",      "x":11, "y":0, "with":{"long":"1 day"}},
    {"id":"tell", "kind":"tell", "key":"tell",  "name":"Say hello",       "x":22, "y":0, "with":
      {"by":"phone", "to":"{{ guest.phone }}", "text":"Hello {{ guest.name.split(\" \").first() }}, how was it?"}}],
  "tubes":[{"from":"in","out":"out","to":"rest"}, {"from":"rest","out":"out","to":"tell"}]}}' | jq .id)
ask -X POST $at/api/flows/$flow/publish -d '{}'                             # {"version":1}

box=$at/in/$(ask $at/api/flows/$flow | jq -r '.hooks[0][1]')
letter='{"id":"G-1","name":"Noor Rahman","phone":"+971500000001"}'
curl -s $box -H "$json" -d "$letter"                                        # 202 {"run":275,"again":false}
curl -s $box -H "$json" -d "$letter"                                        # 200 {"run":275,"again":true}

ask $at/api/clock -d '{"ahead":86400000}'                                   # only in practice: a day later
ask "$at/api/runs?flow=$flow" | jq -c '.[0] | [.id, .status]'               # [275,"done"]
```

A letter box can also want a signature: `x-signature: sha256=…`, the HMAC of the body. `POST /api/events` tells everybody who
waits that something has happened, `GET /api/live` is a stream of server-sent events with everything that moves, and
`GET /api/export` gives all workflows as plain JSON. The rest is in the `routes()` of each file below.

## What lies where

```
engine/              what a workflow is, and what happens in it. No clock, no disk, no network
  src/plan.rs        a workflow as somebody has drawn it, and what is wrong with it
  src/run.rs         one capsule on its way, and all that it turns into
  src/words/         the language in the fields
  src/cron.rs        five fields, and what they say in plain words
  src/tell.rs        what a message looks like to Slack, Telegram, WhatsApp and Resend
  src/town.rs        the practice town: a bank, a courier, phones that ring
  src/sim.rs         a whole house in memory, for the editor and the tests
  plans/             the four workflows that every new office gets
server/              the program: many offices that never see each other
  src/store.rs       the disk. Every office is a file of its own
  src/office.rs      the one thread that writes in it, and its clock
  src/runs.rs        between the engine and the disk
  src/out.rs         requests to the outside, and the addresses that they must not reach
  src/hooks.rs       the doors that are open to everybody who knows the address
  src/door.rs        who may come in: devices with a key each, instead of user names
  src/keys.rs        secrets, sealed before they are written down
  src/live.rs        the line on which the server speaks first
wasm/                the engine for the browser
```

## How fast

`cargo run --release --example flood`, on a laptop with Windows 11. Every order is on the disk before it is answered; each one
also adds up its items and begins to wait for a day.

| Orders at the same time | In a second | Half within | 99 of 100 within |
| ---: | ---: | ---: | ---: |
| 1 | 265 | 3.3 ms | 8.8 ms |
| 16 | 2,230 | 6.4 ms | 19.2 ms |
| 128 | 4,173 | 26.9 ms | 93.2 ms |

A new office with its two days of made-up past is there after 0.3 seconds. The program is 11 MB, and takes 18 MB of memory when
there is nothing to do.

## On a server of your own

```sh
docker build -t barid .
docker run -d -p 4026:4026 -v barid:/data -v "$PWD/dist:/web" -e WEB_DIR=/web barid    # dist: the built web app
```

The settings are in [.env.example](.env.example), and none is needed. Put a proxy with TLS in front, set `BEHIND_PROXY=1`, and let
it pass `/api/live` on without collecting it first. Everything that has to be kept is in the data folder, so a backup is a copy of
it while the program is stopped. The secrets in there are sealed with `secret.key`, or with `SECRET_KEY` if that is set: a copy of
an office's file alone does not give them away.

Workflows send requests to addresses that somebody has typed in. Loopback, private and link-local addresses are refused, also
when a name only turns into one after the lookup, and redirects are not followed. `ALLOW_PRIVATE=1` lifts that for a server in
your own network.

## Tests

```sh
cargo test --workspace                                         # 42 of them, about half a minute
cargo test -p barid-server --test kill -- --nocapture          # the one that kills the program
```

`engine/tests/chance.rs` makes up workflows that nobody would draw and checks what has to stay true in all of them: they come to
an end, nobody is left behind at a `gather`, and a run that is read from its list again is the same run. The browser journeys
of the web app kill this server too, between a question and its answer.

## Where it ends

- **Once is a promise of two.** If the lights go out between the bank's answer and the disk, the bank is asked again with the same
  key. A service that ignores `Idempotency-Key` does it twice.
- **The kill test kills the program, not the computer.** That a commit survives a power cut is what SQLite and the disk promise.
- **One machine.** An office is one file and one thread. That is why it is simple, and why there is no second server to take over.
- **Places are a fixed distance from Greenwich.** A workflow at nine in Berlin runs at ten in summer.
- **The messengers are written from their documentation.** Slack, Telegram, WhatsApp and Resend have been tested against a
  stand-in, not with real accounts.
- **Limits:** 1,000 steps and 30,000 facts for a run, 1,000 entries for a list, 512 KB of an answer, 100 workflows in an office,
  and 25 workflows that set each other off.

[MIT](LICENSE)
