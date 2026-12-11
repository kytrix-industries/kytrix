use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::ReleaseManifest;
use download::DEFAULT_RELEASES_PAGE_URL;
use i18n::Translate;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    tree::{NodeId, ScrollAxes},
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, Spinner},
        markdown::MarkdownView,
        navigation::ScrollArea,
    },
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition},
        surface::{GlassOverlay, Separator},
    },
    theme::{ControlSize, TextRole, Theme},
};

use crate::updater::{UpdaterController, UpdaterPhase};

const AVAILABLE_MAX_WIDTH: f32 = 1040.0;
const COMPACT_WIDTH: f32 = 640.0;
const NOTES_MAX_HEIGHT: f32 = 480.0;
const SCRIM_Z_INDEX: i32 = 239;
const MODAL_Z_INDEX: i32 = 240;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdaterDialogEvent {
    OpenReleasePage(SmolStr),
    Closed,
}

struct DownloadingViewSpec<'a> {
    manifest: &'a ReleaseManifest,
    percent: Option<u8>,
    speed_mb_s: f64,
    paused: bool,
    pausing: bool,
}

struct HeaderSpec {
    title: SmolStr,
    version_badge: Option<SmolStr>,
    show_close: bool,
    reset_updater_on_close: Option<Arc<UpdaterController>>,
}

type EventQueue = Rc<RefCell<Vec<UpdaterDialogEvent>>>;

pub struct UpdaterDialog {
    parent_node: Option<NodeId>,
    host_node: Option<NodeId>,
    active_scrim: Option<NodeId>,
    active_modal: Option<NodeId>,
    open: Rc<Cell<bool>>,
    non_cancellable: bool,
    events: EventQueue,
}

impl Default for UpdaterDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdaterDialog {
    pub fn new() -> Self {
        Self {
            parent_node: None,
            host_node: None,
            active_scrim: None,
            active_modal: None,
            open: Rc::new(Cell::new(false)),
            non_cancellable: false,
            events: Rc::new(RefCell::new(Vec::with_capacity(4))),
        }
    }

