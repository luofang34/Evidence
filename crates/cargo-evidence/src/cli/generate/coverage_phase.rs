//! Phase 5b — structural coverage capture via cargo-llvm-cov.
//!
//! Runs between the plain `cargo test` phase and trace validation
//! when the user requests non-`none` coverage. Spawns
//! `cargo llvm-cov --workspace --json --output-path <tmp>`,
//! parses the export, and writes the typed
//! `bundle/coverage/coverage_summary.json` artifact. The bundle
//! walker in `write_sha256sums` picks up the new file
//! automatically at finalize time, so no builder state change is
//! needed.
//!
//! LLR-053.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use evidence_core::bundle::EvidenceBuilder;
use evidence_core::policy::ResolutionPolicy;
use evidence_core::{
    AssuranceLevel, CoverageLevel, Diagnostic, Location, Profile, Severity, parse_llvm_cov_export,
    take_unmeasured_levels,
};
use tempfile::TempDir;

use crate::cli::args::CoverageChoice;
use crate::cli::output::{emit_jsonl, output_tail};

#[path = "coverage_phase/gates.rs"]
mod gates;

/// Outcome of [`run_coverage_phase`]. The caller uses it to
/// decide whether to keep processing (skipped / emitted) or
/// short-circuit to a `GENERATE_FAIL` terminal (cert/record +
/// binary missing, or cert/record + threshold violated).
pub enum CoverageOutcome {
    /// Flag was `none` or profile-derived default was `none` —
    /// skipped entirely. No diagnostic emitted.
    Skipped,
    /// Coverage report written to bundle; DAL thresholds met or
    /// not enforced (dev profile).
    Emitted,
    /// Coverage report written, but one or more DAL-policy
    /// thresholds were not met or had no measurement. Caller
    /// aborts with `GENERATE_FAIL` on cert/record; dev profile
    /// still produces a bundle (the diagnostic is visible in
    /// the JSONL stream).
    BelowThresholdCert,
    /// `cargo-llvm-cov` not on PATH under dev profile — Warning
    /// emitted, generation continues without coverage evidence.
    LlvmCovMissingDev,
    /// `cargo-llvm-cov` not on PATH under cert/record profile —
    /// Error emitted. Caller should abort with `GENERATE_FAIL`.
    LlvmCovMissingCert,
}

/// Resolve the effective coverage choice: explicit CLI flag wins,
/// else fall back to the profile-derived default (dev=none,
/// cert/record=all). A narrower default would leave a DAL gate on the
/// other level without a measurement.
pub fn resolve_choice(cli: Option<CoverageChoice>, profile: Profile) -> CoverageChoice {
    cli.unwrap_or(match profile {
        Profile::Dev => CoverageChoice::None,
        Profile::Cert | Profile::Record => CoverageChoice::All,
    })
}

