use std::env;

use smol_str::SmolStr;
use wayland_client::{
    Connection, QueueHandle,
    protocol::{wl_compositor, wl_pointer, wl_shm, wl_surface},
};
use wayland_cursor::CursorTheme;
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};

use crate::{paint::style::Cursor, platform::linux::surface::WaylandState};

const SHAPE_DEFAULT: u32 = 1;
const SHAPE_POINTER: u32 = 4;
const SHAPE_TEXT: u32 = 9;
const SHAPE_NOT_ALLOWED: u32 = 15;
const SHAPE_GRAB: u32 = 16;
const SHAPE_GRABBING: u32 = 17;
const SHAPE_EW_RESIZE: u32 = 26;
const SHAPE_NS_RESIZE: u32 = 27;

pub(crate) const DEFAULT_CURSOR_SIZE: u32 = 24;

pub(crate) const MIN_CURSOR_SIZE: u32 = 8;
pub(crate) const MAX_CURSOR_SIZE: u32 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorSpec {
    pub shape: u32,
    pub theme_names: &'static [&'static str],
}

#[must_use]
pub(crate) fn spec(cursor: Cursor) -> CursorSpec {
    match cursor {
        Cursor::Default => CursorSpec {
            shape: SHAPE_DEFAULT,
            theme_names: &["left_ptr", "default", "arrow"],
        },
        Cursor::Pointer => CursorSpec {
            shape: SHAPE_POINTER,
            theme_names: &["pointer", "hand2", "hand"],
        },
        Cursor::Text => CursorSpec {
            shape: SHAPE_TEXT,
            theme_names: &["text", "xterm", "ibeam"],
        },
        Cursor::NotAllowed => CursorSpec {
            shape: SHAPE_NOT_ALLOWED,
            theme_names: &["not-allowed", "crossed_circle", "forbidden"],
        },
        Cursor::Grab => CursorSpec {
            shape: SHAPE_GRAB,
            theme_names: &["openhand", "grab", "hand1"],
        },
        Cursor::Grabbing => CursorSpec {
            shape: SHAPE_GRABBING,
            theme_names: &["closedhand", "grabbing", "hand2"],
        },
        Cursor::ResizeHorizontal => CursorSpec {
            shape: SHAPE_EW_RESIZE,
            theme_names: &["sb_h_double_arrow", "ew-resize", "size_hor"],
        },
        Cursor::ResizeVertical => CursorSpec {
            shape: SHAPE_NS_RESIZE,
            theme_names: &["sb_v_double_arrow", "ns-resize", "size_ver"],
        },
    }
}

