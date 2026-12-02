//! Book fixture: a `mod.rs` split, whose folder already holds `access.rs`.

mod access;

pub fn book_total() -> usize {
    access::access_level() + access_book() + cell_width()
}

fn access_book() -> usize {
    let first = 1;
    let second = first + 1;
    let third = second + 1;
    let fourth = third + 1;
    let fifth = fourth + 1;
    fifth
}

fn cell_width() -> usize {
    let width = 2;
    width
}

#[cfg(test)]
mod tests {
    /// Its file is `tests/checks.rs`, a child of this inline module.
    mod checks;

    #[test]
    fn shift_and_keep() { assert_eq!(super::book_total(), expected_total()); }
    #[test]
    fn grow_and_keep() { assert!(checks::check_total()); }

    /// A helper: it goes to a part of its own, not with the tests.
    fn expected_total() -> usize {
        let total = 8;
        total
    }
}