/// Run Phase 5b. Every llvm-cov spawn carries the run's
/// resolution-policy flags (LLR-140) so the instrumented build
/// and the report passes resolve the dependency graph the same way
/// the rest of the pipeline does.
pub fn run_coverage_phase(
    builder: &mut EvidenceBuilder,
    choice: CoverageChoice,
    profile: Profile,
    max_dal: AssuranceLevel,
    quiet: bool,
    jsonl_output: bool,
) -> Result<CoverageOutcome> {
    let levels = levels_for_choice(choice);
    if levels.is_empty() {
        return Ok(CoverageOutcome::Skipped);
    }
    let resolution_policy = builder.resolution_policy();
    let branches_instrumented =
        levels.contains(&CoverageLevel::Branch) && gates::can_instrument_branches();

    let tmp = TempDir::new().context("creating coverage tempdir")?;
    let json_path = tmp.path().join("llvm-cov.json");
    let lcov_path = tmp.path().join("llvm-cov.lcov");

    // Phase 1: run instrumented tests without emitting a report
    // (leaves profdata files for `report` to consume twice —
    // once per format, avoiding a second test run).
    match spawn_llvm_cov_no_report(resolution_policy, branches_instrumented) {
        Ok(()) => {}
        Err(LlvmCovSpawnError::BinaryMissing) => {
            let is_cert = matches!(profile, Profile::Cert | Profile::Record);
            let severity = if is_cert {
                Severity::Error
            } else {
                Severity::Warning
            };
            emit_llvmcov_missing(severity, profile, jsonl_output, quiet)?;
            return Ok(if is_cert {
                CoverageOutcome::LlvmCovMissingCert
            } else {
                CoverageOutcome::LlvmCovMissingDev
            });
        }
        Err(LlvmCovSpawnError::NonZeroExit { code, stderr }) => {
            anyhow::bail!("cargo-llvm-cov --no-report exited non-zero ({code}):\n{stderr}");
        }
        Err(LlvmCovSpawnError::Other(e)) => return Err(e),
    }
    // Phase 2: extract both JSON + lcov from the cached profdata.
    // Neither can fail BinaryMissing here (we just succeeded with
    // the same binary) so we treat any failure as a hard error.
    spawn_llvm_cov_report(&["--json", "--output-path"], &json_path, resolution_policy)?;
    spawn_llvm_cov_report(&["--lcov", "--output-path"], &lcov_path, resolution_policy)?;

    let json = std::fs::read_to_string(&json_path).context("reading cargo-llvm-cov JSON output")?;
    let workspace_root = std::env::current_dir().context("reading current dir")?;
    let mut report = match parse_llvm_cov_export(&json, &levels, &workspace_root) {
        Ok(r) => r,
        Err(e) => {
            emit_parse_failed(&e.to_string(), jsonl_output, quiet)?;
            return Err(anyhow::anyhow!("cargo-llvm-cov JSON parse failed: {e}"));
        }
    };

    let unmeasured = gates::Unmeasured {
        requested: &levels,
        empty: take_unmeasured_levels(&mut report),
        branches_instrumented,
    };

    let coverage_dir = builder.bundle_dir().join("coverage");
    std::fs::create_dir_all(&coverage_dir).with_context(|| format!("creating {coverage_dir:?}"))?;
    let summary_path = coverage_dir.join("coverage_summary.json");
    std::fs::write(
        &summary_path,
        serde_json::to_string_pretty(&report).context("serializing CoverageReport")?,
    )
    .with_context(|| format!("writing {summary_path:?}"))?;
    let lcov_dest = coverage_dir.join("lcov.info");
    std::fs::copy(&lcov_path, &lcov_dest)
        .with_context(|| format!("copying {lcov_path:?} → {lcov_dest:?}"))?;

    if !report.measurements.is_empty() {
        emit_coverage_ok(&report, jsonl_output, quiet)?;
    }

    // Store the report on the builder so the downstream
    // compliance phase reads aggregate percents for A-7
    // Obj-5/Obj-6 evaluation.
    builder.set_coverage_report(report.clone());

    let gates_met =
        gates::enforce_gates(&report, &unmeasured, profile, max_dal, jsonl_output, quiet)?;
    Ok(if gates_met {
        CoverageOutcome::Emitted
    } else {
        CoverageOutcome::BelowThresholdCert
    })
}

fn levels_for_choice(choice: CoverageChoice) -> Vec<CoverageLevel> {
    match choice {
        CoverageChoice::None => Vec::new(),
        CoverageChoice::Line => vec![CoverageLevel::Statement],
        CoverageChoice::Branch => vec![CoverageLevel::Branch],
        CoverageChoice::All => vec![CoverageLevel::Statement, CoverageLevel::Branch],
    }
}

enum LlvmCovSpawnError {
    BinaryMissing,
    /// `stderr` is the end of what the tool printed there.
    NonZeroExit {
        code: i32,
        stderr: String,
    },
    Other(anyhow::Error),
}

/// `cargo llvm-cov`, told to fail when the toolchain lacks the
/// `llvm-tools-preview` component. By default it installs the component
/// through rustup, and it takes a closed stdin or a set `CI` for
/// consent. A measurement must not change the user's toolchain.
fn llvm_cov_command() -> Command {
    let mut command = Command::new("cargo");
    command.arg("llvm-cov").env("CARGO_LLVM_COV_SETUP", "no");
    command
}

/// Phase-1 spawn: instrumented test run, no report emitted.
/// Leaves profdata files in `target/llvm-cov-target` for the
/// `report` sub-invocations to consume. Carries the run's
/// resolution-policy flags (LLR-140). Without `--branch` here the
/// export counts 0 branches whatever the report pass asks for.
fn spawn_llvm_cov_no_report(
    policy: ResolutionPolicy,
    branches: bool,
) -> Result<(), LlvmCovSpawnError> {
    let result = llvm_cov_command()
        .arg("--workspace")
        .arg("--no-cfg-coverage")
        .arg("--no-report")
        .args(branches.then_some("--branch"))
        .args(policy.cargo_args())
        .env("CARGO_TERM_COLOR", "never")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    interpret_output(result)
}

