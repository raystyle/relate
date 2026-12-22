//! The safe-mode invariance harness (ADR-0477): every statement safe mode
//! does not refuse returns exactly what it returns with safe mode off.
//!
//! A scenario is a list of setup statements and a list of test statements.
//! It runs on three in-memory stores: safe mode off, safe mode on, and a
//! second safe-mode-off store that tells a real difference from a statement
//! whose answer is not repeatable (timestamps, generated ids). Each test
//! statement ends in one [`Outcome`]; [`Tally::diffs`] holds every statement
//! whose safe-on answer differs from its stable safe-off answer, and a run
//! with any is a failed run.
//!
//! Scenario files are JSON lines: `{"file","name","variant","setup":[..],
//! "tests":[..]}`. The facade's matrix test runs a checked-in sample of
//! them; `make safe-invariance` runs the full corpora on demand.

use relate::{Connection, Database, OpenOptions};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// One scenario: statements run in order on each store.
#[derive(Debug, Clone)]
pub struct Scenario {
    /// The corpus file the scenario came from.
    pub file: String,
    /// Its name.
    pub name: String,
    /// Which expansion of a scenario outline it is (0 for a plain scenario).
    pub variant: u64,
    /// Setup statements, run before the tests.
    pub setup: Vec<String>,
    /// Test statements, compared one by one.
    pub tests: Vec<String>,
}

/// The safe-mode rules the engine enforces today (`SAFETY_CHECKS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// A new named node without a label in `CREATE`/`MERGE`.
    LabelLessNode,
    /// A read that starts with `MATCH` and has no `LIMIT` or reducing aggregate.
    UnboundedRead,
    /// An unfiltered `MATCH (n)` feeding a write of `n` (ADR-0849).
    WholeStoreWrite,
}

impl Rule {
    /// Every rule, in the engine's precedence order.
    pub const ALL: [Rule; 3] = [
        Rule::LabelLessNode,
        Rule::UnboundedRead,
        Rule::WholeStoreWrite,
    ];
}

/// How one statement ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Same rows, header and stats in both modes.
    Same,
    /// The same error in both modes.
    SameError,
    /// The engine panicked in both modes: an engine defect, not a safe-mode
    /// difference, and the scenario stops there.
    Panicked,
    /// Safe mode refused a statement the safe-off store ran.
    Refused(Rule),
    /// Safe mode refused a setup statement; the scenario's tests did not run.
    SetupRefused(Rule),
    /// The answers differ but the safe-off store disagrees with itself.
    Unstable,
    /// The safe-on answer differs from a stable safe-off answer.
    Diff(Box<Diff>),
}

/// A statement whose safe-on answer differs from its safe-off answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    /// The scenario's corpus file and name.
    pub scenario: String,
    /// The statement.
    pub statement: String,
    /// The safe-off answer (rendered).
    pub off: String,
    /// The safe-on answer (rendered).
    pub on: String,
}

/// The parsed scenarios of a JSON-lines document; a malformed line names
/// itself in the panic.
pub fn parse_scenarios(jsonl: &str) -> Vec<Scenario> {
    jsonl
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, line)| {
            let v: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("scenario line {}: {e}", at + 1));
            let text = |key: &str| {
                v[key]
                    .as_str()
                    .unwrap_or_else(|| panic!("scenario line {}: `{key}` is not a string", at + 1))
                    .to_string()
            };
            let list = |key: &str| -> Vec<String> {
                v[key]
                    .as_array()
                    .unwrap_or_else(|| panic!("scenario line {}: `{key}` is not a list", at + 1))
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .unwrap_or_else(|| {
                                panic!("scenario line {}: `{key}` holds a non-string", at + 1)
                            })
                            .to_string()
                    })
                    .collect()
            };
            Scenario {
                file: text("file"),
                name: text("name"),
                variant: v["variant"].as_u64().unwrap_or_else(|| {
                    panic!("scenario line {}: `variant` is not a number", at + 1)
                }),
                setup: list("setup"),
                tests: list("tests"),
            }
        })
        .collect()
}

pub fn open(safe_mode: bool) -> Database {
    Database::open_with(
        ":memory:",
        OpenOptions {
            safe_mode,
            ..Default::default()
        },
    )
    .expect("an in-memory store opens")
}

/// Why a statement gave no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The engine returned this error.
    Error(String),
    /// The engine panicked: a defect in either mode, never an agreement.
    Panic,
}

