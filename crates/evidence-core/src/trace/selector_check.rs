//! Resolve each `TestEntry` selector against actual `#[test] fn`
//! definitions in the workspace source.
//!
//! Without resolution, a refactor that renames a `#[test] fn` leaves
//! the selector dangling — the UUID-based `traces_to` link stays
//! valid, so nothing fires. This module is opt-in because walking
//! the source of a large workspace costs I/O; `cargo evidence trace
//! --validate --check-test-selectors` is the entry point.
//!
//! # Algorithm
//!
//! 1. Walk every `.rs` file under the workspace root (skipping
//!    `target/`) and read each file once.
//! 2. Blank out comments and literals, then record the name of every
//!    `fn <name>(` that has a `#[test]` attribute on one of the
//!    preceding five non-blank lines.
//! 3. For each non-empty selector returned by
//!    `TestEntry::all_selectors`, look up its last `::`-separated
//!    segment. Rust's `cargo test <selector>` convention accepts a
//!    suffix match; we anchor on the function name since that's what
//!    matters for resolution.
//!
//! # What a resolved selector does not show
//!
//! The source text cannot tell whether the test is compiled (`cfg`,
//! features, a file that no module includes) or run (`#[ignore]`).
//! `cargo evidence check` runs the tests and reports on both.
//!
//! # Why a text search, not syn
//!
//! `syn` would handle macro-generated tests (e.g. `#[tokio::test]`,
//! `rstest`, quickcheck-style). This resolver intentionally accepts
//! plain `#[test]` functions only.

mod code_text;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use super::entries::TestEntry;
use code_text::code_only;

/// One unresolvable selector surfaced by [`resolve_test_selectors`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedSelector {
    /// Test entry's human-readable ID (e.g. `"TEST-021"`).
    pub id: String,
    /// The `test_selector` string that couldn't be resolved.
    pub selector: String,
}

/// Walk `workspace_root` looking for a `#[test] fn` matching each
/// selector in `tests`. Returns the list of selectors that couldn't
/// be resolved; empty list means every selector points at a real
/// `#[test]` function.
pub fn resolve_test_selectors(
    tests: &[TestEntry],
    workspace_root: &Path,
) -> Vec<UnresolvedSelector> {
    let inputs: Vec<(String, Vec<String>)> = tests
        .iter()
        .map(|test| (test.id.clone(), test.all_selectors()))
        .collect();
    resolve_selector_inputs(&inputs, workspace_root)
}

pub(crate) fn resolve_selector_inputs(
    tests: &[(String, Vec<String>)],
    workspace_root: &Path,
) -> Vec<UnresolvedSelector> {
    let index = TestFnIndex::read(workspace_root);

    let mut unresolved = Vec::new();
    for (id, selectors) in tests {
        for selector in selectors.iter().filter(|value| !value.trim().is_empty()) {
            let fn_name = selector.rsplit("::").next().unwrap_or(selector);
            // Unqualified selectors don't constrain the search scope.
            let prefix = if selector.contains("::") {
                Some(selector.split("::").next().unwrap_or(selector))
            } else {
                None
            };
            if !index.contains(fn_name, prefix) {
                unresolved.push(UnresolvedSelector {
                    id: id.clone(),
                    selector: selector.clone(),
                });
            }
        }
    }
    unresolved
}

fn collect_rs_files(root: &Path) -> Vec<PathBuf> {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !is_noise_dir(e))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("rs"))
        .map(|e| e.into_path())
        .collect()
}

fn is_noise_dir(e: &DirEntry) -> bool {
    e.file_type().is_dir()
        && matches!(
            e.file_name().to_str(),
            Some("target") | Some(".git") | Some("node_modules")
        )
}

/// Every `#[test]` function name in a source tree with the files that
/// define it.
#[derive(Default)]
struct TestFnIndex {
    files_by_name: BTreeMap<String, Vec<PathBuf>>,
}

