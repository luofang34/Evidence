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

/// Code of the terminal, which must agree with the exit status.
fn terminal<'a>(out: &Output, events: &'a [Value]) -> &'a Value {
    let terminal = events.last().expect("a terminal event");
    let expected = match terminal["code"].as_str() {
        Some("VERIFY_OK") => 0,
        Some("VERIFY_FAIL") => 2,
        other => panic!("unexpected terminal {other:?}"),
    };
    assert_eq!(out.status.code(), Some(expected), "{terminal}");
    terminal
}

fn codes<'a>(events: &'a [Value], code: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["code"] == code)
        .collect()
}

#[test]
fn requirement_with_only_ignored_tests_is_not_satisfied() {
    let fixture = Fixture::new(
        r#"
    #[test]
    fn passes() {}

    #[test]
    #[ignore = "needs a device"]
    fn ignored() {}
"#,
        &["passes", "ignored"],
    );
    let (out, events) = check(&fixture);

    let end = terminal(&out, &events);
    assert_eq!(end["code"], "VERIFY_FAIL", "{events:#?}");
    let message = end["message"].as_str().unwrap();
    assert!(message.starts_with("3 requirement(s) unverified"), "{end}");

    for uid in fixture.requirement_uids(0) {
        assert_eq!(event_for(&events, &uid)["code"], "REQ_PASS");
    }
    for uid in fixture.requirement_uids(1) {
        let event = event_for(&events, &uid);
        assert_eq!(event["code"], "REQ_UNVERIFIED", "{event}");
        assert_eq!(event["severity"], "error", "{event}");
        assert_eq!(event["root_cause_uid"], fixture.test_uid(1), "{event}");
    }
}

#[test]
fn failing_test_without_a_requirement_fails_the_check() {
    let fixture = Fixture::new(
        r#"
    #[test]
    fn passes() {}

    #[test]
    fn no_requirement_selects_this() {
        assert_eq!(1, 2);
    }
"#,
        &["passes"],
    );
    let (out, events) = check(&fixture);

    assert_eq!(terminal(&out, &events)["code"], "VERIFY_FAIL");
    let findings = codes(&events, "CHECK_UNLINKED_TEST_FAILED");
    assert_eq!(findings.len(), 1, "{events:#?}");
    let message = findings[0]["message"].as_str().unwrap();
    assert!(
        message.contains("no_requirement_selects_this"),
        "names the test: {message}"
    );
    assert_eq!(codes(&events, "REQ_PASS").len(), 4, "{events:#?}");
}

/// A failing test that a requirement does link to is a gap of that
/// requirement and not an unlinked failure as well.
#[test]
fn failing_test_with_a_requirement_is_reported_once() {
    let fixture = Fixture::new(
        r#"
    #[test]
    fn fails() {
        assert_eq!(1, 2);
    }
"#,
        &["fails"],
    );
    let (out, events) = check(&fixture);

    assert_eq!(terminal(&out, &events)["code"], "VERIFY_FAIL");
    assert_eq!(codes(&events, "REQ_GAP").len(), 4, "{events:#?}");
    assert!(codes(&events, "CHECK_UNLINKED_TEST_FAILED").is_empty());
    assert!(codes(&events, "CHECK_TEST_RUNTIME_FAILURE").is_empty());
}

/// A test that ends its own process leaves no `FAILED` line, only the
/// exit status of `cargo test`.
#[test]
fn test_binary_that_stops_early_fails_the_check() {
    let fixture = Fixture::new("\n    #[test]\n    fn passes() {}\n", &["passes"]);
    fixture.write(
        "tests/stops.rs",
        "#[test]\nfn stops() {\n    std::process::exit(3);\n}\n",
    );
    let (out, events) = check(&fixture);

    assert_eq!(terminal(&out, &events)["code"], "VERIFY_FAIL");
    assert_eq!(
        codes(&events, "CHECK_TEST_RUNTIME_FAILURE").len(),
        1,
        "{events:#?}"
    );
}
