//! Sheet fixture: the split moves this file to `sheet/mod.rs` and its items to parts.

mod wrapper;

#[cfg(test)]
#[path = "sheet_rules_tests.rs"]
mod rules_tests;

#[path = "support/extra.rs"]
mod extra;

/// Read from the folder of this file: the path follows the root to `sheet/mod.rs`.
const THEME: &str = include_str!("../assets/theme.txt");

/// An absolute path keeps its text.
const THEME_ABSOLUTE: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/theme.txt"));

pub fn theme_len() -> usize {
    THEME.len() + THEME_ABSOLUTE.len() + wrapper::wrapped() + extra::extra()
}

pub(crate) fn sheet_count() -> usize {
    let first = 1;
    let second = first + 1;
    second
}

fn encode_header_footer() -> String {
    let theme = include_str!("../assets/theme.txt");
    let header = format!("&C{theme}");
    header.trim().to_string()
}

/// Its local `extra` is not the module `extra` of the root: its part needs no `use super::*;`.
fn write_page_setup() -> u32 {
    let width = 2;
    let extra = 0;
    width * 2 + extra
}

/// Named only by the tests of lib.rs: its re-export is `#[cfg(test)]`.
pub(crate) fn tested_total() -> usize {
    let first = 2;
    let second = first * 3;
    second
}

/// Named by wrapper.rs as `crate::sheet::crate_count()`.
fn crate_count() -> usize {
    let first = 1;
    let second = first + 1;
    second
}

/// Imported by inner.rs with `use crate::sheet::listed_count;`.
fn listed_count() -> usize {
    let first = 2;
    let second = first + 1;
    second
}

fn assign_icon_set(icons: &mut Vec<u32>, count: u32) {
    for icon in 0..count {
        icons.push(icon);
    }
}

fn module_source() -> &'static str {
    let source = "Sub Main()";
    let trimmed = source.trim();
    trimmed
}

fn run_proc() -> usize {
    let first = 2;
    let second = first * 2;
    second
}

fn deep_count() -> usize {
    let first = 3;
    let second = first + 1;
    second
}

fn rule_count() -> usize {
    let first = 1;
    let second = first + 2;
    second
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_rules() {
        assert_eq!(rule_count(), 3);
    }
}
