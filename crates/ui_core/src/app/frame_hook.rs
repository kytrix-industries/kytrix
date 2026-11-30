#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameHookTrigger {
    Input,
    Resource,
    AppDirty,
    Explicit,
}

impl FrameHookTrigger {
    const fn bit(self) -> u8 {
        match self {
            Self::Input => 1,
            Self::Resource => 2,
            Self::AppDirty => 4,
            Self::Explicit => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameHookTriggers(u8);

impl FrameHookTriggers {
    pub const NONE: Self = Self(0);

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, trigger: FrameHookTrigger) -> bool {
        self.0 & trigger.bit() != 0
    }

    pub(crate) fn insert(&mut self, trigger: FrameHookTrigger) {
        self.0 |= trigger.bit();
    }

    pub(crate) fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}
