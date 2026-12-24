//! Failing tests that no TEST entry selects. The requirement report
//! has one row per trace entry, so such a failure has no row to turn
//! into a gap; the caller must report it on its own.

use std::collections::BTreeMap;

use crate::bundle::TestOutcome;
use crate::trace::read::TraceFiles;

use super::builders::ends_with_fn;

/// Outcome keys (`<binary>::<test path>`) of every failed test that no
/// selector in `trace` matches, in key order. A failed test that a
/// selector does match shows up as a gap in
/// [`build_requirement_report`](super::build_requirement_report).
pub fn unlinked_failed_tests(
    trace: &TraceFiles,
    test_outcomes: &BTreeMap<String, TestOutcome>,
) -> Vec<String> {
    let selectors: Vec<String> = trace
        .tests
        .tests
        .iter()
        .flat_map(|test| test.all_selectors())
        .collect();
    test_outcomes
        .iter()
        .filter(|(_, outcome)| **outcome == TestOutcome::Failed)
        .map(|(key, _)| key)
        .filter(|key| {
            !selectors
                .iter()
                .any(|selector| *key == selector || ends_with_fn(key, selector))
        })
        .cloned()
        .collect()
}
