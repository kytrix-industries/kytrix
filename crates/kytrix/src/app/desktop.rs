use ui::{
    app::Window,
    error::EngineError,
    event::InputKind,
    math::{LogicalSize, px},
    reactive::ReactiveRuntime,
    runtime::{
        desktop::DesktopApp,
        types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
    },
    style::Cursor,
};

use crate::{
    app::{
        services::ShellServices,
        shell::{ShellApp, ShellHostCommand},
    },
    chrome::titlebar::TITLEBAR_HEIGHT,
};

struct KytrixDelegate {
    services: Option<ShellServices>,
    shell: Option<ShellApp>,
    initial_tick_done: bool,
}

impl WindowDelegate for KytrixDelegate {
    fn mount(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime, ctx: &RuntimeContext) {
        let services = self
            .services
            .take()
            .expect("KytrixDelegate::mount called once");
        services.updater.start_background_schedule();
        let macos_inset = ctx.uses_macos_chrome().then(|| {
            let measured = ctx.macos_traffic_light_inset();
            if measured.is_finite() && measured > 0.0 {
                measured.ceil().clamp(0.0, f32::from(u16::MAX)) as u16
            } else {
                0
            }
        });
        let shell = ShellApp::mount(
            window,
            reactive,
            services,
            ctx.dispatcher().clone(),
            macos_inset,
        );
        self.shell = Some(shell);
        self.initial_tick_done = true;
    }

    fn handle_input(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        input: &InputKind,
    ) -> bool {
        self.shell
            .as_mut()
            .is_some_and(|s| s.handle_input(window, reactive, input))
    }

    fn tick(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime, dt_s: f64) -> bool {
        if std::mem::take(&mut self.initial_tick_done) {
            return false;
        }
        self.shell
            .as_mut()
            .is_some_and(|s| s.tick_frame(window, reactive, dt_s))
    }

    fn chrome_regions(&self, window: &Window) -> ChromeRegions {
        let Some(shell) = self.shell.as_ref() else {
            return ChromeRegions::default();
        };
        if shell.has_blocking_overlay()
            || shell.manager().is_drag_visual_active()
            || window.has_open_popups()
        {
            return ChromeRegions::default();
        }
        ChromeRegions {
            titlebar_height: TITLEBAR_HEIGHT,
            resize_border: 8.0,
            maximize_button: shell.titlebar().maximize_button_node(),
            drag_nodes: shell.titlebar().drag_nodes(),
        }
    }

    fn current_cursor(&self) -> Cursor {
        self.shell
            .as_ref()
            .map_or(Cursor::Default, ShellApp::current_cursor)
    }

    fn set_maximized(&mut self, maximized: bool) {
        if let Some(shell) = self.shell.as_mut() {
            shell.set_maximized(maximized);
        }
    }

    fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        let Some(shell) = self.shell.as_ref() else {
            return Vec::new();
        };
        shell
            .drain_host_commands()
            .into_iter()
            .map(|cmd| match cmd {
                ShellHostCommand::OpenUrl(url) => HostCommand::OpenUrl(url),
                ShellHostCommand::CopyClipboard(text) => HostCommand::CopyClipboard(text),
                ShellHostCommand::Minimize => HostCommand::Minimize,
                ShellHostCommand::ToggleMaximize => HostCommand::ToggleMaximize,
                ShellHostCommand::CloseWindow => HostCommand::CloseWindow,
            })
            .collect()
    }

    fn shutdown(&mut self) {
        if let Some(shell) = self.shell.as_mut() {
            shell.shutdown();
        }
    }
}

pub fn run_desktop_app(services: ShellServices) -> Result<(), EngineError> {
    let config = WindowConfig {
        title: String::from("Kytrix"),
        size: LogicalSize::new(px(1280.0), px(860.0)),
        min_size: Some(LogicalSize::new(px(800.0), px(600.0))),
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    DesktopApp::run(
        config,
        KytrixDelegate {
            services: Some(services),
            shell: None,
            initial_tick_done: false,
        },
    )
}
