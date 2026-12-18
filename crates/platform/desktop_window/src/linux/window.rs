use std::{ffi::c_void, ptr::NonNull};

use accesskit::ActionRequest;
use smol_str::SmolStr;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    protocol::{
        wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_surface,
    },
};
use wayland_protocols::{
    wp::text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3},
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};
use xkbcommon::xkb;

use super::{
    a11y::LinuxA11yAdapter,
    event_loop::{WaylandEventLoop, init_err},
    ime::WaylandImeState,
};
use crate::{
    error::WindowError,
    scroll::normalize_wayland_axis,
    types::{
        A11ySyncCallbacks, ChromeLayout, CursorKind, Dispatcher, EditorImeSnapshot, KeyCode,
        KeyState, Modifiers, PointF, PointerButton, ScrollPhase, SizeF, WaylandSurfaceHandle,
        WindowConfig, WindowEvent, normalize_scale,
    },
};

pub fn map_linux_button(button: u32) -> PointerButton {
    match button {
        0x110 => PointerButton::Primary,
        0x111 => PointerButton::Secondary,
        0x112 => PointerButton::Middle,
        0x113 => PointerButton::Back,
        0x114 => PointerButton::Forward,
        other => PointerButton::Other(other as u16),
    }
}

pub fn map_xkb_keysym(sym: u32) -> KeyCode {
    use KeyCode::*;
    use xkb::keysyms::*;
    match sym {
        KEY_a | KEY_A => KeyA,
        KEY_b | KEY_B => KeyB,
        KEY_c | KEY_C => KeyC,
        KEY_d | KEY_D => KeyD,
        KEY_e | KEY_E => KeyE,
        KEY_f | KEY_F => KeyF,
        KEY_g | KEY_G => KeyG,
        KEY_h | KEY_H => KeyH,
        KEY_i | KEY_I => KeyI,
        KEY_j | KEY_J => KeyJ,
        KEY_k | KEY_K => KeyK,
        KEY_l | KEY_L => KeyL,
        KEY_m | KEY_M => KeyM,
        KEY_n | KEY_N => KeyN,
        KEY_o | KEY_O => KeyO,
        KEY_p | KEY_P => KeyP,
        KEY_q | KEY_Q => KeyQ,
        KEY_r | KEY_R => KeyR,
        KEY_s | KEY_S => KeyS,
        KEY_t | KEY_T => KeyT,
        KEY_u | KEY_U => KeyU,
        KEY_v | KEY_V => KeyV,
        KEY_w | KEY_W => KeyW,
        KEY_x | KEY_X => KeyX,
        KEY_y | KEY_Y => KeyY,
        KEY_z | KEY_Z => KeyZ,
        KEY_0 => Digit0,
        KEY_1 => Digit1,
        KEY_2 => Digit2,
        KEY_3 => Digit3,
        KEY_4 => Digit4,
        KEY_5 => Digit5,
        KEY_6 => Digit6,
        KEY_7 => Digit7,
        KEY_8 => Digit8,
        KEY_9 => Digit9,
        KEY_Return | KEY_KP_Enter => Enter,
        KEY_Escape => Escape,
        KEY_BackSpace => Backspace,
        KEY_Tab | KEY_ISO_Left_Tab => Tab,
        KEY_space => Space,
        KEY_Delete => Delete,
        KEY_Insert => Insert,
        KEY_Home => Home,
        KEY_End => End,
        KEY_Page_Up => PageUp,
        KEY_Page_Down => PageDown,
        KEY_Left => ArrowLeft,
        KEY_Right => ArrowRight,
        KEY_Up => ArrowUp,
        KEY_Down => ArrowDown,
        KEY_Shift_L => ShiftLeft,
        KEY_Shift_R => ShiftRight,
        KEY_Control_L => ControlLeft,
        KEY_Control_R => ControlRight,
        KEY_Alt_L => AltLeft,
        KEY_Alt_R => AltRight,
        KEY_Super_L => MetaLeft,
        KEY_Super_R => MetaRight,
        KEY_F1 => F1,
        KEY_F2 => F2,
        KEY_F3 => F3,
        KEY_F4 => F4,
        KEY_F5 => F5,
        KEY_F6 => F6,
        KEY_F7 => F7,
        KEY_F8 => F8,
        KEY_F9 => F9,
        KEY_F10 => F10,
        KEY_F11 => F11,
        KEY_F12 => F12,
        KEY_minus => Minus,
        KEY_equal => Equal,
        KEY_bracketleft => BracketLeft,
        KEY_bracketright => BracketRight,
        KEY_backslash => Backslash,
        KEY_semicolon => Semicolon,
        KEY_apostrophe => Quote,
        KEY_grave => Backquote,
        KEY_comma => Comma,
        KEY_period => Period,
        KEY_slash => Slash,
        other => Unknown(other),
    }
}

