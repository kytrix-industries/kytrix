#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusBehavior {
    #[default]
    Never,
    Programmatic,
    Tab,
}