    pub fn mount(&mut self, window: &mut Window, parent: NodeId) {
        if let Some(prev) = self.host_node.take()
            && window.tree.is_alive(prev)
        {
            window.remove_node(prev);
        }
        self.parent_node = Some(parent);
        let host = window
            .tree
            .create_node(
                parent,
                ui_core::tree::NodeKind::Box,
                std::rc::Rc::new(LayoutStyle::default().absolute().inset_all(px(0.0))),
                VisualStyle::default_arc(),
            )
            .expect("updater dialog mount requires live parent");
        if let Ok(rare) = window.tree.rare_mut(host) {
            rare.z_index = SCRIM_Z_INDEX;
            rare.pointer_transparent = true;
        }
        self.host_node = Some(host);
        self.active_scrim = None;
        self.active_modal = None;
        window.mark_scene_dirty();
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn open(&mut self) {
        self.open.set(true);
    }

    pub fn close(&mut self) {
        if self.open.replace(false) {
            self.events.borrow_mut().push(UpdaterDialogEvent::Closed);
        }
    }

    pub fn handle_escape(&mut self) -> bool {
        if !self.open.get() {
            return false;
        }
        if self.non_cancellable {
            return true;
        }
        self.close();
        true
    }

    pub fn drain_events(&self) -> Vec<UpdaterDialogEvent> {
        self.events.borrow_mut().drain(..).collect()
    }

    pub fn rebuild(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        updater: &Arc<UpdaterController>,
        phase: &UpdaterPhase,
        viewport: LogicalSize,
        tr: &Translate,
    ) {
        self.non_cancellable = matches!(phase, UpdaterPhase::Installing(_));
        let host = self.ensure_host(window);

        if !self.open.get() {
            if let Some(scrim) = self.active_scrim.take() {
                OverlayTransition::animate_scrim_exit_and_remove(
                    window,
                    scrim,
                    self.active_modal.take(),
                    theme,
                    OverlayDirection::Center,
                );
            }
            return;
        }

        let is_entering = self.active_scrim.is_none();
        if let Some(prev) = self.active_scrim.take()
            && window.tree.is_alive(prev)
        {
            window.remove_node(prev);
        }
        self.active_modal = None;
        if let Ok(rare) = window.tree.rare_mut(host) {
            rare.z_index = SCRIM_Z_INDEX;
            rare.pointer_transparent = true;
        }

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let palette = ctx.theme.palette;

        let scrim = ctx.mount_box(
            host,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(palette.scrim),
        );
        ctx.set_z_index(scrim, SCRIM_Z_INDEX);

        let scrim_dismissible = !matches!(
            phase,
            UpdaterPhase::Installing(_)
                | UpdaterPhase::Downloading { .. }
                | UpdaterPhase::ReadyToInstall { .. }
        );
        if scrim_dismissible {
            let open_flag = Rc::clone(&self.open);
            let events = Rc::clone(&self.events);
            let reset_on_failed = matches!(phase, UpdaterPhase::Failed { .. });
            let updater_ref = Arc::clone(updater);
            ctx.window
                .interaction
                .on_event(scrim, EventPhase::Target, move |ev, _| {
                    if let RoutedEvent::Click {
                        button: PointerButton::Primary,
                        ..
                    } = ev.event
                    {
                        if reset_on_failed {
                            updater_ref.cancel_download_or_ready();
                        }
                        if open_flag.replace(false) {
                            events.borrow_mut().push(UpdaterDialogEvent::Closed);
                        }
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }

        let modal_w = compute_modal_width(phase, viewport);
        let modal = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(modal_w))
                    .padding(LogicalEdges::all(px(18.0)))
                    .gap(px(0.0), px(14.0))
                    .overflow_hidden(),
            )
            .z_index(MODAL_Z_INDEX)
            .mount(&mut ctx, scrim);
        if is_entering {
            OverlayTransition::animate_scrim_enter(&mut ctx, scrim);
            OverlayTransition::animate_enter(&mut ctx, modal, OverlayDirection::Center);
        }
        self.active_scrim = Some(scrim);
        self.active_modal = Some(modal);
        if let Ok(rare) = ctx.window.tree.rare_mut(modal) {
            rare.is_popup_root = true;
            rare.a11y_label = Some(tr.text("window.updater.available"));
        }

        match phase {
            UpdaterPhase::Available(manifest) => {
                self.mount_available(&mut ctx, modal, updater, manifest, viewport, tr);
            }
            UpdaterPhase::Downloading {
                manifest,
                percent,
                speed_mb_s,
                paused,
                pausing,
                ..
            } => {
                self.mount_downloading(
                    &mut ctx,
                    modal,
                    updater,
                    DownloadingViewSpec {
                        manifest,
                        percent: *percent,
                        speed_mb_s: *speed_mb_s,
                        paused: *paused,
                        pausing: *pausing,
                    },
                    tr,
                );
            }
            UpdaterPhase::ReadyToInstall { manifest, .. } => {
                self.mount_ready_to_install(&mut ctx, modal, updater, manifest, tr);
            }
            UpdaterPhase::Installing(manifest) => {
                self.mount_installing(&mut ctx, modal, manifest, tr);
            }
            UpdaterPhase::Failed { manifest, reason } => {
                self.mount_failed(&mut ctx, modal, updater, manifest.as_ref(), reason, tr);
            }
            UpdaterPhase::Checking => {
                self.mount_status_dialog(
                    &mut ctx,
                    modal,
                    tr.text("shell.settings.checking_updates"),
                    true,
                    tr,
                );
            }
            UpdaterPhase::UpToDate => {
                self.mount_status_dialog(
                    &mut ctx,
                    modal,
                    tr.text("shell.settings.up_to_date"),
                    false,
                    tr,
                );
            }
            UpdaterPhase::Idle => {
                self.mount_status_dialog(
                    &mut ctx,
                    modal,
                    tr.text("window.updater.available"),
                    false,
                    tr,
                );
            }
        }
    }

    fn mount_available(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        updater: &Arc<UpdaterController>,
        manifest: &ReleaseManifest,
        viewport: LogicalSize,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        self.mount_header(
            ctx,
            modal,
            HeaderSpec {
                title: tr.text("window.updater.available"),
                version_badge: Some(format_smolstr!("v{}", manifest.version)),
                show_close: true,
                reset_updater_on_close: None,
            },
            tr,
        );

        let notes_h = if viewport.height.value() > 0.0 {
            (viewport.height.value() * 0.60).clamp(180.0, NOTES_MAX_HEIGHT)
        } else {
            NOTES_MAX_HEIGHT
        };

        let notes_frame = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(notes_h))
                .padding(LogicalEdges::all(px(12.0)))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(palette.content)
                .with_radius(ctx.theme.radius.panel)
                .with_border(px(1.0), palette.divider),
        );
        let (_, scroll_vp) = ScrollArea::new()
            .layout(LayoutStyle::default().column().fill())
            .axes(ScrollAxes::Vertical)
            .mount(ctx, notes_frame);

        let notes_content = ctx.mount_box(
            scroll_vp,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::new(px(0.0), px(0.0), px(10.0), px(0.0))),
            VisualStyle::default(),
        );
        let fallback_note = format_smolstr!("Kytrix v{}", manifest.version);
        let notes = manifest
            .note_for(tr.locale().as_str())
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(fallback_note.as_str());
        MarkdownView::new(notes)
            .compact(false)
            .mount(ctx, notes_content);