#[must_use]
pub(crate) fn theme_size(hint: Option<u32>, scale: i32) -> u32 {
    let base = hint.unwrap_or(DEFAULT_CURSOR_SIZE);
    let scaled = base.saturating_mul(scale.max(1) as u32);
    scaled.clamp(MIN_CURSOR_SIZE, MAX_CURSOR_SIZE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorApplyKey {
    pub generation: u32,
    pub cursor: Cursor,
    pub size: u32,
}

#[derive(Debug, Default)]
pub(crate) struct CursorApplyState {
    generation: u32,
    applied: Option<CursorApplyKey>,
}

impl CursorApplyState {
    pub(crate) fn pointer_recreated(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.applied = None;
    }

    pub(crate) fn hidden(&mut self) {
        self.applied = None;
    }

    #[must_use]
    pub(crate) fn needs_apply(&self, cursor: Cursor, size: u32) -> bool {
        self.applied
            != Some(CursorApplyKey {
                generation: self.generation,
                cursor,
                size,
            })
    }

    pub(crate) fn note_applied(&mut self, cursor: Cursor, size: u32) {
        self.applied = Some(CursorApplyKey {
            generation: self.generation,
            cursor,
            size,
        });
    }
}

#[derive(Debug)]
struct LoadedTheme {
    name: SmolStr,
    size: u32,
    theme: CursorTheme,
}

pub(crate) struct CursorManager {
    shape_manager: Option<WpCursorShapeManagerV1>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    shm: Option<wl_shm::WlShm>,
    connection: Connection,
    theme: Option<LoadedTheme>,
    surface: Option<wl_surface::WlSurface>,
    apply: CursorApplyState,
}

impl CursorManager {
    pub(crate) fn new(
        shape_manager: Option<WpCursorShapeManagerV1>,
        shm: Option<wl_shm::WlShm>,
        connection: Connection,
    ) -> Self {
        Self {
            shape_manager,
            shape_device: None,
            shm,
            connection,
            theme: None,
            surface: None,
            apply: CursorApplyState::default(),
        }
    }

    pub(crate) fn pointer_created(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        queue: &QueueHandle<WaylandState>,
    ) {
        if let Some(device) = self.shape_device.take() {
            device.destroy();
        }
        self.apply.pointer_recreated();
        self.shape_device = self
            .shape_manager
            .as_ref()
            .map(|manager| manager.get_pointer(pointer, queue, ()));
    }

    pub(crate) fn pointer_gone(&mut self) {
        if let Some(device) = self.shape_device.take() {
            device.destroy();
        }
        self.apply.pointer_recreated();
    }

    pub(crate) fn hide(&mut self, pointer: Option<&wl_pointer::WlPointer>, serial: u32) {
        if let Some(pointer) = pointer
            && serial != 0
        {
            pointer.set_cursor(serial, None, 0, 0);
        }
        self.apply.hidden();
    }

    pub(crate) fn apply(
        &mut self,
        pointer: Option<&wl_pointer::WlPointer>,
        serial: u32,
        cursor: Cursor,
        scale: i32,
        compositor: &wl_compositor::WlCompositor,
        queue: &QueueHandle<WaylandState>,
    ) -> bool {
        let (Some(pointer), true) = (pointer, serial != 0) else {
            return false;
        };
        let size = theme_size(env_cursor_size(), scale);
        if !self.apply.needs_apply(cursor, size) {
            return true;
        }
        let applied = if let Some(device) = self.shape_device.as_ref() {
            let Ok(shape) = Shape::try_from(spec(cursor).shape) else {
                return false;
            };
            device.set_shape(serial, shape);
            true
        } else {
            self.apply_from_theme(pointer, serial, cursor, size, compositor, queue)
        };
        if applied {
            self.apply.note_applied(cursor, size);
        }
        applied
    }

    fn apply_from_theme(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        serial: u32,
        cursor: Cursor,
        size: u32,
        compositor: &wl_compositor::WlCompositor,
        queue: &QueueHandle<WaylandState>,
    ) -> bool {
        let Some(shm) = self.shm.clone() else {
            return false;
        };
        if self.surface.is_none() {
            self.surface = Some(compositor.create_surface(queue, ()));
        }
        let Some(surface) = self.surface.clone() else {
            return false;
        };
        let name = cursor_theme_name(env::var("XCURSOR_THEME").ok().as_deref());
        if self
            .theme
            .as_ref()
            .is_none_or(|theme| theme.name != name || theme.size != size)
            && let Ok(theme) =
                CursorTheme::load_from_name(&self.connection, shm, name.as_str(), size)
        {
            self.theme = Some(LoadedTheme { name, size, theme });
        }
        let Some(loaded) = self.theme.as_mut() else {
            return false;
        };
        for name in spec(cursor).theme_names {
            let Some(loaded_cursor) = loaded.theme.get_cursor(name) else {
                continue;
            };
            if loaded_cursor.image_count() == 0 {
                continue;
            }
            let image = &loaded_cursor[0];
            let (width, height) = image.dimensions();
            let (xhot, yhot) = image.hotspot();
            surface.attach(Some(&**image), 0, 0);
            surface.damage(
                0,
                0,
                i32::try_from(width).unwrap_or(i32::MAX),
                i32::try_from(height).unwrap_or(i32::MAX),
            );
            surface.commit();
            pointer.set_cursor(
                serial,
                Some(&surface),
                i32::try_from(xhot).unwrap_or(i32::MAX),
                i32::try_from(yhot).unwrap_or(i32::MAX),
            );
            return true;
        }
        false
    }
}

impl Drop for CursorManager {
    fn drop(&mut self) {
        if let Some(device) = self.shape_device.take() {
            device.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
    }
}

fn env_cursor_size() -> Option<u32> {
    cursor_size_hint(env::var("XCURSOR_SIZE").ok().as_deref())
}

fn cursor_size_hint(value: Option<&str>) -> Option<u32> {
    value.and_then(|value| value.parse::<u32>().ok())
}

fn cursor_theme_name(value: Option<&str>) -> SmolStr {
    value
        .filter(|theme| !theme.is_empty())
        .map_or_else(|| SmolStr::new_static("default"), SmolStr::new)
}

#[cfg(test)]
mod tests {
    use super::{
        CursorApplyState, CursorSpec, DEFAULT_CURSOR_SIZE, MAX_CURSOR_SIZE, MIN_CURSOR_SIZE,
        cursor_size_hint, cursor_theme_name, spec, theme_size,
    };
    use crate::paint::style::Cursor;

    const ALL: [Cursor; 8] = [
        Cursor::Default,
        Cursor::Pointer,
        Cursor::Text,
        Cursor::NotAllowed,
        Cursor::Grab,
        Cursor::Grabbing,
        Cursor::ResizeHorizontal,
        Cursor::ResizeVertical,
    ];

    #[test]
    fn every_cursor_maps_to_a_distinct_protocol_shape() {
        let mut shapes = Vec::new();
        for cursor in ALL {
            let CursorSpec { shape, theme_names } = spec(cursor);
            assert!(
                shape >= 1,
                "{cursor:?} 必须映射到合法的 Shape（0 不是枚举值）"
            );
            assert!(!theme_names.is_empty(), "{cursor:?} 必须有回退主题名");
            assert!(
                theme_names.iter().all(|name| !name.is_empty()),
                "{cursor:?} 的主题别名不得为空串"
            );
            assert!(
                !shapes.contains(&shape),
                "{cursor:?} 的 Shape {shape} 与其它光标重复"
            );
            shapes.push(shape);
        }
        assert_eq!(shapes.len(), ALL.len());
    }

    #[test]
    fn cursor_shapes_match_the_protocol_enum() {
        assert_eq!(spec(Cursor::Default).shape, 1, "default");
        assert_eq!(spec(Cursor::Pointer).shape, 4, "pointer");
        assert_eq!(spec(Cursor::Text).shape, 9, "text");
        assert_eq!(spec(Cursor::NotAllowed).shape, 15, "not_allowed");
        assert_eq!(spec(Cursor::Grab).shape, 16, "grab");
        assert_eq!(spec(Cursor::Grabbing).shape, 17, "grabbing");
        assert_eq!(spec(Cursor::ResizeHorizontal).shape, 26, "ew_resize");
        assert_eq!(spec(Cursor::ResizeVertical).shape, 27, "ns_resize");
    }

    #[test]
    fn theme_aliases_cover_the_x11_names() {
        assert!(spec(Cursor::Default).theme_names.contains(&"left_ptr"));
        assert!(spec(Cursor::Pointer).theme_names.contains(&"hand2"));
        assert!(spec(Cursor::Text).theme_names.contains(&"xterm"));
        assert!(
            spec(Cursor::ResizeHorizontal)
                .theme_names
                .contains(&"sb_h_double_arrow")
        );
    }

    #[test]
    fn theme_size_scales_with_the_output_and_clamps() {
        assert_eq!(theme_size(None, 1), DEFAULT_CURSOR_SIZE);
        assert_eq!(theme_size(None, 2), DEFAULT_CURSOR_SIZE * 2);
        assert_eq!(theme_size(Some(48), 1), 48);
        assert_eq!(
            theme_size(None, 0),
            DEFAULT_CURSOR_SIZE,
            "非法 scale 按 1 处理"
        );
        assert_eq!(
            theme_size(Some(1), 1),
            MIN_CURSOR_SIZE,
            "过小的尺寸被抬到下限"
        );
        assert_eq!(
            theme_size(Some(1024), 1),
            MAX_CURSOR_SIZE,
            "过大的尺寸被压到上限（否则 4K 上光标吃掉半屏）"
        );
    }

    #[test]
    fn cursor_size_hint_only_accepts_numeric_values() {
        assert_eq!(cursor_size_hint(Some("48")), Some(48));
        assert_eq!(cursor_size_hint(Some("")), None);
        assert_eq!(cursor_size_hint(Some("large")), None);
        assert_eq!(cursor_size_hint(None), None);
    }

    #[test]
    fn theme_name_falls_back_to_default_without_a_non_empty_env_value() {
        assert_eq!(cursor_theme_name(Some("Adwaita")).as_str(), "Adwaita");
        assert_eq!(cursor_theme_name(Some("")).as_str(), "default");
        assert_eq!(cursor_theme_name(None).as_str(), "default");
    }

    #[test]
    fn repeated_apply_of_the_same_cursor_and_size_is_skipped() {
        let mut state = CursorApplyState::default();
        assert!(state.needs_apply(Cursor::Pointer, 24));
        state.note_applied(Cursor::Pointer, 24);
        assert!(!state.needs_apply(Cursor::Pointer, 24));
        assert!(
            !state.needs_apply(Cursor::Pointer, 24),
            "切回同一个形状（未重新下发）仍视为已下发"
        );
        assert!(
            state.needs_apply(Cursor::Text, 24),
            "Text 是更早下发的那个形状，当前 surface 上是 Pointer ⇒ 必须重发"
        );
    }

    #[test]
    fn every_shape_switch_reapplies_even_when_all_shapes_are_cached() {
        let mut state = CursorApplyState::default();
        for cursor in [Cursor::Default, Cursor::Pointer, Cursor::Text] {
            assert!(state.needs_apply(cursor, 24), "{cursor:?} 首次下发");
            state.note_applied(cursor, 24);
        }
        assert!(
            state.needs_apply(Cursor::Default, 24),
            "缓存命中不等于已下发：surface 上现在是 Text 的 buffer"
        );
        state.note_applied(Cursor::Default, 24);
        assert!(state.needs_apply(Cursor::Text, 24));
        state.note_applied(Cursor::Text, 24);
        assert!(state.needs_apply(Cursor::Pointer, 24));
    }

    #[test]
    fn a_recreated_pointer_device_forces_a_reapply() {
        let mut state = CursorApplyState::default();
        state.note_applied(Cursor::Grab, 32);
        assert!(!state.needs_apply(Cursor::Grab, 32));

        state.pointer_recreated();
        assert!(
            state.needs_apply(Cursor::Grab, 32),
            "pointer 重建后旧 device 已销毁 ⇒ 必须重新 set_shape / set_cursor"
        );
        state.note_applied(Cursor::Grab, 32);

        state.pointer_recreated();
        state.pointer_recreated();
        assert!(
            state.needs_apply(Cursor::Grab, 32),
            "代数只增不减，连续重建仍然要求重发"
        );
    }

    #[test]
    fn a_hidden_cursor_is_reapplied_on_the_next_enter() {
        let mut state = CursorApplyState::default();
        state.note_applied(Cursor::Text, 24);
        state.hidden();
        assert!(
            state.needs_apply(Cursor::Text, 24),
            "离开时我们把光标设成 None，回来必须重新给图像"
        );
    }

    #[test]
    fn a_scale_change_reapplies_the_theme_image() {
        let mut state = CursorApplyState::default();
        state.note_applied(Cursor::Default, theme_size(None, 1));
        assert!(!state.needs_apply(Cursor::Default, theme_size(None, 1)));
        assert!(
            state.needs_apply(Cursor::Default, theme_size(None, 2)),
            "2× 输出上必须换成 2 倍像素的图（否则光标糊）"
        );
    }

    #[test]
    fn an_unsent_shape_is_not_recorded_as_applied() {
        let state = CursorApplyState::default();
        assert!(state.needs_apply(Cursor::NotAllowed, 24));
        assert!(state.needs_apply(Cursor::NotAllowed, 24));
    }
}
