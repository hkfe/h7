//! `h7-qa perf`: the plugin startup budget (design spec 7.1, IDEAS #9),
//! timed in CI.
//!
//! - Making a VM must take at most [`CREATE_BUDGET`] at p95.
//! - Loading the defaults eagerly (making their VMs on the worker pool
//!   and running their `init.luau`) must take at most [`EAGER_BUDGET`]
//!   at p95.
//!
//! H7 ships no plugins, so each default is the same stand-in, [`FIXTURE`]:
//! a plugin of typical size with reactive values, a signal handler and a
//! table of handlers. One warm-up round runs first and is not counted.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use h7_api::rt::lazy::Cause;
use h7_api::rt::profile::p95;
use h7_api::rt::{Budgets, DEFAULT_WORKERS, Entry, Pool, VmConfig};

pub const CREATE_BUDGET: Duration = Duration::from_millis(2);
pub const EAGER_BUDGET: Duration = Duration::from_millis(60);
/// The defaults loaded per round.
pub const DEFAULTS: usize = 20;

const USAGE: &str = "usage: h7-qa perf [--rounds N] [--plugins N] [--json]";

/// A default plugin's `init.luau`, as loaded at start.
const FIXTURE: &str = r#"
local scope = h7.Root:Inner()
local rows = scope:Value({})
local count = scope:Computed(function(use)
    return #use(rows)
end)
local label = scope:Computed(function(use)
    return string.format("%d rows", use(count))
end)
label.Changed:Connect(function() end)
local list = {}
for i = 1, 100 do
    list[i] = { id = i, name = "row " .. i, tags = { "a", "b" } }
end
rows:Set(list)
local M = {}
for i = 1, 30 do
    M["handler" .. i] = function(x)
        return x + i
    end
end
return M
"#;

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub rounds: usize,
    pub plugins: usize,
    pub json: bool,
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        rounds: 30,
        plugins: DEFAULTS,
        json: false,
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut count = |name: &str| {
            (rest.next())
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|n| *n > 0)
                .ok_or(format!("{name} needs a whole number above 0\n{USAGE}"))
        };
        match arg.as_str() {
            "--rounds" => options.rounds = count("--rounds")?,
            "--plugins" => options.plugins = count("--plugins")?,
            "--json" => options.json = true,
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(options)
}

/// What the rounds measured.
#[derive(Debug)]
pub struct Outcome {
    pub rounds: usize,
    pub plugins: usize,
    pub create_p95: Duration,
    pub create_max: Duration,
    pub eager_p95: Duration,
    pub eager_max: Duration,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        self.create_p95 <= CREATE_BUDGET && self.eager_p95 <= EAGER_BUDGET
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "rounds": self.rounds,
            "plugins": self.plugins,
            "create_p95_ms": ms(self.create_p95),
            "create_max_ms": ms(self.create_max),
            "create_budget_ms": ms(CREATE_BUDGET),
            "eager_p95_ms": ms(self.eager_p95),
            "eager_max_ms": ms(self.eager_max),
            "eager_budget_ms": ms(EAGER_BUDGET),
            "passed": self.passed(),
        })
    }

    pub fn text(&self) -> String {
        let mark = |ok: bool| if ok { "ok  " } else { "OVER" };
        format!(
            "{} VM create   p95 {:.3} ms (max {:.3}), budget {} ms\n\
             {} eager load  p95 {:.3} ms (max {:.3}) for {} plugins, budget {} ms\n\
             {} rounds",
            mark(self.create_p95 <= CREATE_BUDGET),
            ms(self.create_p95),
            ms(self.create_max),
            ms(CREATE_BUDGET),
            mark(self.eager_p95 <= EAGER_BUDGET),
            ms(self.eager_p95),
            ms(self.eager_max),
            self.plugins,
            ms(EAGER_BUDGET),
            self.rounds,
        )
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Runs one warm-up round, then `rounds` counted ones.
pub fn measure(plugins: usize, rounds: usize) -> Result<Outcome, String> {
    round(plugins)?;
    let mut creates = Vec::new();
    let mut eagers = Vec::new();
    for _ in 0..rounds {
        let (created, eager) = round(plugins)?;
        creates.extend(created);
        eagers.push(eager);
    }
    Ok(Outcome {
        rounds,
        plugins,
        create_max: creates.iter().copied().max().unwrap_or_default(),
        create_p95: p95(&mut creates),
        eager_max: eagers.iter().copied().max().unwrap_or_default(),
        eager_p95: p95(&mut eagers),
    })
}

/// One warm start: each VM's making time, and the time from the first
/// VM until every plugin has loaded. The pool's threads exist before.
fn round(plugins: usize) -> Result<(Vec<Duration>, Duration), String> {
    let pool = Pool::new(DEFAULT_WORKERS);
    let start = Instant::now();
    let mut vms = Vec::with_capacity(plugins);
    for i in 0..plugins {
        vms.push(pool.spawn(&format!("default{i}"), VmConfig::new(Budgets::default()))?);
    }
    let loads: Vec<_> = (vms.iter())
        .map(|vm| {
            vm.loaded_by(Cause::Start);
            vm.exec(Entry::Load, "init.luau", FIXTURE)
        })
        .collect();
    for (vm, load) in vms.iter().zip(loads) {
        let done = load
            .recv()
            .map_err(|_| format!("{}: its worker stopped", vm.name()))?;
        done.map_err(|fault| format!("{}: {fault}", vm.name()))?;
    }
    let eager = start.elapsed();
    let mut created = Vec::with_capacity(plugins);
    for vm in &vms {
        let report = (vm.profile().recv().ok().flatten())
            .ok_or_else(|| format!("{}: no profile", vm.name()))?;
        created.push(report.created);
    }
    Ok((created, eager))
}

pub fn run(args: &[String]) -> ExitCode {
    let options = match parse(args) {
        Ok(options) => options,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let outcome = match measure(options.plugins, options.rounds) {
        Ok(outcome) => outcome,
        Err(why) => {
            eprintln!("h7-qa perf: {why}");
            return ExitCode::FAILURE;
        }
    };
    if options.json {
        println!("{}", outcome.json());
    } else {
        println!("{}", outcome.text());
    }
    if outcome.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn perf_takes_rounds_plugins_and_json() {
        let parsed = parse(&args("--rounds 5 --plugins 3 --json")).unwrap();
        assert_eq!(
            parsed,
            Options {
                rounds: 5,
                plugins: 3,
                json: true
            }
        );
        assert_eq!(parse(&[]).unwrap().plugins, DEFAULTS);
        for bad in ["--rounds", "--rounds 0", "--plugins x", "--nope"] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn over_either_budget_fails() {
        let outcome = |create, eager| Outcome {
            rounds: 1,
            plugins: 1,
            create_p95: Duration::from_micros(create),
            create_max: Duration::ZERO,
            eager_p95: Duration::from_micros(eager),
            eager_max: Duration::ZERO,
        };
        assert!(outcome(2_000, 60_000).passed());
        assert!(!outcome(2_001, 1).passed());
        assert!(!outcome(1, 60_001).passed());
        assert_eq!(outcome(2_001, 1).json()["passed"], false);
    }

    #[test]
    fn the_fixture_loads_and_every_vm_is_timed() {
        // Times are not checked here: a debug build is slower than the
        // release build CI times.
        let outcome = measure(3, 2).unwrap();
        assert_eq!((outcome.rounds, outcome.plugins), (2, 3));
        assert!(outcome.create_p95 > Duration::ZERO);
        assert!(outcome.eager_p95 >= outcome.create_p95);
    }
}