pub struct WaylandState {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    text_input_mgr: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    text_input: Option<zwp_text_input_v3::ZwpTextInputV3>,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    modifiers: Modifiers,
    pointer_pos: PointF,
    size: SizeF,
    scale: f32,
    maximized: bool,
    configured: bool,
    frame_pending: bool,
    close_requested: bool,
    pending_inputs: Vec<WindowEvent>,
    ime: WaylandImeState,
    chrome: ChromeLayout,
    cursor: CursorKind,
    a11y: LinuxA11yAdapter,
}

impl WaylandState {
    pub fn new(size: SizeF, dispatcher: Dispatcher) -> Self {
        Self {
            compositor: None,
            wm_base: None,
            seat: None,
            pointer: None,
            keyboard: None,
            text_input_mgr: None,
            text_input: None,
            xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            modifiers: Modifiers::empty(),
            pointer_pos: PointF::ZERO,
            size,
            scale: 1.0,
            maximized: false,
            configured: false,
            frame_pending: false,
            close_requested: false,
            pending_inputs: Vec::with_capacity(64),
            ime: WaylandImeState::default(),
            chrome: ChromeLayout::default(),
            cursor: CursorKind::Default,
            a11y: LinuxA11yAdapter::new(dispatcher),
        }
    }

    pub fn on_surface_scale(&mut self, factor: i32) {
        if factor > 0 {
            self.scale = normalize_scale(factor as f32);
            self.pending_inputs
                .push(WindowEvent::WindowScaleChanged { scale: self.scale });
        }
    }

