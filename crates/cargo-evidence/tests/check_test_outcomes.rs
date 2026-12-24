//! `check --mode=source` against small crates whose test runs are not
//! plainly green. Each test writes a crate and its trace to a temp
//! directory and runs the real command, `cargo test` included.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test setup failures should panic immediately"
)]

use std::process::Output;

use assert_cmd::Command;
use serde_json::Value;

#[path = "check_test_outcomes/fixture.rs"]
mod fixture;

use fixture::Fixture;

fn check(fixture: &Fixture) -> (Output, Vec<Value>) {
    #[allow(deprecated)]
    let out = Command::cargo_bin("cargo-evidence")
        .unwrap()
        .args(["evidence", "--format=jsonl", "check", "--mode=source"])
        .arg(fixture.path())
        .output()
        .expect("spawn");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let events = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("JSONL event"))
        .collect();
    (out, events)
}

/// The one event keyed on `uid`.
fn event_for<'a>(events: &'a [Value], uid: &str) -> &'a Value {
    let matches: Vec<&Value> = events
        .iter()
        .filter(|event| event["location"]["entry_uid"] == uid)
        .collect();
    assert_eq!(matches.len(), 1, "one event for {uid}: {events:#?}");
    matches[0]
}

#[test]
fn ignore_reason_does_not_change_the_diagnostic() {
    let fixture = Fixture::new(
        r#"
    #[test]
    #[ignore]
    fn ignored_without_reason() {}

    #[test]
    #[ignore = "needs a device, see the manual"]
    fn ignored_with_reason() {}
"#,
        &["ignored_without_reason", "ignored_with_reason"],
    );
    let (_, events) = check(&fixture);

    for index in 0..2 {
        let event = event_for(&events, &fixture.test_uid(index));
        assert_eq!(event["code"], "REQ_SKIP", "{event}");
    }
}