/// What a statement answered: the rendered result (header, sorted rows,
/// stats), or the error text. The one rendering every comparison uses.
pub fn answer(conn: &mut Connection, statement: &str) -> Result<String, Failure> {
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| conn.query(statement)));
    match ran {
        Err(_) => Err(Failure::Panic),
        Ok(Err(e)) => Err(Failure::Error(e.to_string())),
        Ok(Ok(result)) => {
            let mut rows: Vec<String> = result.rows.iter().map(|r| format!("{r:?}")).collect();
            rows.sort();
            Ok(format!(
                "{:?}|{}|{:?}",
                result.header.columns,
                rows.join(";"),
                result.stats
            ))
        }
    }
}

/// The rule behind a safe-mode refusal, or `None` when `error` is not one.
/// The error carries the shape as text only, so this one function owns the
/// match; a refusal naming an unknown shape panics, which forces a new rule
/// to be added to [`Rule`] and to the matrix.
pub fn refusal_rule(error: &str) -> Option<Rule> {
    let shape = error.split_once("not allowed in safe mode: ")?.1;
    let rule = if shape.starts_with("CREATE or MERGE of a new node") {
        Rule::LabelLessNode
    } else if shape.starts_with("an unbounded read") {
        Rule::UnboundedRead
    } else if shape.starts_with("a whole-store write") {
        Rule::WholeStoreWrite
    } else {
        panic!("a safe-mode refusal with no Rule: {error}")
    };
    Some(rule)
}

/// How one statement ended, from its answers on the safe-off store (`off`),
/// the safe-on store (`on`) and the second safe-off store (`off_again`).
fn classify(
    label: &str,
    statement: &str,
    off: &Result<String, Failure>,
    on: &Result<String, Failure>,
    off_again: &Result<String, Failure>,
) -> Outcome {
    if let Err(Failure::Error(e)) = on {
        if let Some(rule) = refusal_rule(e) {
            return Outcome::Refused(rule);
        }
    }
    match (off, on) {
        (Err(Failure::Panic), Err(Failure::Panic)) => Outcome::Panicked,
        (Err(Failure::Panic), _) | (_, Err(Failure::Panic)) => Outcome::Diff(Box::new(Diff {
            scenario: label.to_string(),
            statement: statement.to_string(),
            off: format!("{off:?}"),
            on: format!("{on:?}"),
        })),
        (Ok(x), Ok(y)) if x == y => Outcome::Same,
        (Err(x), Err(y)) if x == y => Outcome::SameError,
        _ if off != off_again => Outcome::Unstable,
        _ => Outcome::Diff(Box::new(Diff {
            scenario: label.to_string(),
            statement: statement.to_string(),
            off: format!("{off:?}"),
            on: format!("{on:?}"),
        })),
    }
}

/// Run one scenario and return the outcome of each statement it reached: a
/// setup refusal, an unrepeatable answer or a difference ends it, and so does
/// a refusal in the tests.
pub fn run_scenario(scenario: &Scenario) -> Vec<Outcome> {
    let (off, on, off_again) = (open(false), open(true), open(false));
    let mut conns = [
        off.connect().expect("a connection"),
        on.connect().expect("a connection"),
        off_again.connect().expect("a connection"),
    ];
    let label = format!(
        "{} :: {} [{}]",
        scenario.file, scenario.name, scenario.variant
    );
    let mut outcomes = Vec::new();
    let mut trial = |statement: &str| {
        let [c_off, c_on, c_again] = &mut conns;
        let (a, b, a2) = (
            answer(c_off, statement),
            answer(c_on, statement),
            answer(c_again, statement),
        );
        classify(&label, statement, &a, &b, &a2)
    };
    for statement in &scenario.setup {
        match trial(statement) {
            Outcome::Same | Outcome::SameError => {}
            Outcome::Refused(rule) => {
                outcomes.push(Outcome::SetupRefused(rule));
                return outcomes;
            }
            // A setup that diverges leaves the stores incomparable.
            other => {
                outcomes.push(other);
                return outcomes;
            }
        }
    }
    for statement in &scenario.tests {
        let outcome = trial(statement);
        let ends = !matches!(outcome, Outcome::Same | Outcome::SameError);
        outcomes.push(outcome);
        if ends {
            break;
        }
    }
    outcomes
}

