use std::{ffi::c_void, ptr::NonNull};

use accesskit::ActionRequest;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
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

use crate::{
    app::Window,
    error::{EngineError, PlatformError},
    event::{
        EditorImeSnapshot, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta,
        ScrollPhase,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::{
        host::open_external_url,
        linux::{
            a11y::LinuxA11yAdapter,
            clipboard::WaylandClipboard,
            event_loop::{WaylandEventLoop, init_err},
            ime::WaylandImeState,
        },
        types::{ChromeLayout, Clipboard, PlatformHost},
    },
    render::wgpu_backend::{WgpuBackendMode, WgpuRenderer},
    runtime::{
        desktop::DesktopApp,
        types::{Dispatcher, WindowConfig, WindowDelegate},
    },
    style::Cursor,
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

#[allow(non_upper_case_globals)]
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
    pointer_pos: LogicalPoint,
    size: LogicalSize,
    scale: ScaleFactor,
    maximized: bool,
    configured: bool,
    frame_pending: bool,
    close_requested: bool,
    pending_inputs: Vec<InputKind>,
    ime: WaylandImeState,
    chrome: ChromeLayout,
    cursor: Cursor,
    a11y: LinuxA11yAdapter,
}

impl WaylandState {
    pub(crate) fn new(size: LogicalSize, dispatcher: Dispatcher) -> Self {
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
            pointer_pos: LogicalPoint::ZERO,
            size,
            scale: ScaleFactor::ONE,
            maximized: false,
            configured: false,
            frame_pending: false,
            close_requested: false,
            pending_inputs: Vec::with_capacity(64),
            ime: WaylandImeState::default(),
            chrome: ChromeLayout::default(),
            cursor: Cursor::Default,
            a11y: LinuxA11yAdapter::new(dispatcher),
        }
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
) -> Result<NonNull<c_void>, PlatformError> {
    NonNull::new(ptr).ok_or_else(|| PlatformError::WindowCreate(msg.into()))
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
                state.pending_inputs.push(InputKind::Ime(ev));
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
                state.pending_inputs.push(InputKind::Ime(ev));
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
        if let wl_surface::Event::PreferredBufferScale { factor } = event
            && factor > 0
        {
            state.scale = ScaleFactor::new(factor as f32);
            state
                .pending_inputs
                .push(InputKind::WindowScaleChanged { scale: state.scale });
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
            } => {
                state.maximized = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| u32::from_ne_bytes(*c))
                    .any(|s| s == xdg_toplevel::State::Maximized as u32);
                if width > 0 && height > 0 {
                    state.size = LogicalSize::new(px(width as f32), px(height as f32));
                    state.pending_inputs.push(InputKind::WindowResized {
                        size: state.size,
                        scale: state.scale,
                    });
                }
            }
            xdg_toplevel::Event::Close => {
                state.close_requested = true;
                state.pending_inputs.push(InputKind::CloseRequested);
            }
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
            } => {
                state.pointer_pos = LogicalPoint::new(px(surface_x as f32), px(surface_y as f32));
                state.pending_inputs.push(InputKind::PointerEnter {
                    position: state.pointer_pos,
                    modifiers: state.modifiers,
                });
            }
            wl_pointer::Event::Leave { .. } => {
                state.pending_inputs.push(InputKind::PointerLeave);
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_pos = LogicalPoint::new(px(surface_x as f32), px(surface_y as f32));
                state.pending_inputs.push(InputKind::PointerMove {
                    position: state.pointer_pos,
                    modifiers: state.modifiers,
                });
            }
            wl_pointer::Event::Button {
                button,
                state: wayland_client::WEnum::Value(btn_state),
                ..
            } => {
                let button = map_linux_button(button);
                if matches!(btn_state, wl_pointer::ButtonState::Pressed) {
                    state.pending_inputs.push(InputKind::PointerDown {
                        position: state.pointer_pos,
                        button,
                        modifiers: state.modifiers,
                    });
                } else {
                    state.pending_inputs.push(InputKind::PointerUp {
                        position: state.pointer_pos,
                        button,
                        modifiers: state.modifiers,
                    });
                }
            }
            wl_pointer::Event::Axis {
                axis: wayland_client::WEnum::Value(axis),
                value,
                ..
            } => {
                let delta = if matches!(axis, wl_pointer::Axis::HorizontalScroll) {
                    ScrollDelta::Pixels(LogicalPoint::new(px(value as f32), px(0.0)))
                } else {
                    ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(value as f32)))
                };
                state.pending_inputs.push(InputKind::Scroll {
                    position: state.pointer_pos,
                    delta,
                    phase: ScrollPhase::Update,
                    modifiers: state.modifiers,
                });
            }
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
            wl_keyboard::Event::Enter { .. } => {
                state.a11y.update_window_focus(true);
                state
                    .pending_inputs
                    .push(InputKind::WindowFocusChanged { focused: true });
            }
            wl_keyboard::Event::Leave { .. } => {
                state.a11y.update_window_focus(false);
                state
                    .pending_inputs
                    .push(InputKind::WindowFocusChanged { focused: false });
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_st) = state.xkb_state.as_mut() {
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
                    state.modifiers = m;
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(kstate),
                ..
            } => {
                let down = matches!(kstate, wl_keyboard::KeyState::Pressed);
                let xkb_code = xkb::Keycode::new(key + 8);
                let (code, text) = if let Some(xkb_st) = state.xkb_state.as_ref() {
                    let sym = xkb_st.key_get_one_sym(xkb_code);
                    let utf8 = if down && !state.ime.is_composing() {
                        let s = xkb_st.key_get_utf8(xkb_code);
                        (!s.is_empty() && !s.chars().all(char::is_control))
                            .then(|| SmolStr::from(s))
                    } else {
                        None
                    };
                    (map_xkb_keysym(sym.raw()), utf8)
                } else {
                    (KeyCode::Unknown(key), None)
                };
                state.pending_inputs.push(InputKind::Key {
                    code,
                    state: if down { KeyState::Down } else { KeyState::Up },
                    repeat: false,
                    text,
                    modifiers: state.modifiers,
                });
            }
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
    #[cfg_attr(not(test), allow(dead_code))]
    xdg_surface: xdg_surface::XdgSurface,
    surface: wl_surface::WlSurface,
    state: WaylandState,
    event_loop: WaylandEventLoop<WaylandState>,
    queue_handle: QueueHandle<WaylandState>,
    clipboard: WaylandClipboard,
    connection: Connection,
}

