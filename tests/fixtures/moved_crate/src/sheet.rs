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

fn write_page_setup() -> u32 {
    let width = 2;
    let height = 2;
    width * height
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
