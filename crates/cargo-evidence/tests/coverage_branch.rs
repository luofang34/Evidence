//! `generate --coverage` and branch counts, through the real command.
//!
//! The tests must not need an installed `cargo-llvm-cov`, so a stub on
//! `PATH` stands in for it. Like the real program it counts branches
//! only when the instrumented run got `--branch`. Whether branches can
//! be instrumented is asked of the real `rustc`: `RUSTC_BOOTSTRAP=1`
//! lets a stable one accept the option.

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test setup failures should panic immediately"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use assert_cmd::Command;
use evidence_core::schema_versions::{BOUNDARY, TRACE};
use serde_json::Value;
use tempfile::TempDir;

/// 8 of 10 lines, and 2 of 4 branches when `--branch` was given. A file
/// `fail-run` or `fail-report` next to the stub makes that phase fail
/// with the file's text on stderr. With `no-component-run` or
/// `no-component-report` the toolchain lacks `llvm-tools-preview` in
/// that phase, and the stub acts on it as the real program does.
const STUB: &str = r#"#!/bin/sh
if [ "$2" = --version ]; then echo "cargo-llvm-cov stub"; exit 0; fi
phase=run
if [ "$2" = report ]; then phase=report; fi
if [ -e "$(dirname "$0")/no-component-$phase" ]; then
  add='rustup component add llvm-tools-preview --toolchain stub'
  if [ "$CARGO_LLVM_COV_SETUP" = no ]; then
    echo "error: failed to find llvm-tools-preview, please install llvm-tools-preview with \`$add\`" >&2
    exit 1
  fi
  "$(dirname "$0")"/$add
fi
if [ -e "$(dirname "$0")/fail-$phase" ]; then
  cat "$(dirname "$0")/fail-$phase" >&2
  exit 1
fi
marker="$(dirname "$0")/branches-instrumented"
case " $* " in *" --branch "*) : > "$marker" ;; esac
out=
while [ $# -gt 0 ]; do
  if [ "$1" = --output-path ]; then out=$2; fi
  shift
done
[ -n "$out" ] || exit 0
branches='{"count":0,"covered":0}'
if [ -e "$marker" ]; then branches='{"count":4,"covered":2}'; fi
cat > "$out" <<JSON
{"type":"llvm.coverage.json.export","data":[{"files":[{
  "filename":"$(pwd -P)/crates/fixture/src/lib.rs",
  "summary":{"lines":{"count":10,"covered":8},"branches":$branches}}]}]}
JSON
"#;

/// Notes its arguments in `rustup-calls` and installs nothing.
const RUSTUP_STUB: &str = "#!/bin/sh\necho \"$*\" >> \"$(dirname \"$0\")/rustup-calls\"\n";

struct Fixture {
    workspace: TempDir,
    bin: TempDir,
    out: TempDir,
}

impl Fixture {
    fn new(dal: &str) -> Self {
        let fixture = Self {
            workspace: TempDir::new().unwrap(),
            bin: TempDir::new().unwrap(),
            out: TempDir::new().unwrap(),
        };
        for (name, script) in [("cargo-llvm-cov", STUB), ("rustup", RUSTUP_STUB)] {
            let stub = fixture.bin.path().join(name);
            fs::write(&stub, script).unwrap();
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let root = fixture.workspace.path();
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/fixture\"]\nresolver = \"2\"\n",
        );
        write(
            root,
            "crates/fixture/Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write(
            root,
            "crates/fixture/src/lib.rs",
            "#[test]\nfn passes() {}\n",
        );
        write(root, ".gitignore", "target/\n");
        write(
            root,
            "cert/boundary.toml",
            &format!(
                "[schema]\nversion = \"{BOUNDARY}\"\n\n[scope]\nin_scope = [\"fixture\"]\n\n\
                 [policy]\nno_out_of_scope_deps = false\nforbid_build_rs = false\n\
                 forbid_proc_macros = false\n\n[dal]\ndefault_dal = \"{dal}\"\n"
            ),
        );
        write_adoption_files(root);
        run(root, "cargo", &["generate-lockfile", "--offline"]);
        run(root, "git", &["init", "-q"]);
        run(root, "git", &["add", "-A"]);
        run(
            root,
            "git",
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "init",
            ],
        );
        fixture
    }

    /// Coverage events of one `generate` run and its exit code.
    fn generate(&self, args: &[&str], bootstrap: bool) -> (Vec<Value>, Option<i32>) {
        let env: &[_] = if bootstrap {
            &[("RUSTC_BOOTSTRAP", "1")]
        } else {
            &[]
        };
        self.generate_with_env(args, env)
    }

    fn generate_with_env(&self, args: &[&str], env: &[(&str, &str)]) -> (Vec<Value>, Option<i32>) {
        // cargo also looks for subcommands in $CARGO_HOME/bin, where an
        // installed cargo-llvm-cov would win over the stub.
        let path = std::env::var_os("PATH").unwrap();
        let dirs =
            std::iter::once(self.bin.path().to_path_buf()).chain(std::env::split_paths(&path));
        #[allow(deprecated)]
        let mut command = Command::cargo_bin("cargo-evidence").unwrap();
        command
            .args(["evidence", "--format=jsonl", "generate", "--out-dir"])
            .arg(self.out.path())
            .args(args)
            .current_dir(self.workspace.path())
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .env("CARGO_HOME", self.bin.path())
            .env_remove("RUSTC_BOOTSTRAP")
            .env_remove("CARGO_LLVM_COV_SETUP")
            .envs(env.iter().copied());
        let out = command.output().unwrap();
        let events = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSONL event"))
            .collect();
        (events, out.status.code())
    }
}

