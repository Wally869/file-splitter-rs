use crate::sheet::listed_count;

pub fn deep() -> usize {
    super::super::deep_count() + listed_count()
}
