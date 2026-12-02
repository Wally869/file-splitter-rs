//! Splits of `tests/fixtures/moved_crate`: code that moves to a new folder keeps the paths
//! it reads from its folder, and the modules below the split root still reach its items.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::helpers::{copy_moved, moved_fixture, read_all, rust_files, split_moved, split_output};

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The root imports `name` from a part (`use <part>::<name>;`), behind `#[cfg(test)]` when
/// `test`.
fn assert_import(root: &str, name: &str, test: bool) {
    let rows: Vec<&str> = root.lines().collect();
    let at = rows
        .iter()
        .position(|row| {
            row.strip_prefix("use ")
                .and_then(|rest| rest.strip_suffix(&format!("::{name};")))
                .is_some_and(|part| part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        })
        .unwrap_or_else(|| panic!("the root does not import `{name}`:\n{root}"));
    let gated = at > 0 && rows[at - 1] == "#[cfg(test)]";
    assert_eq!(gated, test, "`{name}` import gated by cfg(test): {gated}\n{root}");
}

#[test]
fn include_paths_follow_the_moved_code() {
    let copy = split_moved("include");
    let sheet = copy.path().join("src").join("sheet");

    let root = read(&sheet.join("mod.rs"));
    assert!(
        root.contains(r#"include_str!("../../assets/theme.txt")"#),
        "the root's include path did not follow it to sheet/mod.rs:\n{root}"
    );
    assert!(
        root.contains(r#"concat!(env!("CARGO_MANIFEST_DIR"), "/assets/theme.txt")"#),
        "an absolute include path changed:\n{root}"
    );
    let files = read_all(&rust_files(&sheet, &["mod.rs"]));
    let (path, part) = files
        .iter()
        .find(|(_, text)| text.contains("fn encode_header_footer"))
        .expect("a part holds encode_header_footer");
    assert!(
        part.contains(r#"include_str!("../../assets/theme.txt")"#),
        "the include path of a moved fn did not follow it to {}:\n{part}",
        path.display()
    );
}

#[test]
fn path_modules_follow_the_root() {
    let copy = split_moved("path");
    let src = copy.path().join("src");

    // A `#[path]` file beside the split file moves into its folder, without `#[path]`.
    assert!(!src.join("sheet_rules_tests.rs").exists(), "sheet_rules_tests.rs was kept");
    let moved = read(&src.join("sheet").join("rules_tests.rs"));
    assert!(
        moved.contains(r#"include_str!("../../assets/theme.txt")"#),
        "the moved module file's include path did not follow it:\n{moved}"
    );
    let root = read(&src.join("sheet").join("mod.rs"));
    assert!(
        root.contains("#[cfg(test)]\nmod rules_tests;") && !root.contains("sheet_rules_tests"),
        "rules_tests is not declared as a plain module:\n{root}"
    );
    // A `#[path]` file in another folder stays, and its path gets `../`.
    assert!(src.join("support").join("extra.rs").is_file());
    assert!(
        root.contains("#[path = \"../support/extra.rs\"]\nmod extra;"),
        "the path of extra did not follow the root:\n{root}"
    );
    // A test target's `mod common;` keeps reading tests/common/mod.rs.
    let runner = read(&copy.path().join("tests").join("runner").join("main.rs"));
    assert!(
        runner.contains("#[path = \"../common/mod.rs\"]\nmod common;"),
        "common is not found from tests/runner/main.rs:\n{runner}"
    );
}

#[test]
fn moved_items_stay_reachable_from_modules_below_the_root() {
    let copy = split_moved("reach");
    let root = read(&copy.path().join("src").join("sheet").join("mod.rs"));

    // `super::assign_icon_set`, `use super::{module_source, run_proc}` and
    // `crate::sheet::crate_count()` of the existing child wrapper.rs;
    // `super::super::deep_count` and `use crate::sheet::listed_count;` of its child inner.rs.
    for name in [
        "assign_icon_set",
        "module_source",
        "run_proc",
        "deep_count",
        "crate_count",
        "listed_count",
    ] {
        assert_import(&root, name, false);
    }
    // Named only by test modules: the `#[path]` rules_tests and the inline tests.
    for name in ["encode_header_footer", "write_page_setup", "rule_count"] {
        assert_import(&root, name, true);
    }
    // A `pub(crate)` fn that only the tests of lib.rs name.
    let rows: Vec<&str> = root.lines().collect();
    let at = rows
        .iter()
        .position(|row| row.starts_with("pub(crate) use ") && row.ends_with("::tested_total;"))
        .unwrap_or_else(|| panic!("no pub(crate) re-export of tested_total:\n{root}"));
    assert_eq!(rows[at - 1], "#[cfg(test)]", "tested_total re-export not gated:\n{root}");
}

#[test]
fn inline_module_children_and_helpers() {
    let copy = split_moved("inline_children");
    let tests = copy.path().join("src").join("book").join("tests");

    // `super::expected_total()` of the child checks.rs of the inline tests module.
    assert_eq!(
        read(&tests.join("checks.rs")),
        read(&moved_fixture().join("src/book/tests/checks.rs")),
        "the existing checks.rs changed"
    );
    assert_import(&read(&tests.join("mod.rs")), "expected_total", false);
    // The helper and the tests are in different parts.
    let helper = read(&tests.join("expected.rs"));
    assert!(helper.contains("fn expected_total") && !helper.contains("#[test]"));
    let keep = read(&tests.join("keep.rs"));
    assert!(keep.contains("fn shift_and_keep") && !keep.contains("fn expected_total"));
}

#[test]
fn a_local_named_like_a_parent_item_needs_no_glob() {
    let copy = split_moved("local");
    let sheet = copy.path().join("src").join("sheet");

    let files = read_all(&rust_files(&sheet, &["mod.rs"]));
    let (path, part) = files
        .iter()
        .find(|(_, text)| text.contains("fn write_page_setup"))
        .expect("a part holds write_page_setup");
    assert!(
        !part.lines().any(|row| row.trim_start().starts_with("use super::*;")),
        "{} imports its parent for its local `extra` only:\n{part}",
        path.display()
    );
}

#[test]
fn mod_rs_split_keeps_existing_files_and_names_parts_from_items() {
    let copy = split_moved("names");
    let book = copy.path().join("src").join("book");

    assert_eq!(
        read(&book.join("access.rs")),
        read(&moved_fixture().join("src").join("book").join("access.rs")),
        "the existing access.rs changed"
    );
    // `access` is taken and `book` is the folder: the part takes its item's whole name.
    assert!(read(&book.join("access_book.rs")).contains("fn access_book"));
    // `and` is in every test name, but names no topic.
    assert!(read(&book.join("tests").join("keep.rs")).contains("fn shift_and_keep"));
    for file in rust_files(copy.path(), &[]) {
        let stem = file.file_stem().expect("a file stem").to_string_lossy().to_string();
        let numbered = stem
            .rsplit_once('_')
            .is_some_and(|(_, last)| last.chars().all(|c| c.is_ascii_digit()));
        assert!(!numbered && stem != "and", "part name {stem}: {}", file.display());
    }
}

#[test]
fn split_refuses_an_inline_module_folder_beside_its_file() {
    let copy = copy_moved("refuse");
    let book = copy.path().join("src").join("book");
    fs::write(book.join("tests.rs"), "// not a module\n").expect("write tests.rs");

    let output = split_output(&book.join("mod.rs"));
    assert!(!output.status.success(), "the split ran beside an existing tests.rs");
    assert!(
        !book.join("tests").join("mod.rs").exists(),
        "the split wrote tests/mod.rs beside tests.rs"
    );
    assert_eq!(
        read(&book.join("mod.rs")),
        read(&moved_fixture().join("src").join("book").join("mod.rs")),
        "the refused split changed book/mod.rs"
    );
}

#[test]
fn visibility_is_written_as_rustfmt_writes_it() {
    let copy = split_moved("visibility");
    let root = read(&copy.path().join("src").join("sheet").join("mod.rs"));

    assert!(root.contains("pub(crate) use "), "no pub(crate) re-export:\n{root}");
    for (path, text) in read_all(&rust_files(copy.path(), &[])) {
        assert!(!text.contains("pub ("), "spaced visibility in {}:\n{text}", path.display());
    }
}

#[test]
fn moved_fixture_compiles_and_its_tests_pass() {
    let copy = split_moved("moved_compiles");

    let cargo = std::env::var_os("CARGO").expect("cargo test sets CARGO");
    let output = Command::new(cargo)
        .args(["test", "--quiet", "--manifest-path"])
        .arg(copy.path().join("Cargo.toml"))
        .env("RUSTFLAGS", "-D unused-imports")
        .output()
        .expect("run cargo test on the split fixture");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the split moved fixture fails:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The 5 unit tests (rules_tests, the inline tests of sheet, book and lib) and the runner
    // test.
    assert!(
        stdout.contains("5 passed") && stdout.contains("1 passed"),
        "not every test of the fixture ran:\n{stdout}"
    );
}
