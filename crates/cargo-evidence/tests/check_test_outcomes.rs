//! `check --mode=source` and `trace --check-test-selectors` against
//! small crates whose tests do not all run and pass. Each test writes
//! a crate and its trace to a temp directory and runs the real command.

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

fn cargo_evidence() -> Command {
    #[allow(deprecated)]
    Command::cargo_bin("cargo-evidence").unwrap()
}

/// Output of `command` with its stdout read as JSONL events.
fn run(command: &mut Command) -> (Output, Vec<Value>) {
    let out = command.output().expect("spawn");
    let events = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("JSONL event"))
        .collect();
    (out, events)
}

fn check(fixture: &Fixture) -> (Output, Vec<Value>) {
    run(cargo_evidence()
        .args(["evidence", "--format=jsonl", "check", "--mode=source"])
        .arg(fixture.path()))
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

/// `trace --check-test-selectors` searches the source text, where a
/// test in a comment looks like a real one.
#[test]
fn selector_of_a_commented_out_test_does_not_resolve() {
    let fixture = Fixture::new(
        r#"
    #[test]
    fn real() {}

    /*
    #[test]
    fn in_block_comment() {}
    */

    #[test]
    // fn in_line_comment() {}
    fn also_real() {}
"#,
        &["real", "also_real", "in_block_comment", "in_line_comment"],
    );
    let (out, events) = run(cargo_evidence()
        .args(["evidence", "--format=jsonl", "trace", "--validate"])
        .arg("--check-test-selectors")
        .current_dir(fixture.path()));

    assert_eq!(out.status.code(), Some(2), "{events:#?}");
    let findings = codes(&events, "TRACE_SELECTOR_UNRESOLVED");
    assert_eq!(findings.len(), 1, "{events:#?}");
    let message = findings[0]["message"].as_str().unwrap();
    assert!(message.starts_with("2 selector(s)"), "{message}");
    assert!(message.contains("'in_block_comment'"), "{message}");
    assert!(message.contains("'in_line_comment'"), "{message}");
}

#[test]
fn should_panic_test_that_passes_satisfies_its_requirement() {
    let fixture = Fixture::new(
        r#"
    #[test]
    #[should_panic]
    fn panics() {
        panic!("boom");
    }

    #[test]
    #[should_panic(expected = "boom")]
    fn panics_with_message() {
        panic!("boom");
    }
"#,
        &["panics", "panics_with_message"],
    );
    let (out, events) = check(&fixture);

    assert_eq!(terminal(&out, &events)["code"], "VERIFY_OK", "{events:#?}");
    for index in 0..2 {
        let event = event_for(&events, &fixture.test_uid(index));
        assert_eq!(event["code"], "REQ_PASS", "{event}");
    }
}

#[test]
fn should_panic_test_that_fails_is_linked_to_its_requirement() {
    let fixture = Fixture::new(
        r#"
    #[test]
    #[should_panic]
    fn does_not_panic() {}
"#,
        &["does_not_panic"],
    );
    let (out, events) = check(&fixture);

    assert_eq!(terminal(&out, &events)["code"], "VERIFY_FAIL");
    let event = event_for(&events, &fixture.test_uid(0));
    let message = event["message"].as_str().unwrap();
    assert!(message.contains("failed in this run"), "{message}");
    assert!(codes(&events, "CHECK_UNLINKED_TEST_FAILED").is_empty());
}