impl WaylandHost {
    pub fn connect(config: &WindowConfig) -> Result<Self, PlatformError> {
        Connection::connect_to_env()
            .map_err(init_err)
            .and_then(|connection| Self::from_connection(connection, config))
    }

    #[cfg(test)]
    pub fn connect_socket(
        stream: std::os::unix::net::UnixStream,
        config: &WindowConfig,
    ) -> Result<Self, PlatformError> {
        Connection::from_socket(stream)
            .map_err(init_err)
            .and_then(|connection| Self::from_connection(connection, config))
    }

    fn from_connection(
        connection: Connection,
        config: &WindowConfig,
    ) -> Result<Self, PlatformError> {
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
                .ok_or_else(|| PlatformError::WindowCreate("missing wl_compositor".into()))?;
            let wm_base = state
                .wm_base
                .clone()
                .ok_or_else(|| PlatformError::WindowCreate("missing xdg_wm_base".into()))?;
            let surface = compositor.create_surface(&qh, ());
            let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, surface.clone());
            let xdg_toplevel = xdg_surface.get_toplevel(&qh, ());
            xdg_toplevel.set_title(config.title.clone());
            xdg_toplevel.set_app_id(String::from("kytrix"));
            if let Some(min) = config.min_size {
                xdg_toplevel.set_min_size(min.width.0.round() as i32, min.height.0.round() as i32);
            }
            if let Some(max) = config.max_size {
                xdg_toplevel.set_max_size(max.width.0.round() as i32, max.height.0.round() as i32);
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
                clipboard: WaylandClipboard::new(),
            })
        })
    }

    pub fn raw_display_handle(&self) -> Result<RawDisplayHandle, PlatformError> {
        non_null_ptr(
            self.connection.backend().display_ptr().cast(),
            "null wl_display",
        )
        .map(|ptr| RawDisplayHandle::Wayland(WaylandDisplayHandle::new(ptr)))
    }

    pub fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError> {
        non_null_ptr(self.surface.id().as_ptr().cast(), "null wl_surface")
            .map(|ptr| RawWindowHandle::Wayland(WaylandWindowHandle::new(ptr)))
    }

    #[cfg(test)]
    pub(crate) fn xdg_handles(
        &mut self,
    ) -> (
        &mut WaylandState,
        xdg_wm_base::XdgWmBase,
        &xdg_surface::XdgSurface,
        &wl_surface::WlSurface,
    ) {
        let wm = self.state.wm_base.clone().expect("wm_base");
        (&mut self.state, wm, &self.xdg_surface, &self.surface)
    }
}

