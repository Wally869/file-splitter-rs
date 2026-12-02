use super::{encode_header_footer, write_page_setup};

const RULES: &str = include_str!("../assets/theme.txt");

#[test]
fn header_has_theme() {
    assert!(encode_header_footer().contains(RULES.trim()));
    assert_eq!(write_page_setup(), 4);
}