impl TestFnIndex {
    /// Read every `.rs` file under `root` once. A file that cannot be
    /// read contributes no names, so its tests stay unresolved.
    fn read(root: &Path) -> Self {
        let mut index = Self::default();
        for file in collect_rs_files(root) {
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            for name in test_fn_names(&text) {
                index
                    .files_by_name
                    .entry(name)
                    .or_default()
                    .push(file.clone());
            }
        }
        index
    }

    /// `true` iff a file whose path contains the selector's leading
    /// segment defines the test `fn_name`.
    ///
    /// The prefix anchor prevents `crate_a::...::fn_name` resolving via
    /// a homonymous test function in `crate_b`. The anchor is
    /// substring-style — matches `crate_a` as a directory name OR as a
    /// filename stem (integration-test binaries) OR as a module path
    /// segment. That's the widest rule that still eliminates cross-
    /// crate false positives; tighter parsing would require mapping
    /// selector prefixes to cargo target conventions, which is not
    /// worth the complexity here.
    fn contains(&self, fn_name: &str, prefix: Option<&str>) -> bool {
        self.files_by_name.get(fn_name).is_some_and(|files| {
            files
                .iter()
                .any(|file| prefix.is_none_or(|p| path_matches_prefix(file, p)))
        })
    }
}

/// Path-based prefix match: accepts `<prefix>.rs` as a filename,
/// `<prefix>/` as a directory segment, or matches against the
/// integration-test convention `tests/<prefix>.rs`. Windows-safe —
/// normalizes separators first.
///
/// Crate names on disk use hyphens (`evidence-core`) while Rust module
/// paths use underscores (`evidence_core::…`). Cargo's cross-walk
/// rule is one-way: hyphens in a crate name become underscores in the
/// module path. To match a selector's leading segment back to a crate
/// directory, try the hyphen form of the prefix as well.
fn path_matches_prefix(path: &Path, prefix: &str) -> bool {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let hyphen_form = prefix.replace('_', "-");
    let stem = path.file_stem().and_then(|s| s.to_str());
    let try_one = |candidate: &str| -> bool {
        if stem == Some(candidate) {
            return true;
        }
        normalized.contains(&format!("/{}/", candidate))
    };
    if try_one(prefix) {
        return true;
    }
    if hyphen_form != prefix && try_one(&hyphen_form) {
        return true;
    }
    false
}

/// Names of the `#[test]` functions that `source` defines in code.
fn test_fn_names(source: &str) -> BTreeSet<String> {
    let code = code_only(source);
    let lines: Vec<&str> = code.lines().collect();
    lines
        .iter()
        .enumerate()
        .flat_map(|(at, line)| fn_names(line).map(move |name| (at, name)))
        .filter(|(at, _)| ends_in_test_attribute(&lines[..*at]))
        .map(|(_, name)| name.to_string())
        .collect()
}

/// `x` for every `fn x(` on the line, whatever stands before the `fn`
/// (`pub(crate)`, `async`, `unsafe`).
fn fn_names(line: &str) -> impl Iterator<Item = &str> {
    line.split("fn ").skip(1).filter_map(|rest| {
        // `#` belongs to the name of a raw identifier, `fn r#try()`.
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '#'))?;
        let (name, tail) = rest.split_at(end);
        (!name.is_empty() && tail.trim_start().starts_with('(')).then_some(name)
    })
}

/// Does the attribute cluster at the end of `above` make the next
/// function a test? Accepts `#[test]`, optionally inside
/// `#[cfg_attr(...)]` — not strict, best-effort. Blank lines do not
/// count, because rustfmt often separates attribute clusters with
/// them.
fn ends_in_test_attribute(above: &[&str]) -> bool {
    let cluster = above
        .iter()
        .rev()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .take(5);
    for line in cluster {
        if line.starts_with("#[test]")
            || line.starts_with("#[cfg_attr") && line.contains("test") && line.contains(',')
        {
            return true;
        }
        // Another function ends the cluster without a #[test].
        if line.starts_with("fn ") || line.starts_with("pub fn ") {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests;
