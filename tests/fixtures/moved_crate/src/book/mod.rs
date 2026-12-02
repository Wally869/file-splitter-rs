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
    #[test]
    fn shift_and_keep() { assert_eq!(super::book_total(), 8); }
    #[test]
    fn grow_and_keep() { assert!(super::book_total() > 1); }
}