/// The totals of a run.
#[derive(Debug, Default)]
pub struct Tally {
    /// Scenarios run.
    pub scenarios: usize,
    /// Statements with the same answer in both modes.
    pub same: usize,
    /// Statements with the same error in both modes.
    pub same_error: usize,
    /// Statements whose answer is not repeatable in either mode.
    pub unstable: usize,
    /// Statements that panicked the engine in both modes.
    pub panicked: usize,
    /// Test statements safe mode refused, per rule.
    pub refused: BTreeMap<Rule, usize>,
    /// Setup statements safe mode refused, per rule.
    pub setup_refused: BTreeMap<Rule, usize>,
    /// Every statement whose safe-on answer differs from a stable safe-off one.
    pub diffs: Vec<Diff>,
}

impl Tally {
    fn add(&mut self, outcomes: Vec<Outcome>) {
        self.scenarios += 1;
        for outcome in outcomes {
            match outcome {
                Outcome::Same => self.same += 1,
                Outcome::SameError => self.same_error += 1,
                Outcome::Unstable => self.unstable += 1,
                Outcome::Panicked => self.panicked += 1,
                Outcome::Refused(rule) => *self.refused.entry(rule).or_default() += 1,
                Outcome::SetupRefused(rule) => *self.setup_refused.entry(rule).or_default() += 1,
                Outcome::Diff(diff) => self.diffs.push(*diff),
            }
        }
    }

    /// One report line per counter.
    pub fn report(&self) -> String {
        let mut out = format!(
            "scenarios {}: same {}, same-error {}, unstable {}, engine panics {}, DIFFERENT {}\n",
            self.scenarios,
            self.same,
            self.same_error,
            self.unstable,
            self.panicked,
            self.diffs.len()
        );
        for rule in Rule::ALL {
            out.push_str(&format!(
                "  {rule:?}: refused {}, setup refused {}\n",
                self.refused.get(&rule).copied().unwrap_or(0),
                self.setup_refused.get(&rule).copied().unwrap_or(0)
            ));
        }
        for diff in &self.diffs {
            out.push_str(&format!(
                "DIFF {} :: {}\n  off {}\n  on  {}\n",
                diff.scenario, diff.statement, diff.off, diff.on
            ));
        }
        out
    }
}

/// Run every scenario on `threads` big-stack workers.
pub fn run_all(scenarios: &[Scenario], threads: usize) -> Tally {
    let next = Mutex::new(0usize);
    let tally = Mutex::new(Tally::default());
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            std::thread::Builder::new()
                .stack_size(crate::BIG_STACK_BYTES)
                .spawn_scoped(scope, || loop {
                    let at = {
                        let mut guard = next.lock().expect("the work counter");
                        let at = *guard;
                        *guard += 1;
                        at
                    };
                    let Some(scenario) = scenarios.get(at) else {
                        break;
                    };
                    let outcomes = run_scenario(scenario);
                    tally.lock().expect("the tally").add(outcomes);
                })
                .expect("a worker thread");
        }
    });
    tally.into_inner().expect("the tally")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A difference is what fails a run: it reaches the report and the count
    /// the example's exit status reads.
    #[test]
    fn a_difference_is_counted_and_reported() {
        let mut tally = Tally::default();
        tally.add(vec![
            Outcome::Same,
            Outcome::Diff(Box::new(Diff {
                scenario: "f :: s".into(),
                statement: "RETURN 1".into(),
                off: "Ok(1)".into(),
                on: "Ok(2)".into(),
            })),
        ]);
        assert_eq!(tally.diffs.len(), 1);
        assert!(tally.report().contains("DIFFERENT 1"));
        assert!(tally.report().contains("DIFF f :: s :: RETURN 1"));
    }

    #[test]
    fn a_refusal_names_its_rule_and_an_unknown_shape_is_loud() {
        let refused = |shape: &str| {
            format!("semantic error: SafeModeViolation: This statement is not allowed in safe mode: {shape}. Safe mode")
        };
        assert_eq!(
            refusal_rule(&refused(
                "CREATE or MERGE of a new node `n` without a label"
            )),
            Some(Rule::LabelLessNode)
        );
        assert_eq!(refusal_rule("syntax error: nope"), None);
        let unknown = std::panic::catch_unwind(|| refusal_rule(&refused("something new")));
        assert!(unknown.is_err());
    }

    #[test]
    fn scenarios_parse_from_json_lines() {
        let s = parse_scenarios(
            "{\"file\":\"f\",\"name\":\"n\",\"variant\":0,\"setup\":[\"CREATE (:A)\"],\"tests\":[\"RETURN 1\"]}\n",
        );
        assert_eq!((s.len(), s[0].setup.len(), s[0].tests.len()), (1, 1, 1));
    }
}
