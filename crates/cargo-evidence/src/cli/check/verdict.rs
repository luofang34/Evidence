//! The findings and the terminal that belong to the whole run of
//! `check --mode=source` rather than to one requirement. Pulled into
//! the parent `check.rs` via `#[path]`.

use std::collections::BTreeMap;

use evidence_core::bundle::TestOutcome;
use evidence_core::diagnostic::{Diagnostic, Severity};
use evidence_core::trace::{TraceFiles, unlinked_failed_tests};

use super::render::{terminal_check_fail, terminal_check_ok};
use super::{CargoTestRun, check_test_runtime_failure_diagnostic};
use crate::cli::args::{EXIT_SUCCESS, EXIT_VERIFICATION_FAILURE};

/// How the failure terminal words the count of each error code.
const FAILURE_COUNTS: &[(&str, &str)] = &[
    ("REQ_GAP", "requirement(s) currently in GAP"),
    (
        "REQ_UNVERIFIED",
        "requirement(s) unverified because tests were skipped",
    ),
    (
        "CHECK_UNLINKED_TEST_FAILED",
        "failing test(s) that no requirement links to",
    ),
    (
        "CHECK_TEST_RUNTIME_FAILURE",
        "test run failure(s) with no failing test named",
    ),
];

/// Failures of the test run that no requirement row carries.
///
/// `cargo test` also fails without a `FAILED` line, for example when a
/// test ends its own process. The tests after that point are missing
/// from the outcomes, so the exit status is the only trace they leave.
pub(super) fn test_run_findings(
    trace: &TraceFiles,
    outcomes: &BTreeMap<String, TestOutcome>,
    run: &CargoTestRun,
) -> Vec<Diagnostic> {
    let mut findings: Vec<Diagnostic> = unlinked_failed_tests(trace, outcomes)
        .into_iter()
        .map(|test| Diagnostic {
            code: "CHECK_UNLINKED_TEST_FAILED".to_string(),
            severity: Severity::Error,
            message: format!(
                "test '{test}' failed in this run, and no TEST entry links it to a requirement"
            ),
            location: None,
            fix_hint: None,
            subcommand: Some("check".to_string()),
            root_cause_uid: None,
        })
        .collect();
    let names_a_failure = outcomes
        .values()
        .any(|outcome| *outcome == TestOutcome::Failed);
    if !run.exit_success && !names_a_failure {
        findings.push(check_test_runtime_failure_diagnostic(
            run,
            "named no failing test — a test binary stopped before it reported its results",
        ));
    }
    findings
}

/// Terminal event and exit code for the run: success only when no
/// finding is an error.
pub(super) fn verdict(diagnostics: &[Diagnostic]) -> (Diagnostic, i32) {
    let count = |code: &str| diagnostics.iter().filter(|d| d.code == code).count();
    if !diagnostics.iter().any(|d| d.severity == Severity::Error) {
        let message = format!("{} requirement(s) satisfied", count("REQ_PASS"));
        return (terminal_check_ok(&message), EXIT_SUCCESS);
    }
    let failures: Vec<String> = FAILURE_COUNTS
        .iter()
        .map(|(code, text)| (count(code), text))
        .filter(|(n, _)| *n > 0)
        .map(|(n, text)| format!("{n} {text}"))
        .collect();
    (
        terminal_check_fail(&failures.join("; ")),
        EXIT_VERIFICATION_FAILURE,
    )
}
