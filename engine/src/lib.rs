//! What a workflow is and what happens in it. Everything in here is a function of what goes in: no clock, no disk, no network.
//! The server keeps the journal of these functions on a disk, and the browser runs the same code as WebAssembly.

pub mod cron;
pub mod dice;
pub mod plan;
pub mod run;
pub mod sim;
pub mod tell;
pub mod time;
pub mod town;
pub mod words;

/// Workflows to begin with: a short name, a title, what it is good for, and the plan.
pub const SAMPLES: [(&str, &str, &str, &str); 4] = [
    (
        "door",
        "Order to door",
        "Checks the stock, charges the card, asks the manager about big orders, sends the parcel and hears when it has arrived.",
        include_str!("../plans/door.json"),
    ),
    (
        "bills",
        "Unpaid bills",
        "Every weekday morning it reminds everybody who owes something, waits two days for the money, and reminds once more.",
        include_str!("../plans/bills.json"),
    ),
    (
        "night",
        "Night round in the stock room",
        "Looks at every shelf at two in the morning and orders what is running low, two orders a minute.",
        include_str!("../plans/night.json"),
    ),
    (
        "lead",
        "Somebody asks",
        "Cleans up what somebody has typed into a form, tells the team, and asks who calls back when it is a big one.",
        include_str!("../plans/lead.json"),
    ),
];