/// Levels in the `coverage_summary.json` of the bundle that
/// `GENERATE_OK` names.
fn written_levels(events: &[Value]) -> Vec<String> {
    let done = events
        .iter()
        .find(|event| event["code"] == "GENERATE_OK")
        .expect("a finished bundle");
    let bundle = Path::new(done["location"]["file"].as_str().unwrap());
    let text = fs::read_to_string(bundle.join("coverage/coverage_summary.json")).unwrap();
    let summary: Value = serde_json::from_str(&text).unwrap();
    summary["measurements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["level"].as_str().unwrap().to_string())
        .collect()
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// What the cert profile's doctor precheck asks of a workspace.
fn write_adoption_files(root: &Path) {
    write(
        root,
        "cert/floors.toml",
        "schema_version = 1\n\n[floors]\n\n[per_crate.fixture]\ntest_count = 1\n",
    );
    write(root, "cert/QUALIFICATION.md", "# Qualification\n");
    write(
        root,
        ".github/workflows/ci.yml",
        "jobs:\n  check:\n    steps:\n      - run: cargo evidence check\n",
    );
    write(
        root,
        "README.md",
        "Add `Override-Deterministic-Baseline: <reason>` to the PR body.\n",
    );
    let uid = |layer: usize| format!("{layer:08}-0000-4000-8000-000000000000");
    for (layer, (file, table, id)) in [
        ("sys.toml", "requirements", "SYS-1"),
        ("hlr.toml", "requirements", "HLR-1"),
        ("llr.toml", "requirements", "LLR-1"),
        ("tests.toml", "tests", "TEST-1"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut text = format!(
            "[schema]\nversion = \"{TRACE}\"\n\n[meta]\ndocument_id = \"{id}\"\nrevision = \"1.0\"\n\n\
             [[{table}]]\nid = \"{id}\"\ntitle = \"{id}\"\nowner = \"fixture\"\nuid = \"{}\"\n",
            uid(layer)
        );
        if layer > 0 {
            text.push_str(&format!("traces_to = [\"{}\"]\n", uid(layer - 1)));
        }
        text.push_str(match table {
            "tests" => "test_selector = \"passes\"\n",
            _ => "description = \"d\"\nverification_methods = [\"test\"]\n",
        });
        write(root, &format!("cert/trace/{file}"), &text);
    }
}

fn run(dir: &Path, program: &str, args: &[&str]) {
    let status = std::process::Command::new(program)
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "{program} {args:?}");
}

/// `(severity, message)` of every event with `code`.
fn messages<'a>(events: &'a [Value], code: &str) -> Vec<(&'a str, &'a str)> {
    events
        .iter()
        .filter(|event| event["code"] == code)
        .map(|event| {
            (
                event["severity"].as_str().unwrap(),
                event["message"].as_str().unwrap(),
            )
        })
        .collect()
}

const DEV_ALL: &[&str] = &["--profile", "dev", "--skip-tests", "--coverage", "all"];
/// No `--coverage`. `--skip-tests`, because the cert precheck asks for
/// cargo-nextest otherwise.
const CERT_DEFAULT: &[&str] = &["--profile", "cert", "--skip-tests"];

#[test]
fn branches_are_instrumented_and_reported_as_branches() {
    let fixture = Fixture::new("D");
    let (events, code) = fixture.generate(DEV_ALL, true);

    assert_eq!(code, Some(0), "{events:#?}");
    let ok = messages(&events, "COVERAGE_OK");
    assert_eq!(ok.len(), 1, "{events:#?}");
    assert!(ok[0].1.contains("8/10 lines"), "{ok:?}");
    assert!(ok[0].1.contains("2/4 branches"), "{ok:?}");
    assert!(messages(&events, "COVERAGE_NOT_MEASURED").is_empty());
    assert_eq!(written_levels(&events), ["statement", "branch"]);
}

#[test]
fn branches_the_toolchain_cannot_measure_are_no_result() {
    let fixture = Fixture::new("D");
    let (events, code) = fixture.generate(DEV_ALL, false);

    assert_eq!(code, Some(0), "{events:#?}");
    let missing = messages(&events, "COVERAGE_NOT_MEASURED");
    assert_eq!(missing.len(), 1, "{events:#?}");
    assert_eq!(missing[0].0, "warning");
    assert!(missing[0].1.contains("nightly"), "{missing:?}");
    let ok = messages(&events, "COVERAGE_OK");
    assert!(!ok[0].1.contains("Branch"), "{ok:?}");
    assert_eq!(written_levels(&events), ["statement"]);
}

#[test]
fn unmeasured_branches_do_not_pass_a_gate() {
    let fixture = Fixture::new("B");
    let (events, code) = fixture.generate(CERT_DEFAULT, false);

    assert_eq!(code, Some(1), "{events:#?}");
    let refused = messages(&events, "GENERATE_FAIL");
    assert_eq!(refused.len(), 1, "{events:#?}");
    assert!(refused[0].1.contains("structural coverage"), "{refused:?}");
    let missing = messages(&events, "COVERAGE_NOT_MEASURED");
    assert_eq!(missing.len(), 1, "{events:#?}");
    assert_eq!(missing[0].0, "error");
    assert!(missing[0].1.contains("required ≥ 85%"), "{missing:?}");
}

/// DAL C gates statement coverage alone. 8 of 10 lines is below it.
#[test]
fn cert_default_checks_the_statement_gate() {
    let fixture = Fixture::new("C");
    let (events, code) = fixture.generate(CERT_DEFAULT, false);

    assert_eq!(code, Some(1), "{events:#?}");
    let refused = messages(&events, "GENERATE_FAIL");
    assert_eq!(refused.len(), 1, "{events:#?}");
    assert!(refused[0].1.contains("structural coverage"), "{refused:?}");
    let below = messages(&events, "COVERAGE_BELOW_THRESHOLD");
    assert_eq!(below.len(), 1, "{events:#?}");
    assert!(below[0].1.contains("statement = 80.00%"), "{below:?}");
}

/// Without the tool's stderr a user sees only an exit code. The text is
/// long enough to be cut, and its odd length puts the cut inside a
/// two-byte character.
#[test]
fn a_failing_tool_is_reported_with_its_own_reason() {
    let reason = "error: no object files found.";
    let stderr = format!("{}\n{reason}\n", "é".repeat(3000));
    assert_eq!(stderr.len() % 2, 1);

    for phase in ["run", "report"] {
        let fixture = Fixture::new("D");
        write(fixture.bin.path(), &format!("fail-{phase}"), &stderr);
        let (events, code) = fixture.generate(DEV_ALL, false);

        assert_eq!(code, Some(1), "{phase}: {events:#?}");
        let last = events.last().expect("a terminal event");
        assert_eq!(last["severity"], "error", "{phase}: {last:#?}");
        let message = last["message"].as_str().unwrap();
        assert!(message.contains(reason), "{phase}: {message}");
        assert!(message.len() < stderr.len() / 2, "{phase}: {message}");
    }
}

/// The real program installs a missing component unless it is told not
/// to, and a caller's environment may tell it to.
#[test]
fn a_missing_component_is_named_and_never_installed() {
    for phase in ["run", "report"] {
        for env in [&[][..], &[("CARGO_LLVM_COV_SETUP", "yes")]] {
            let fixture = Fixture::new("D");
            write(fixture.bin.path(), &format!("no-component-{phase}"), "");
            let (events, code) = fixture.generate_with_env(DEV_ALL, env);

            let calls = fixture.bin.path().join("rustup-calls");
            assert!(
                !calls.exists(),
                "{phase} {env:?}: rustup {}",
                fs::read_to_string(&calls).unwrap()
            );
            assert_eq!(code, Some(1), "{phase} {env:?}: {events:#?}");
            let failed = messages(&events, "GENERATE_FAIL");
            assert_eq!(failed.len(), 1, "{phase} {env:?}: {events:#?}");
            assert!(
                failed[0]
                    .1
                    .contains("`rustup component add llvm-tools-preview"),
                "{phase} {env:?}: {failed:?}"
            );
            assert!(messages(&events, "COVERAGE_OK").is_empty(), "{events:#?}");
        }
    }
}