    pub fn on_toplevel_configure(&mut self, width: i32, height: i32, states: &[u8]) {
        self.maximized = states
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_ne_bytes(*c))
            .any(|s| s == xdg_toplevel::State::Maximized as u32);
        if width > 0 && height > 0 {
            self.size = SizeF::new(width as f32, height as f32);
            self.pending_inputs.push(WindowEvent::WindowResized {
                size: self.size,
                scale: self.scale,
            });
        }
    }

    pub fn on_toplevel_close(&mut self) {
        self.close_requested = true;
        self.pending_inputs.push(WindowEvent::CloseRequested);
    }

    pub fn on_pointer_enter(&mut self, surface_x: f64, surface_y: f64) {
        self.pointer_pos = PointF::new(surface_x as f32, surface_y as f32);
        self.pending_inputs.push(WindowEvent::PointerEnter {
            position: self.pointer_pos,
            modifiers: self.modifiers,
        });
    }

    pub fn on_pointer_leave(&mut self) {
        self.pending_inputs.push(WindowEvent::PointerLeave);
    }

    pub fn on_pointer_motion(&mut self, surface_x: f64, surface_y: f64) {
        self.pointer_pos = PointF::new(surface_x as f32, surface_y as f32);
        self.pending_inputs.push(WindowEvent::PointerMove {
            position: self.pointer_pos,
            modifiers: self.modifiers,
        });
    }

    pub fn on_pointer_button(&mut self, button: u32, pressed: bool) {
        let button = map_linux_button(button);
        if pressed {
            self.pending_inputs.push(WindowEvent::PointerDown {
                position: self.pointer_pos,
                button,
                modifiers: self.modifiers,
            });
        } else {
            self.pending_inputs.push(WindowEvent::PointerUp {
                position: self.pointer_pos,
                button,
                modifiers: self.modifiers,
            });
        }
    }

    pub fn on_pointer_axis(&mut self, is_horizontal: bool, value: f64) {
        if let Some(delta) = normalize_wayland_axis(is_horizontal, value) {
            self.pending_inputs.push(WindowEvent::Scroll {
                position: self.pointer_pos,
                delta,
                phase: ScrollPhase::Update,
                modifiers: self.modifiers,
            });
        }
    }

    pub fn on_keyboard_focus(&mut self, focused: bool) {
        self.a11y.update_window_focus(focused);
        self.pending_inputs
            .push(WindowEvent::WindowFocusChanged { focused });
    }

    pub fn on_keyboard_modifiers(
        &mut self,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) {
        if let Some(xkb_st) = self.xkb_state.as_mut() {
            xkb_st.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
            let mut m = Modifiers::empty();
            if xkb_st.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE) {
                m |= Modifiers::SHIFT;
            }
            if xkb_st.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE) {
                m |= Modifiers::CTRL;
            }
            if xkb_st.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE) {
                m |= Modifiers::ALT;
            }
            if xkb_st.mod_name_is_active(xkb::MOD_NAME_LOGO, xkb::STATE_MODS_EFFECTIVE) {
                m |= Modifiers::META;
            }
            self.modifiers = m;
        }
    }

    pub fn on_keyboard_key(&mut self, key: u32, down: bool) {
        let xkb_code = xkb::Keycode::new(key + 8);
        let (code, text) = if let Some(xkb_st) = self.xkb_state.as_ref() {
            let sym = xkb_st.key_get_one_sym(xkb_code);
            let utf8 = if down && !self.ime.is_composing() {
                let s = xkb_st.key_get_utf8(xkb_code);
                (!s.is_empty() && !s.chars().all(char::is_control)).then(|| SmolStr::from(s))
            } else {
                None
            };
            (map_xkb_keysym(sym.raw()), utf8)
        } else {
            (KeyCode::Unknown(key), None)
        };
        self.pending_inputs.push(WindowEvent::Key {
            code,
            state: if down { KeyState::Down } else { KeyState::Up },
            repeat: false,
            text,
            modifiers: self.modifiers,
        });
    }

    pub fn set_xkb_keymap_string(&mut self, keymap_str: String) -> bool {
        if let Some(km) = xkb::Keymap::new_from_string(
            &self.xkb_context,
            keymap_str,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) {
            self.xkb_state = Some(xkb::State::new(&km));
            true
        } else {
            false
        }
    }

    pub fn drain_inputs(&mut self) -> Vec<WindowEvent> {
        std::mem::take(&mut self.pending_inputs)
    }

    pub fn sync_a11y(&mut self, cbs: A11ySyncCallbacks<'_>) {
        self.a11y.sync_callbacks(cbs);
    }

    pub fn set_a11y_activated_for_test(&self, active: bool) {
        self.a11y.set_activated_for_test(active);
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.a11y.drain_actions()
    }

    pub fn is_configured(&self) -> bool {
        self.configured
    }

    pub fn is_maximized(&self) -> bool {
        self.maximized
    }

    pub fn is_frame_pending(&self) -> bool {
        self.frame_pending
    }

    pub fn size(&self) -> SizeF {
        self.size
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    pub fn cursor(&self) -> CursorKind {
        self.cursor
    }

    pub fn chrome(&self) -> &ChromeLayout {
        &self.chrome
    }

    fn request_frame_callback(&mut self, surf: &wl_surface::WlSurface, qh: &QueueHandle<Self>) {
        if !self.frame_pending {
            self.frame_pending = true;
            let _ = surf.frame(qh, ());
            surf.commit();
        }
    }
}

delegate_noop!(WaylandState: ignore wl_compositor::WlCompositor);
delegate_noop!(WaylandState: ignore zwp_text_input_manager_v3::ZwpTextInputManagerV3);

pub(crate) fn non_null_ptr(
    ptr: *mut c_void,
    msg: &'static str,
) -> Result<NonNull<c_void>, WindowError> {
    NonNull::new(ptr).ok_or_else(|| WindowError::WindowCreate(msg.into()))
}

pub(crate) fn dispatch_xdg_wm_base_event(
    wm_base: &xdg_wm_base::XdgWmBase,
    event: Option<xdg_wm_base::Event>,
) {
    if let Some(xdg_wm_base::Event::Ping { serial }) = event {
        wm_base.pong(serial);
    }
}

pub(crate) fn dispatch_xdg_surface_event(
    state: &mut WaylandState,
    xdg_surf: &xdg_surface::XdgSurface,
    surf: &wl_surface::WlSurface,
    event: Option<xdg_surface::Event>,
) {
    if let Some(xdg_surface::Event::Configure { serial }) = event {
        xdg_surf.ack_configure(serial);
        state.configured = true;
        surf.commit();
    }
}

