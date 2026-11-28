use super::record::FocusOrigin;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Modality {
    last_user_origin: Option<FocusOrigin>,
    had_keyboard_event: bool,
}

impl Modality {
    #[must_use]
    pub(crate) fn last_user_origin(&self) -> Option<FocusOrigin> {
        self.last_user_origin
    }

    #[must_use]
    pub(crate) fn had_keyboard_event(&self) -> bool {
        self.had_keyboard_event
    }

    pub(crate) fn note_origin(&mut self, origin: FocusOrigin) -> bool {
        let before = *self;
        match origin {
            FocusOrigin::Pointer => {
                self.last_user_origin = Some(FocusOrigin::Pointer);
                self.had_keyboard_event = false;
            }
            FocusOrigin::Sequential | FocusOrigin::Directional | FocusOrigin::Accessibility => {
                self.last_user_origin = Some(origin);
            }
            FocusOrigin::Programmatic | FocusOrigin::Popup | FocusOrigin::WindowActivation => {}
        }
        *self != before
    }

    pub(crate) fn note_keyboard_event(&mut self) -> bool {
        let before = self.had_keyboard_event;
        self.had_keyboard_event = true;
        !before
    }
}