impl PlatformHost for WaylandHost {
    fn size(&self) -> LogicalSize {
        self.state.size
    }
    fn scale_factor(&self) -> ScaleFactor {
        self.state.scale
    }
    fn refresh_rate_hz(&self) -> f64 {
        60.0
    }
    fn is_maximized(&self) -> bool {
        self.state.maximized
    }
    fn close_requested(&self) -> bool {
        self.state.close_requested
    }
    fn uses_macos_chrome(&self) -> bool {
        false
    }
    fn dispatcher(&self) -> Dispatcher {
        self.event_loop.dispatcher().clone()
    }
    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        Box::new(self.clipboard.clone())
    }
    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clipboard.set_text(text)
    }
    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }
    fn set_title(&mut self, title: &str) {
        self.xdg_toplevel.set_title(title.to_owned());
    }
    fn set_dark_mode(&mut self, _dark: bool) {}
    fn set_cursor(&mut self, cursor: Cursor) {
        self.state.cursor = cursor;
    }
    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.state.chrome = chrome;
    }
    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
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
    fn sync_a11y(&mut self, window: &mut Window) {
        self.state.a11y.sync_window(window);
    }
    fn drain_inputs(&mut self) -> Vec<InputKind> {
        std::mem::take(&mut self.state.pending_inputs)
    }
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.state.a11y.drain_actions()
    }
    fn pump_with_live_resize(
        &mut self,
        _on_resize: &mut dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout,
    ) -> bool {
        self.event_loop.pump(&mut self.state)
    }
    fn minimize(&mut self) {
        self.xdg_toplevel.set_minimized();
    }
    fn toggle_maximize(&mut self) {
        if self.state.maximized {
            self.xdg_toplevel.unset_maximized();
        } else {
            self.xdg_toplevel.set_maximized();
        }
    }
    fn close(&mut self) {
        self.state.close_requested = true;
    }
    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        if active {
            self.state
                .request_frame_callback(&self.surface, &self.queue_handle);
        }
        self.event_loop.wait(&mut self.state, timeout_ms);
    }
}

pub(crate) fn run_desktop<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
) -> Result<(), EngineError> {
    WaylandHost::connect(&config)
        .map_err(EngineError::from)
        .and_then(|mut host| {
            host.raw_display_handle()
                .and_then(|d| host.raw_window_handle().map(|w| (d, w)))
                .map_err(EngineError::from)
                .and_then(|(dh, wh)| {
                    WgpuRenderer::new_for_handles(
                        dh,
                        wh,
                        host.size(),
                        host.scale_factor(),
                        WgpuBackendMode::Auto,
                        true,
                    )
                    .map_err(EngineError::from)
                    .and_then(|mut renderer| {
                        DesktopApp::run_with_host(&mut host, &mut renderer, &config, delegate)
                    })
                })
        })
}