pub(crate) fn dispatch_text_input_event(
    state: &mut WaylandState,
    event: Option<zwp_text_input_v3::Event>,
) {
    match event {
        Some(zwp_text_input_v3::Event::Enter { .. }) => state.ime.on_enter(),
        Some(zwp_text_input_v3::Event::Leave { .. }) => {
            if let Some(ev) = state.ime.on_leave() {
                state.pending_inputs.push(WindowEvent::Ime(ev));
            }
        }
        Some(zwp_text_input_v3::Event::PreeditString {
            text,
            cursor_begin,
            cursor_end,
        }) => state.ime.on_preedit_string(text, cursor_begin, cursor_end),
        Some(zwp_text_input_v3::Event::CommitString { text }) => state.ime.on_commit_string(text),
        Some(zwp_text_input_v3::Event::DeleteSurroundingText {
            before_length,
            after_length,
        }) => state
            .ime
            .on_delete_surrounding_text(before_length, after_length),
        Some(zwp_text_input_v3::Event::Done { serial }) => {
            for ev in state.ime.on_done(serial) {
                state.pending_inputs.push(WindowEvent::Ime(ev));
            }
        }
        _ => {}
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "zwp_text_input_manager_v3" => {
                    state.text_input_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event {
            state.on_surface_scale(factor);
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let _ = event;
        state.frame_pending = false;
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for WaylandState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        dispatch_xdg_wm_base_event(wm_base, Some(event));
    }
}

impl Dispatch<xdg_surface::XdgSurface, wl_surface::WlSurface> for WaylandState {
    fn event(
        state: &mut Self,
        xdg_surf: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        surf: &wl_surface::WlSurface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        dispatch_xdg_surface_event(state, xdg_surf, surf, Some(event));
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => state.on_toplevel_configure(width, height, &states),
            xdg_toplevel::Event::Close => state.on_toplevel_close(),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: wayland_client::WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if state.text_input.is_none()
                && let Some(mgr) = state.text_input_mgr.as_ref()
            {
                state.text_input = Some(mgr.get_text_input(seat, qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => state.on_pointer_enter(surface_x, surface_y),
            wl_pointer::Event::Leave { .. } => state.on_pointer_leave(),
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.on_pointer_motion(surface_x, surface_y),
            wl_pointer::Event::Button {
                button,
                state: wayland_client::WEnum::Value(btn_state),
                ..
            } => state.on_pointer_button(
                button,
                matches!(btn_state, wl_pointer::ButtonState::Pressed),
            ),
            wl_pointer::Event::Axis {
                axis: wayland_client::WEnum::Value(axis),
                value,
                ..
            } => state.on_pointer_axis(matches!(axis, wl_pointer::Axis::HorizontalScroll), value),
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: wayland_client::WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                if let Ok(Some(km)) = unsafe {
                    xkb::Keymap::new_from_fd(
                        &state.xkb_context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                } {
                    state.xkb_state = Some(xkb::State::new(&km));
                }
            }
            wl_keyboard::Event::Enter { .. } => state.on_keyboard_focus(true),
            wl_keyboard::Event::Leave { .. } => state.on_keyboard_focus(false),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => state.on_keyboard_modifiers(mods_depressed, mods_latched, mods_locked, group),
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(kstate),
                ..
            } => state.on_keyboard_key(key, matches!(kstate, wl_keyboard::KeyState::Pressed)),
            _ => {}
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        dispatch_text_input_event(state, Some(event));
    }
}

pub struct WaylandHost {
    xdg_toplevel: xdg_toplevel::XdgToplevel,
    xdg_surface: xdg_surface::XdgSurface,
    surface: wl_surface::WlSurface,
    state: WaylandState,
    event_loop: WaylandEventLoop<WaylandState>,
    queue_handle: QueueHandle<WaylandState>,
    connection: Connection,
}

impl WaylandHost {
    pub fn connect(config: &WindowConfig) -> Result<Self, WindowError> {
        Connection::connect_to_env()
            .map_err(init_err)
            .and_then(|connection| Self::from_connection(connection, config))
    }

    pub fn from_connection(
        connection: Connection,
        config: &WindowConfig,
    ) -> Result<Self, WindowError> {
        let dispatcher = Dispatcher::new();
        let mut queue = connection.new_event_queue::<WaylandState>();
        let qh = queue.handle();
        let mut state = WaylandState::new(config.size, dispatcher.clone());
        let display = connection.display();
        let _registry = display.get_registry(&qh, ());
        queue.roundtrip(&mut state).map_err(init_err).and_then(|_| {
            let compositor = state
                .compositor
                .clone()
                .ok_or_else(|| WindowError::WindowCreate("missing wl_compositor".into()))?;
            let wm_base = state
                .wm_base
                .clone()
                .ok_or_else(|| WindowError::WindowCreate("missing xdg_wm_base".into()))?;
            let surface = compositor.create_surface(&qh, ());
            let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, surface.clone());
            let xdg_toplevel = xdg_surface.get_toplevel(&qh, ());
            xdg_toplevel.set_title(config.title.clone());
            xdg_toplevel.set_app_id(String::from("kytrix"));
            if let Some(min) = config.min_size {
                xdg_toplevel.set_min_size(min.width.round() as i32, min.height.round() as i32);
            }
            if let Some(max) = config.max_size {
                xdg_toplevel.set_max_size(max.width.round() as i32, max.height.round() as i32);
            }
            surface.commit();
            let _ = queue.roundtrip(&mut state);
            WaylandEventLoop::new(connection.clone(), queue, dispatcher).map(|event_loop| Self {
                connection,
                queue_handle: qh,
                surface,
                xdg_surface,
                xdg_toplevel,
                event_loop,
                state,
            })
        })
    }

    pub fn xdg_surface(&self) -> &xdg_surface::XdgSurface {
        &self.xdg_surface
    }

    pub fn surface_handle(&self) -> Result<WaylandSurfaceHandle, WindowError> {
        let display_ptr = non_null_ptr(
            self.connection.backend().display_ptr().cast(),
            "null wl_display",
        )?;
        let surface_ptr = non_null_ptr(self.surface.id().as_ptr().cast(), "null wl_surface")?;
        Ok(WaylandSurfaceHandle {
            display_ptr,
            surface_ptr,
        })
    }

    pub fn size(&self) -> SizeF {
        self.state.size
    }

    pub fn scale_factor(&self) -> f32 {
        self.state.scale
    }

    pub fn refresh_rate_hz(&self) -> f64 {
        60.0
    }

    pub fn is_maximized(&self) -> bool {
        self.state.maximized
    }

    pub fn is_minimized(&self) -> bool {
        false
    }

    pub fn close_requested(&self) -> bool {
        self.state.close_requested
    }

    pub fn uses_macos_chrome(&self) -> bool {
        false
    }

    pub fn macos_traffic_light_inset(&self) -> f32 {
        0.0
    }

    pub fn dispatcher(&self) -> Dispatcher {
        self.event_loop.dispatcher().clone()
    }

    pub fn set_title(&mut self, title: &str) {
        self.xdg_toplevel.set_title(title.to_owned());
    }

    pub fn set_dark_mode(&mut self, _dark: bool) {}

    pub fn set_cursor(&mut self, cursor: CursorKind) {
        self.state.cursor = cursor;
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.state.chrome = chrome;
    }

    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let (wants, changed) = self.state.ime.sync_snapshot(snapshot);
        if let Some(ti) = self.state.text_input.as_ref() {
            if changed {
                if wants {
                    ti.enable();
                } else {
                    ti.disable();
                }
            }
            if let Some(snap) = snapshot {
                let (x, y, w, h) = WaylandImeState::cursor_rect_i32(snap.caret_rect);
                ti.set_cursor_rectangle(x, y, w, h);
            }
            if changed || wants {
                ti.commit();
            }
        }
    }

    pub fn sync_a11y(&mut self, cbs: A11ySyncCallbacks<'_>) {
        self.state.sync_a11y(cbs);
    }

    pub fn drain_inputs(&mut self) -> Vec<WindowEvent> {
        self.state.drain_inputs()
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.state.drain_a11y_actions()
    }

    pub fn pump(&mut self) -> bool {
        self.event_loop.pump(&mut self.state)
    }

    pub fn pump_with_modal_step<E>(
        &mut self,
        _on_modal_step: &mut dyn FnMut(&mut Self) -> Result<(), E>,
    ) -> Result<bool, E> {
        Ok(self.pump())
    }

    pub fn minimize(&mut self) {
        self.xdg_toplevel.set_minimized();
    }

    pub fn toggle_maximize(&mut self) {
        if self.state.maximized {
            self.xdg_toplevel.unset_maximized();
        } else {
            self.xdg_toplevel.set_maximized();
        }
    }

    pub fn close(&mut self) {
        self.state.close_requested = true;
    }

    pub fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        if active {
            self.state
                .request_frame_callback(&self.surface, &self.queue_handle);
        }
        self.event_loop.wait(&mut self.state, timeout_ms);
    }
}