        let supported = updater.is_install_supported(manifest);
        if !supported {
            AlertBanner::new(
                tr.text("shell.updater.unsupported_platform"),
                AlertTone::Warning,
            )
            .mount(ctx, modal);
        }

        Separator::horizontal().mount(ctx, modal);

        let footer = mount_footer_row(ctx, modal);
        let cancel_open = Rc::clone(&self.open);
        let cancel_events = Rc::clone(&self.events);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                if cancel_open.replace(false) {
                    cancel_events.borrow_mut().push(UpdaterDialogEvent::Closed);
                }
            });

        if supported {
            let updater_dl = Arc::clone(updater);
            let manifest_dl = manifest.clone();
            Button::new(tr.text("shell.updater.update_now"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(ctx, footer, move || {
                    updater_dl.start_download(manifest_dl.clone());
                });
        } else {
            let open_events = Rc::clone(&self.events);
            Button::new(tr.text("shell.updater.open_releases"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .trailing_icon(IconName::ExternalLink)
                .mount_with(ctx, footer, move || {
                    open_events
                        .borrow_mut()
                        .push(UpdaterDialogEvent::OpenReleasePage(SmolStr::new_static(
                            DEFAULT_RELEASES_PAGE_URL,
                        )));
                });
        }
    }

    fn mount_downloading(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        updater: &Arc<UpdaterController>,
        spec: DownloadingViewSpec<'_>,
        tr: &Translate,
    ) {
        let DownloadingViewSpec {
            manifest,
            percent,
            speed_mb_s,
            paused,
            pausing,
        } = spec;
        let palette = ctx.theme.palette;
        self.mount_header(
            ctx,
            modal,
            HeaderSpec {
                title: tr.text("window.updater.available"),
                version_badge: Some(format_smolstr!("v{}", manifest.version)),
                show_close: false,
                reset_updater_on_close: None,
            },
            tr,
        );

        let body = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );

        let caption = if pausing {
            tr.text("window.updater.pausing")
        } else if paused {
            match percent {
                Some(pct) => i18n::t!(tr, "shell.updater.paused", percent = pct),
                None => tr.text("window.updater.paused"),
            }
        } else {
            match percent {
                Some(pct) => {
                    let speed = format_smolstr!("{:.2} MB/s", speed_mb_s.max(0.0));
                    i18n::t!(
                        tr,
                        "shell.updater.downloading",
                        percent = pct,
                        speed = speed
                    )
                }
                None => tr.text("window.updater.downloading"),
            }
        };

        if let Some(pct) = percent {
            let tone = if paused || pausing {
                BadgeTone::Warning
            } else {
                BadgeTone::Accent
            };
            ProgressBar::new(f32::from(pct) / 100.0)
                .height(px(6.0))
                .tone(tone)
                .mount(ctx, body);
            ctx.mount_text(
                body,
                caption,
                TextRole::Meta,
                palette.text_secondary,
                LayoutStyle::default(),
            );
        } else {
            let spin_row = ctx.mount_box(
                body,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            Spinner::new(px(16.0)).mount(ctx, spin_row);
            ctx.mount_text(
                spin_row,
                caption,
                TextRole::Meta,
                palette.text_secondary,
                LayoutStyle::default(),
            );
        }

        Separator::horizontal().mount(ctx, modal);

        let footer = mount_footer_row(ctx, modal);
        let cancel_updater = Arc::clone(updater);
        let cancel_open = Rc::clone(&self.open);
        let cancel_events = Rc::clone(&self.events);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                cancel_updater.cancel_download_or_ready();
                if cancel_open.replace(false) {
                    cancel_events.borrow_mut().push(UpdaterDialogEvent::Closed);
                }
            });

        if pausing {
            Button::new(tr.text("window.updater.pausing"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .disabled(true)
                .mount(ctx, footer);
        } else if paused {
            let toggle_updater = Arc::clone(updater);
            Button::new(tr.text("shell.updater.resume"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(ctx, footer, move || {
                    toggle_updater.resume_download();
                });
        } else {
            let toggle_updater = Arc::clone(updater);
            Button::new(tr.text("shell.updater.pause"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, footer, move || {
                    toggle_updater.pause_download();
                });
        }
    }

    fn mount_ready_to_install(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        updater: &Arc<UpdaterController>,
        manifest: &ReleaseManifest,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        self.mount_header(
            ctx,
            modal,
            HeaderSpec {
                title: tr.text("shell.updater.ready_title"),
                version_badge: Some(format_smolstr!("v{}", manifest.version)),
                show_close: false,
                reset_updater_on_close: None,
            },
            tr,
        );

        let body = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            body,
            tr.text("shell.updater.ready_message"),
            TextRole::Body,
            palette.text_primary,
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.mount_text(
            body,
            tr.text("window.updater.restart_hint"),
            TextRole::Meta,
            palette.text_secondary,
            LayoutStyle::default().width_percent(1.0),
        );

        Separator::horizontal().mount(ctx, modal);

        let footer = mount_footer_row(ctx, modal);
        let cancel_updater = Arc::clone(updater);
        let cancel_open = Rc::clone(&self.open);
        let cancel_events = Rc::clone(&self.events);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                cancel_updater.cancel_download_or_ready();
                if cancel_open.replace(false) {
                    cancel_events.borrow_mut().push(UpdaterDialogEvent::Closed);
                }
            });

        let install_updater = Arc::clone(updater);
        Button::new(tr.text("shell.updater.install_now"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                install_updater.install_ready();
            });
    }

    fn mount_installing(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        manifest: &ReleaseManifest,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        self.mount_header(
            ctx,
            modal,
            HeaderSpec {
                title: tr.text("shell.updater.installing"),
                version_badge: Some(format_smolstr!("v{}", manifest.version)),
                show_close: false,
                reset_updater_on_close: None,
            },
            tr,
        );

        let body = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(0.0), px(12.0)))
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        Spinner::new(px(20.0)).mount(ctx, body);

        let texts = ctx.mount_box(
            body,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .gap(px(0.0), px(4.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            texts,
            tr.text("shell.updater.installing"),
            TextRole::Body,
            palette.text_primary,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            texts,
            tr.text("window.updater.restart_hint"),
            TextRole::Meta,
            palette.text_secondary,
            LayoutStyle::default(),
        );
    }

    fn mount_failed(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        updater: &Arc<UpdaterController>,
        manifest: Option<&ReleaseManifest>,
        reason: &SmolStr,
        tr: &Translate,
    ) {
        let version_badge = manifest.map(|m| format_smolstr!("v{}", m.version));
        self.mount_header(
            ctx,
            modal,
            HeaderSpec {
                title: tr.text("error.updater.download"),
                version_badge,
                show_close: true,
                reset_updater_on_close: Some(Arc::clone(updater)),
            },
            tr,
        );

        AlertBanner::new(tr.text("error.updater.download"), AlertTone::Danger)
            .detail(reason.clone())
            .mount(ctx, modal);

        Separator::horizontal().mount(ctx, modal);

        let footer = mount_footer_row(ctx, modal);
        let reset_updater = Arc::clone(updater);
        let close_open = Rc::clone(&self.open);
        let close_events = Rc::clone(&self.events);
        Button::new(tr.text("common.close"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                reset_updater.cancel_download_or_ready();
                if close_open.replace(false) {
                    close_events.borrow_mut().push(UpdaterDialogEvent::Closed);
                }
            });
    }

    fn mount_status_dialog(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        message: SmolStr,
        show_spinner: bool,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        self.mount_header(
            ctx,
            modal,
            HeaderSpec {
                title: tr.text("window.updater.available"),
                version_badge: None,
                show_close: true,
                reset_updater_on_close: None,
            },
            tr,
        );

        let body = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );
        if show_spinner {
            Spinner::new(px(18.0)).mount(ctx, body);
        }
        ctx.mount_text(
            body,
            message,
            TextRole::Body,
            palette.text_primary,
            LayoutStyle::default(),
        );

        Separator::horizontal().mount(ctx, modal);

        let footer = mount_footer_row(ctx, modal);
        let close_open = Rc::clone(&self.open);
        let close_events = Rc::clone(&self.events);
        Button::new(tr.text("common.close"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                if close_open.replace(false) {
                    close_events.borrow_mut().push(UpdaterDialogEvent::Closed);
                }
            });
    }

    fn mount_header(
        &self,
        ctx: &mut UiContext<'_>,
        modal: NodeId,
        spec: HeaderSpec,
        tr: &Translate,
    ) {
        let HeaderSpec {
            title,
            version_badge,
            show_close,
            reset_updater_on_close,
        } = spec;
        let palette = ctx.theme.palette;
        let hdr = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );
        let left = ctx.mount_box(
            hdr,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            left,
            title,
            TextRole::Heading,
            palette.text_primary,
            LayoutStyle::default(),
        );
        if let Some(badge) = version_badge {
            Badge::new(badge).tone(BadgeTone::Accent).mount(ctx, left);
        }
        if show_close {
            let close_open = Rc::clone(&self.open);
            let close_events = Rc::clone(&self.events);
            IconButton::new(IconName::Close, tr.text("common.close"))
                .size(ControlSize::Xs)
                .mount_with(ctx, hdr, move || {
                    if let Some(upd) = &reset_updater_on_close {
                        upd.cancel_download_or_ready();
                    }
                    if close_open.replace(false) {
                        close_events.borrow_mut().push(UpdaterDialogEvent::Closed);
                    }
                });
        }
    }

    fn ensure_host(&mut self, window: &mut Window) -> NodeId {
        if let Some(host) = self.host_node
            && window.tree.is_alive(host)
        {
            return host;
        }
        let parent = self
            .parent_node
            .filter(|&node| window.tree.is_alive(node))
            .unwrap_or_else(|| window.tree.root());
        let host = window
            .tree
            .create_node(
                parent,
                ui_core::tree::NodeKind::Box,
                std::rc::Rc::new(LayoutStyle::default().absolute().inset_all(px(0.0))),
                VisualStyle::default_arc(),
            )
            .expect("updater dialog host node requires live parent");
        if let Ok(rare) = window.tree.rare_mut(host) {
            rare.z_index = SCRIM_Z_INDEX;
            rare.pointer_transparent = true;
        }
        self.host_node = Some(host);
        host
    }
}

fn compute_modal_width(phase: &UpdaterPhase, viewport: LogicalSize) -> f32 {
    let vw = viewport.width.value();
    match phase {
        UpdaterPhase::Available(_) => {
            if vw > 0.0 {
                (vw * 0.92).min(AVAILABLE_MAX_WIDTH)
            } else {
                AVAILABLE_MAX_WIDTH
            }
        }
        _ => {
            if vw > 0.0 {
                (vw * 0.92).min(COMPACT_WIDTH)
            } else {
                COMPACT_WIDTH
            }
        }
    }
}

fn mount_footer_row(ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
    ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .justify_end()
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    )
}
