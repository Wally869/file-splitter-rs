#![allow(dead_code)]

mod book;
mod sheet;

pub use book::book_total;
pub use sheet::theme_len;

pub fn count() -> usize {
    sheet::sheet_count()
}

#[cfg(test)]
mod tests {
    #[test]
    fn total_is_six() {
        assert_eq!(crate::sheet::tested_total(), 6);
    }
}
