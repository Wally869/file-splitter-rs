mod inner;

use super::{module_source, run_proc};

pub fn wrapped() -> usize {
    let mut icons = Vec::new();
    super::assign_icon_set(&mut icons, 2);
    icons.len() + module_source().len() + run_proc() + inner::deep() + crate::sheet::crate_count()
}
