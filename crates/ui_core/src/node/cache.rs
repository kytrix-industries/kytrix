#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CacheMode {
    #[default]
    None,
    Bitmap,
}

impl CacheMode {
    #[must_use]
    pub const fn is_bitmap(self) -> bool {
        matches!(self, Self::Bitmap)
    }
}
