#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test setup failures should panic immediately"
)]

use super::*;

fn has_test_fn(source: &str, fn_name: &str) -> bool {
    test_fn_names(source).contains(fn_name)
}

#[test]
fn matches_basic_test_fn() {
    let source = r#"
            #[test]
            fn my_cool_test() {
                assert_eq!(1, 1);
            }
        "#;
    assert!(has_test_fn(source, "my_cool_test"));
}

#[test]
fn rejects_non_test_fn() {
    let source = r#"
            fn helper_not_a_test() {}
        "#;
    assert!(!has_test_fn(source, "helper_not_a_test"));
}

#[test]
fn rejects_unrelated_name() {
    let source = r#"
            #[test]
            fn other_test() {}
        "#;
    assert!(!has_test_fn(source, "my_cool_test"));
}

#[test]
fn accepts_attr_cluster_separated_by_blank_line() {
    let source = r#"
            #[test]

            fn spaced_out_test() {}
        "#;
    assert!(has_test_fn(source, "spaced_out_test"));
}

#[test]
fn accepts_pub_fn() {
    let source = r#"
            #[test]
            pub fn pub_test() {}
        "#;
    assert!(has_test_fn(source, "pub_test"));
}

/// Every name that starts with `real` is a test; every name that
/// starts with `not` stands in a comment or a literal. The literals
/// around them hold the characters that make a scanner lose its place.
#[test]
fn only_code_counts() {
    let source = r##"
/* #[test]
fn not_in_block() {}
/* nested */
#[test]
fn not_after_nested() {} */
#[test]
fn real_after_block() { let quote = '"'; let escaped = '\''; }

/// ```
/// #[test]
/// fn not_in_doc() {}
/// ```
#[test]
// fn not_in_line() {}
fn real_after_line() { fn helper<'a>(_: &'a str) {} helper("https://example.com /*"); }

const TEXT: &str = "\"
#[test]
fn not_in_string() {}
";
const RAW: &str = r#"
#[test]
fn not_in_raw_string() { "quoted" }
"#;
#[test]
fn real_after_raw_string() { let r#type = b"\\"; 'outer: loop { break 'outer; } }

#[test]
fn r#real_raw_name() {}
"##;
    let names: Vec<String> = test_fn_names(source).into_iter().collect();
    let expected = [
        "r#real_raw_name",
        "real_after_block",
        "real_after_line",
        "real_after_raw_string",
    ];
    assert_eq!(names, expected);
}

/// One read per file is what keeps the check linear in the number of
/// selectors, so the index must answer without the files.
#[test]
fn index_does_not_go_back_to_the_files() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let file = tmp.path().join("lib.rs");
    fs::write(&file, "#[test]\nfn kept() {}\n").expect("write lib");
    let index = TestFnIndex::read(tmp.path());
    fs::remove_file(&file).expect("remove lib");

    assert!(index.contains("kept", None));
    assert!(index.contains("kept", Some("lib")));
    assert!(!index.contains("gone", None));
}

/// Regression for the crate-prefix bug: a selector
/// `crate_a::...::fn_name` must not resolve via a homonymous test
/// function in `crate_b`. The `path_matches_prefix` anchor is the
/// guard.
#[test]
fn prefix_anchors_the_search_to_the_right_crate() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let crate_a = tmp.path().join("crates").join("crate_a").join("src");
    let crate_b = tmp.path().join("crates").join("crate_b").join("src");
    fs::create_dir_all(&crate_a).expect("mkdir a");
    fs::create_dir_all(&crate_b).expect("mkdir b");
    // Only crate_b has the test — a homonym in the wrong crate.
    fs::write(crate_a.join("lib.rs"), "pub fn unrelated() {}\n").expect("write a/lib");
    fs::write(
        crate_b.join("lib.rs"),
        "#[test]\nfn my_fn() { assert!(true); }\n",
    )
    .expect("write b/lib");

    let index = TestFnIndex::read(tmp.path());

    // Unqualified selectors resolve against any matching file.
    assert!(index.contains("my_fn", None));
    // Qualified against crate_b: resolves.
    assert!(index.contains("my_fn", Some("crate_b")));
    // Qualified against crate_a: must NOT resolve via crate_b.
    assert!(!index.contains("my_fn", Some("crate_a")));
}

/// Hyphenated crate names (`evidence-core`) expose module paths
/// with underscores (`evidence_core::…`). A selector's leading
/// segment is always the underscore form; the filesystem
/// directory keeps the hyphen. The resolver has to bridge both.
#[test]
fn prefix_matches_hyphenated_crate_dir_when_selector_uses_underscore() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let crate_dir = tmp.path().join("crates").join("evidence-core").join("src");
    fs::create_dir_all(&crate_dir).expect("mkdir crate");
    fs::write(
        crate_dir.join("lib.rs"),
        "#[test]\nfn hyphen_bridge_test() { assert!(true); }\n",
    )
    .expect("write lib");

    let index = TestFnIndex::read(tmp.path());

    // Selector carries the underscore form; directory carries
    // the hyphen form. Resolver bridges the two.
    assert!(index.contains("hyphen_bridge_test", Some("evidence_core")));
    // Direct hyphen form still works (belt-and-suspenders).
    assert!(index.contains("hyphen_bridge_test", Some("evidence-core")));
}
