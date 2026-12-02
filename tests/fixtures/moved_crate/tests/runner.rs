mod common;

fn alpha_value() -> u32 {
    let first = 1;
    let second = first + common::shared();
    second
}

fn beta_value() -> u32 {
    let first = 1;
    let second = first + 1;
    second
}

#[test]
fn values_add_up() {
    assert_eq!(alpha_value() + beta_value(), 5);
}
