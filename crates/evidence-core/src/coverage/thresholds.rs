//! Coverage-threshold gating: per-DAL `(statement_min, branch_min)`
//! evaluated against a [`CoverageReport`]'s aggregate percentages.
//!
//! Lives in `evidence-core` (rather than the cargo-evidence binary
//! it's called from) so the same logic is available to integration
//! tests via `cargo test --workspace <pattern>` without needing
//! `--all-targets` or `--bins`. The CLI's `coverage_phase` thinly
//! wraps [`evaluate_thresholds`] and emits the resulting
//! [`CoverageThresholdViolation`]s as JSONL diagnostics.
//!
//! Bug-history note: the pre-0.1.1 `aggregate_branches_percent`
//! summed `lines.{covered,total}` even at the Branch measurement
//! level, so a project at 95% lines / 50% branches passed the
//! DAL-B `branch ≥ 85%` gate spuriously. The fix split the
//! aggregator into [`aggregate_lines_percent`] and
//! [`aggregate_branches_percent`]; the dispatcher in
//! [`evaluate_thresholds`] picks the right one per dimension.
//! Tests below pin both sides plus the BVA cases.

use crate::coverage::report::{CoverageLevel, CoverageReport, Measurement};
use crate::policy::DalCoverageThresholds;

/// One violation: a dimension's observed aggregate is below the
/// DAL's required minimum, or was not measured at all. The CLI emits
/// one `COVERAGE_BELOW_THRESHOLD` or `COVERAGE_NOT_MEASURED`
/// diagnostic per entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverageThresholdViolation {
    /// The level that `dimension` names.
    pub level: CoverageLevel,
    /// `"statement"` or `"branch"`. Static-string so JSONL agents
    /// pattern-match on a stable token.
    pub dimension: &'static str,
    /// Aggregate percentage the report observed (0.0–100.0), or
    /// `None` when the report holds no measurement of the level.
    pub current_percent: Option<f64>,
    /// Minimum required by the DAL (1–100). `u8` matches the
    /// type carried by [`DalCoverageThresholds`].
    pub threshold_percent: u8,
}

/// Evaluate every dimension carried by `thresholds` against
/// `report` and return one [`CoverageThresholdViolation`] per
/// dimension that falls short. A gate never passes on a level that
/// was not measured: a missing measurement and one that counted
/// nothing (`0/0`) are both violations with `current_percent: None`.
///
/// Comparison is strict `<`, not `<=`. These are **engineering
/// quality gates**, not DO-178C A-7 acceptance minima: the
/// cert/record refusal below the gate is an engineering check
/// (uncovered structure above an agreed bar blocks the bundle),
/// never a compliance determination — uncovered structure still
/// requires analysis and disposition before any A-7 objective
/// closes (LLR-108). Equality passes the gate; the
/// `threshold_bva_exact_equality_passes` test pins this.
pub fn evaluate_thresholds(
    report: &CoverageReport,
    thresholds: DalCoverageThresholds,
) -> Vec<CoverageThresholdViolation> {
    [
        (
            CoverageLevel::Statement,
            "statement",
            thresholds.statement_percent,
        ),
        (CoverageLevel::Branch, "branch", thresholds.branch_percent),
    ]
    .into_iter()
    .filter_map(|(level, dimension, gate)| {
        let threshold_percent = gate?;
        let current_percent = measurement_for(report, level).and_then(measured_percent);
        current_percent
            .is_none_or(|current| current < f64::from(threshold_percent))
            .then_some(CoverageThresholdViolation {
                level,
                dimension,
                current_percent,
                threshold_percent,
            })
    })
    .collect()
}

/// Remove the measurements that counted nothing and return their
/// levels. `0/0` is what llvm-cov exports for a level it was not
/// instrumented for, so it must not reach the bundle as a result.
pub fn take_unmeasured_levels(report: &mut CoverageReport) -> Vec<CoverageLevel> {
    let unmeasured: Vec<CoverageLevel> = report
        .measurements
        .iter()
        .filter(|m| measured_percent(m).is_none())
        .map(|m| m.level)
        .collect();
    report
        .measurements
        .retain(|m| !unmeasured.contains(&m.level));
    unmeasured
}

/// Aggregate percentage at the measurement's own level, `None` when it
/// counted nothing.
fn measured_percent(m: &Measurement) -> Option<f64> {
    let (total, percent): (u64, fn(&Measurement) -> f64) = match m.level {
        CoverageLevel::Statement => (
            m.per_file.iter().map(|f| f.lines.total).sum(),
            aggregate_lines_percent,
        ),
        CoverageLevel::Branch => (
            m.per_file
                .iter()
                .filter_map(|f| f.branches.as_ref())
                .map(|b| b.total)
                .sum(),
            aggregate_branches_percent,
        ),
        CoverageLevel::PatternDecision | CoverageLevel::Mcdc => return None,
    };
    (total > 0).then(|| percent(m))
}

fn measurement_for(report: &CoverageReport, level: CoverageLevel) -> Option<&Measurement> {
    report.measurements.iter().find(|m| m.level == level)
}

/// Aggregate percentage for `CoverageLevel::Statement`. Sums
/// per-file line counts. Zero denominator (no executable lines
/// across the measurement) returns `0.0`, never NaN —
/// divide-by-zero on a u64 total would otherwise break f64
/// comparison at every downstream call-site.
pub fn aggregate_lines_percent(m: &Measurement) -> f64 {
    let total: u64 = m.per_file.iter().map(|f| f.lines.total).sum();
    if total == 0 {
        return 0.0;
    }
    let covered: u64 = m.per_file.iter().map(|f| f.lines.covered).sum();
    (covered as f64 / total as f64) * 100.0
}

/// Aggregate percentage for `CoverageLevel::Branch`. Sums
/// per-file `branches.{covered,total}`; files whose `branches`
/// field is `None` contribute `0/0` (no contribution). Zero
/// denominator → `0.0` (no NaN). Separation from
/// [`aggregate_lines_percent`] is load-bearing: summing
/// `lines.*` at branch level was the pre-fix bug — tool
/// reported branch thresholds as met using line-coverage data.
pub fn aggregate_branches_percent(m: &Measurement) -> f64 {
    let total: u64 = m
        .per_file
        .iter()
        .map(|f| f.branches.as_ref().map_or(0, |b| b.total))
        .sum();
    if total == 0 {
        return 0.0;
    }
    let covered: u64 = m
        .per_file
        .iter()
        .map(|f| f.branches.as_ref().map_or(0, |b| b.covered))
        .sum();
    (covered as f64 / total as f64) * 100.0
}

#[cfg(test)]
#[path = "thresholds/tests.rs"]
mod tests;
