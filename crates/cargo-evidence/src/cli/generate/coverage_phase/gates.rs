//! What the coverage phase may claim about a level it was asked for:
//! whether branches can be instrumented at all, and which levels and
//! DAL gates have no measurement behind them.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::Result;
use evidence_core::{
    AssuranceLevel, CoverageLevel, CoverageReport, CoverageThresholdViolation, Diagnostic,
    Location, Profile, Severity, evaluate_thresholds,
};

use crate::cli::output::emit_jsonl;

/// Does the active `rustc` accept branch instrumentation?
///
/// `cargo llvm-cov --branch` hands `-Z coverage-options=branch` to
/// rustc on every toolchain, and a stable rustc fails the build on it.
/// Asking rustc itself also covers `RUSTC_BOOTSTRAP` and a nightly
/// without the option.
pub(super) fn can_instrument_branches() -> bool {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    Command::new(rustc)
        .args(["-Z", "coverage-options=branch", "--print", "sysroot"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Levels of one coverage run that ended without a measurement.
pub(super) struct Unmeasured<'a> {
    /// Levels the run was asked for.
    pub(super) requested: &'a [CoverageLevel],
    /// Requested levels for which the export counted nothing.
    pub(super) empty: Vec<CoverageLevel>,
    /// Was the run instrumented for branches?
    pub(super) branches_instrumented: bool,
}

impl Unmeasured<'_> {
    fn reason(&self, level: CoverageLevel) -> &'static str {
        if !self.requested.contains(&level) {
            "this run did not ask for it; use `--coverage=all`"
        } else if level == CoverageLevel::Branch && !self.branches_instrumented {
            "the active rustc refuses `-Z coverage-options=branch`; it takes a nightly \
             toolchain, and one that the installed cargo-llvm-cov supports"
        } else {
            "cargo-llvm-cov counted none in the workspace"
        }
    }
}

/// Report every level without a measurement and, under cert/record,
/// every DAL gate that is not met. Returns `false` when a gate is not
/// met. The dev profile surfaces the numbers but never blocks on them.
pub(super) fn enforce_gates(
    report: &CoverageReport,
    unmeasured: &Unmeasured<'_>,
    profile: Profile,
    max_dal: AssuranceLevel,
    jsonl_output: bool,
    quiet: bool,
) -> Result<bool> {
    let violations = match profile {
        Profile::Dev => Vec::new(),
        Profile::Cert | Profile::Record => {
            evaluate_thresholds(report, max_dal.effective_policy_dal().coverage_thresholds())
        }
    };
    for violation in &violations {
        emit_violation(violation, unmeasured, jsonl_output, quiet)?;
    }
    for level in &unmeasured.empty {
        // A gate on the level has already reported it as an error.
        if !violations.iter().any(|v| v.level == *level) {
            let message = format!(
                "{} coverage was not measured: {}",
                level_name(*level),
                unmeasured.reason(*level)
            );
            emit(
                "COVERAGE_NOT_MEASURED",
                Severity::Warning,
                message,
                jsonl_output,
                quiet,
            )?;
        }
    }
    Ok(violations.is_empty())
}

fn emit_violation(
    violation: &CoverageThresholdViolation,
    unmeasured: &Unmeasured<'_>,
    jsonl_output: bool,
    quiet: bool,
) -> Result<()> {
    let name = level_name(violation.level);
    let required = violation.threshold_percent;
    let (code, message) = match violation.current_percent {
        Some(current) => (
            "COVERAGE_BELOW_THRESHOLD",
            format!("coverage below DAL threshold: {name} = {current:.2}%, required ≥ {required}%"),
        ),
        None => (
            "COVERAGE_NOT_MEASURED",
            format!(
                "{name} coverage was not measured, required ≥ {required}%: {}",
                unmeasured.reason(violation.level)
            ),
        ),
    };
    emit(code, Severity::Error, message, jsonl_output, quiet)
}

fn emit(
    code: &str,
    severity: Severity,
    message: String,
    jsonl_output: bool,
    quiet: bool,
) -> Result<()> {
    if jsonl_output {
        emit_jsonl(&Diagnostic {
            code: code.to_string(),
            severity,
            message,
            location: Some(Location {
                file: Some(PathBuf::from("coverage/coverage_summary.json")),
                ..Location::default()
            }),
            fix_hint: None,
            subcommand: Some("generate".to_string()),
            root_cause_uid: None,
        })?;
    } else if !quiet {
        let tag = if severity == Severity::Error {
            "ERROR"
        } else {
            "warn"
        };
        eprintln!("coverage: {tag}: {message}");
    }
    Ok(())
}

fn level_name(level: CoverageLevel) -> &'static str {
    match level {
        CoverageLevel::Statement => "statement",
        CoverageLevel::Branch => "branch",
        CoverageLevel::PatternDecision => "pattern-decision",
        CoverageLevel::Mcdc => "MC/DC",
    }
}