/// Phase-2 spawn: `cargo llvm-cov report` with a format flag.
/// Reads the cached profdata — fast (no rebuild, no test run).
/// Carries the run's resolution-policy flags (LLR-140).
fn spawn_llvm_cov_report(
    fmt_args: &[&str],
    output_path: &Path,
    policy: ResolutionPolicy,
) -> Result<()> {
    let result = llvm_cov_command()
        .arg("report")
        .args(fmt_args)
        .arg(output_path)
        .args(policy.cargo_args())
        .env("CARGO_TERM_COLOR", "never")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match interpret_output(result) {
        Ok(()) => Ok(()),
        Err(LlvmCovSpawnError::BinaryMissing) => {
            anyhow::bail!("cargo-llvm-cov vanished between --no-report and report phases")
        }
        Err(LlvmCovSpawnError::NonZeroExit { code, stderr }) => {
            anyhow::bail!("cargo llvm-cov report exited non-zero ({code}):\n{stderr}")
        }
        Err(LlvmCovSpawnError::Other(e)) => Err(e),
    }
}

fn interpret_output(
    result: std::io::Result<std::process::Output>,
) -> Result<(), LlvmCovSpawnError> {
    match result {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            // Non-zero exit — could be subcommand-missing ("no
            // such command: llvm-cov") even though `cargo`
            // itself was found. Detect via stderr.
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("no such command: `llvm-cov`") {
                Err(LlvmCovSpawnError::BinaryMissing)
            } else {
                Err(LlvmCovSpawnError::NonZeroExit {
                    code: out.status.code().unwrap_or(-1),
                    stderr: output_tail(&stderr).to_string(),
                })
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // `cargo` itself missing — treat as binary-missing
            // for the purposes of diagnostic emission. Rare in
            // practice (cargo is the entry point for the tool).
            Err(LlvmCovSpawnError::BinaryMissing)
        }
        Err(e) => Err(LlvmCovSpawnError::Other(
            anyhow::anyhow!(e).context("spawning cargo llvm-cov"),
        )),
    }
}

fn emit_llvmcov_missing(
    severity: Severity,
    profile: Profile,
    jsonl_output: bool,
    quiet: bool,
) -> Result<()> {
    let message = format!(
        "cargo-llvm-cov not on PATH; profile={} — install via \
         `cargo install cargo-llvm-cov` to capture structural coverage",
        profile
    );
    if jsonl_output {
        emit_jsonl(&Diagnostic {
            code: "COVERAGE_LLVMCOV_MISSING".to_string(),
            severity,
            message,
            location: None,
            fix_hint: None,
            subcommand: Some("generate".to_string()),
            root_cause_uid: None,
        })?;
    } else if !quiet {
        let tag = if severity == Severity::Error {
            "coverage: ERROR"
        } else {
            "coverage: warn"
        };
        eprintln!("{tag}: cargo-llvm-cov not on PATH; install via `cargo install cargo-llvm-cov`");
    }
    Ok(())
}

fn emit_parse_failed(detail: &str, jsonl_output: bool, quiet: bool) -> Result<()> {
    let message = format!("cargo-llvm-cov JSON parse failed: {detail}");
    if jsonl_output {
        emit_jsonl(&Diagnostic {
            code: "COVERAGE_PARSE_FAILED".to_string(),
            severity: Severity::Error,
            message,
            location: None,
            fix_hint: None,
            subcommand: Some("generate".to_string()),
            root_cause_uid: None,
        })?;
    } else if !quiet {
        eprintln!("coverage: ERROR: {message}");
    }
    Ok(())
}

fn emit_coverage_ok(
    report: &evidence_core::CoverageReport,
    jsonl_output: bool,
    quiet: bool,
) -> Result<()> {
    let summary = report
        .measurements
        .iter()
        .map(|m| {
            let files = m.per_file.len();
            let counts = |f: &evidence_core::FileMeasurement| match (&f.branches, m.level) {
                (Some(b), CoverageLevel::Branch) => (b.covered, b.total),
                _ => (f.lines.covered, f.lines.total),
            };
            let covered: u64 = m.per_file.iter().map(|f| counts(f).0).sum();
            let total: u64 = m.per_file.iter().map(|f| counts(f).1).sum();
            let unit = match m.level {
                CoverageLevel::Branch => "branches",
                _ => "lines",
            };
            format!(
                "{level:?}: {files} file(s), {covered}/{total} {unit}",
                level = m.level
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let message = format!(
        "coverage written (engine={}); {}",
        report
            .measurements
            .first()
            .map(|m| m.engine_version.as_str())
            .unwrap_or("unknown"),
        summary
    );
    if jsonl_output {
        emit_jsonl(&Diagnostic {
            code: "COVERAGE_OK".to_string(),
            severity: Severity::Info,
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
        eprintln!("coverage: {message}");
    }
    Ok(())
}

// Tests live in the sibling `coverage_phase/tests.rs` via `#[path]`
// so this file stays under the 500-line workspace limit while
// keeping the test triplets (normal/robustness/BVA per LLR)
// co-located with the module they verify.
#[cfg(test)]
#[path = "coverage_phase/tests.rs"]
mod tests;
