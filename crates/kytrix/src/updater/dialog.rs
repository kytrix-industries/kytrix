use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::download::ReleaseManifest;
use download::release::DEFAULT_RELEASES_PAGE_URL;
use i18n::{locale::Locale, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonTone},
        feedback::{
            AlertBanner, AlertTone, BadgeTone, BrandLoader, ProgressBar, ProgressBarHandle, Spinner,
        },
        markdown::MarkdownView,
        navigation::ScrollArea,
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};

use crate::updater::controller::{UpdaterController, UpdaterPhase};

const AVAILABLE_MAX_WIDTH: f32 = 960.0;
const COMPACT_WIDTH: f32 = 640.0;
const NOTES_MAX_HEIGHT: f32 = 480.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdaterDialogEvent {
    OpenReleasePage(SmolStr),
    Closed,
}

struct DownloadingViewSpec {
    percent: Option<u8>,
    speed_mb_s: f64,
    paused: bool,
    pausing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadProgressKind {
    Indeterminate,
    Determinate { paused_or_pausing: bool },
}

struct ActiveDownloadUi {
    kind: DownloadProgressKind,
    caption_node: NodeId,
    progress_bar: Option<ProgressBarHandle>,
}

#[derive(Clone, PartialEq)]
struct UpdaterSignature {
    theme: ThemeConfig,
    locale: Locale,
    viewport: LogicalSize,
    phase: UpdaterPhase,
}

type EventQueue = Rc<RefCell<Vec<UpdaterDialogEvent>>>;

pub struct UpdaterDialog {
    mounted_modal: Option<ModalHandle>,
    download_ui: Option<ActiveDownloadUi>,
    last_sig: Option<UpdaterSignature>,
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
            mounted_modal: None,
            download_ui: None,
            last_sig: None,
            open: Rc::new(Cell::new(false)),
            non_cancellable: false,
            events: Rc::new(RefCell::new(Vec::with_capacity(4))),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn mounted_modal(&self) -> Option<NodeId> {
        self.mounted_modal.as_ref().map(ModalHandle::panel)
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
        self.non_cancellable = matches!(
            phase,
            UpdaterPhase::Installing(_)
                | UpdaterPhase::Downloading { .. }
                | UpdaterPhase::ReadyToInstall { .. }
        );

        if !self.open.get() {
            if let Some(handle) = self.mounted_modal.take() {
                let _ = handle.dismiss(window);
            }
            self.download_ui = None;
            self.last_sig = None;
            return;
        }

        let next_sig = UpdaterSignature {
            theme: theme.config,
            locale: tr.locale(),
            viewport,
            phase: phase.clone(),
        };
        if self
            .mounted_modal
            .as_ref()
            .is_some_and(|h| window.is_alive(h.panel()))
            && self.last_sig.as_ref() == Some(&next_sig)
        {
            return;
        }

        if let UpdaterPhase::Downloading {
            percent,
            speed_mb_s,
            paused,
            pausing,
            ..
        } = phase
        {
            let desired_kind = if percent.is_some() {
                DownloadProgressKind::Determinate {
                    paused_or_pausing: *paused || *pausing,
                }
            } else {
                DownloadProgressKind::Indeterminate
            };
            if let Some(modal_handle) = self.mounted_modal
                && window.is_alive(modal_handle.panel())
                && self.last_sig.as_ref().is_some_and(|s| {
                    s.theme == next_sig.theme
                        && s.locale == next_sig.locale
                        && s.viewport == next_sig.viewport
                })
                && let Some(dl_ui) = &mut self.download_ui
                && dl_ui.kind == desired_kind
                && window.is_alive(dl_ui.caption_node)
            {
                let caption = format_download_caption(*percent, *speed_mb_s, *paused, *pausing, tr);
                let _ = window.set_text(dl_ui.caption_node, caption);
                if let (Some(bar), Some(pct)) = (&mut dl_ui.progress_bar, *percent) {
                    let _ = bar.set_value(window, f32::from(pct) / 100.0);
                }
                self.last_sig = Some(next_sig);
                return;
            }
        }

        let is_entering = self.mounted_modal.is_none();
        if let Some(prev) = self.mounted_modal.take() {
            let _ = window.close_overlay_immediately(prev.id());
        }
        self.download_ui = None;

        let modal_w = compute_modal_width(phase, viewport);
        let preset = match phase {
            UpdaterPhase::Available(_) => ModalPreset::SplitPicker,
            _ => ModalPreset::Form,
        };
        let dismissible = !self.non_cancellable;
        let show_footer = !matches!(phase, UpdaterPhase::Installing(_));
        let (title, version_badge) = header_meta(phase, tr);

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let open_flag = Rc::clone(&self.open);
        let events = Rc::clone(&self.events);
        let reset_on_failed = matches!(phase, UpdaterPhase::Failed { .. });
        let updater_ref = Arc::clone(updater);
        let mut shell = ModalShell::new(title)
            .preset(preset)
            .width(px(modal_w))
            .dismissible(dismissible)
            .show_close_button(dismissible)
            .show_footer(show_footer)
            .animate_enter(is_entering);
        if let Some(ver) = version_badge {
            shell = shell.subtitle(ver);
        }
        let modal_handle = shell.mount(
            &mut ctx,
            Some(Box::new(move |_, _| {
                if reset_on_failed {
                    updater_ref.cancel_download_or_ready();
                }
                if open_flag.replace(false) {
                    events.borrow_mut().push(UpdaterDialogEvent::Closed);
                }
            })),
        );

        let body = modal_handle.body();
        let footer = modal_handle.footer();

        match phase {
            UpdaterPhase::Available(manifest) => {
                self.mount_available(
                    &mut ctx,
                    body,
                    footer.expect("available updater dialog has footer"),
                    updater,
                    manifest,
                    viewport,
                    tr,
                );
            }
            UpdaterPhase::Downloading {
                percent,
                speed_mb_s,
                paused,
                pausing,
                ..
            } => {
                self.download_ui = Some(self.mount_downloading(
                    &mut ctx,
                    body,
                    footer.expect("downloading updater dialog has footer"),
                    updater,
                    DownloadingViewSpec {
                        percent: *percent,
                        speed_mb_s: *speed_mb_s,
                        paused: *paused,
                        pausing: *pausing,
                    },
                    tr,
                ));
            }
            UpdaterPhase::ReadyToInstall { .. } => {
                self.mount_ready_to_install(
                    &mut ctx,
                    body,
                    footer.expect("ready updater dialog has footer"),
                    updater,
                    tr,
                );
            }
            UpdaterPhase::Installing(_) => {
                self.mount_installing(&mut ctx, body, tr);
            }
            UpdaterPhase::Failed { reason, .. } => {
                self.mount_failed(
                    &mut ctx,
                    body,
                    footer.expect("failed updater dialog has footer"),
                    updater,
                    reason,
                    tr,
                );
            }
            UpdaterPhase::Checking => {
                self.mount_status_dialog(
                    &mut ctx,
                    body,
                    footer.expect("status updater dialog has footer"),
                    tr.text("shell.settings.checking_updates"),
                    true,
                    tr,
                );
            }
            UpdaterPhase::UpToDate => {
                self.mount_status_dialog(
                    &mut ctx,
                    body,
                    footer.expect("status updater dialog has footer"),
                    tr.text("shell.settings.up_to_date"),
                    false,
                    tr,
                );
            }
            UpdaterPhase::Idle => {
                self.mount_status_dialog(
                    &mut ctx,
                    body,
                    footer.expect("status updater dialog has footer"),
                    tr.text("window.updater.available"),
                    false,
                    tr,
                );
            }
        }

        self.mounted_modal = Some(modal_handle);
        self.last_sig = Some(next_sig);
    }

    #[allow(clippy::too_many_arguments)]
    fn mount_available(
        &self,
        ctx: &mut UiContext<'_>,
        body: NodeId,
        footer: NodeId,
        updater: &Arc<UpdaterController>,
        manifest: &ReleaseManifest,
        viewport: LogicalSize,
        tr: &Translate,
    ) {
        let sp = ctx.theme.spacing;
        let notes_h = if viewport.height.value() > 0.0 {
            (viewport.height.value() * 0.60).clamp(180.0, NOTES_MAX_HEIGHT)
        } else {
            NOTES_MAX_HEIGHT
        };

        let notes_frame = ctx.mount_surface(
            body,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(notes_h))
                .padding(LogicalEdges::all(sp.md))
                .overflow_hidden(),
        );
        let scroll_vp = ScrollArea::new()
            .layout(LayoutStyle::default().column().fill())
            .axes(ScrollAxes::Vertical)
            .mount(ctx, notes_frame)
            .viewport();

        let notes_content = ctx.mount_box(
            scroll_vp,
            LayoutStyle::default().column().width_percent(1.0),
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
            .mount(ctx, body);
        }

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
        body: NodeId,
        footer: NodeId,
        updater: &Arc<UpdaterController>,
        spec: DownloadingViewSpec,
        tr: &Translate,
    ) -> ActiveDownloadUi {
        let DownloadingViewSpec {
            percent,
            speed_mb_s,
            paused,
            pausing,
        } = spec;
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;

        let caption = format_download_caption(percent, speed_mb_s, paused, pausing, tr);

        let download_ui = if let Some(pct) = percent {
            let tone = if paused || pausing {
                BadgeTone::Warning
            } else {
                BadgeTone::Accent
            };
            let bar = ProgressBar::new(f32::from(pct) / 100.0)
                .height(px(6.0))
                .tone(tone)
                .mount(ctx, body);
            let caption_node = ctx.mount_text(
                body,
                caption,
                TextRole::Meta,
                palette.text_secondary,
                LayoutStyle::default(),
            );
            ActiveDownloadUi {
                kind: DownloadProgressKind::Determinate {
                    paused_or_pausing: paused || pausing,
                },
                caption_node,
                progress_bar: Some(bar),
            }
        } else {
            let spin_row = ctx.mount_box(
                body,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(sp.sm, px(0.0)),
                VisualStyle::default(),
            );
            Spinner::new(px(16.0)).mount(ctx, spin_row);
            let caption_node = ctx.mount_text(
                spin_row,
                caption,
                TextRole::Meta,
                palette.text_secondary,
                LayoutStyle::default(),
            );
            ActiveDownloadUi {
                kind: DownloadProgressKind::Indeterminate,
                caption_node,
                progress_bar: None,
            }
        };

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

        download_ui
    }

    fn mount_ready_to_install(
        &self,
        ctx: &mut UiContext<'_>,
        body: NodeId,
        footer: NodeId,
        updater: &Arc<UpdaterController>,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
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

    fn mount_installing(&self, ctx: &mut UiContext<'_>, body: NodeId, tr: &Translate) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(0.0), sp.md))
                .align_center()
                .gap(sp.md, px(0.0)),
            VisualStyle::default(),
        );
        BrandLoader::new(px(24.0)).mount(ctx, row);

        let texts = ctx.mount_box(
            row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .gap(px(0.0), sp.xs),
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
        body: NodeId,
        footer: NodeId,
        updater: &Arc<UpdaterController>,
        reason: &SmolStr,
        tr: &Translate,
    ) {
        AlertBanner::new(tr.text("error.updater.download"), AlertTone::Danger)
            .detail(reason.clone())
            .mount(ctx, body);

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
        body: NodeId,
        footer: NodeId,
        message: SmolStr,
        show_spinner: bool,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        if show_spinner {
            BrandLoader::new(px(24.0)).mount(ctx, row);
        }
        ctx.mount_text(
            row,
            message,
            TextRole::Body,
            palette.text_primary,
            LayoutStyle::default(),
        );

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
}

fn header_meta(phase: &UpdaterPhase, tr: &Translate) -> (SmolStr, Option<SmolStr>) {
    match phase {
        UpdaterPhase::Available(m)
        | UpdaterPhase::Downloading { manifest: m, .. }
        | UpdaterPhase::ReadyToInstall { manifest: m, .. }
        | UpdaterPhase::Installing(m) => {
            let title = match phase {
                UpdaterPhase::ReadyToInstall { .. } => tr.text("shell.updater.ready_title"),
                UpdaterPhase::Installing(_) => tr.text("shell.updater.installing"),
                _ => tr.text("window.updater.available"),
            };
            (title, Some(format_smolstr!("v{}", m.version)))
        }
        UpdaterPhase::Failed { manifest, .. } => (
            tr.text("error.updater.download"),
            manifest.as_ref().map(|m| format_smolstr!("v{}", m.version)),
        ),
        UpdaterPhase::Checking | UpdaterPhase::UpToDate | UpdaterPhase::Idle => {
            (tr.text("window.updater.available"), None)
        }
    }
}

fn format_download_caption(
    percent: Option<u8>,
    speed_mb_s: f64,
    paused: bool,
    pausing: bool,
    tr: &Translate,
) -> SmolStr {
    if pausing {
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
    }
}

fn compute_modal_width(phase: &UpdaterPhase, viewport: LogicalSize) -> f32 {
    let vw = viewport.width.value();
    match phase {
        UpdaterPhase::Available(_) => {
            if vw > 0.0 {
                (vw * 0.92).clamp(760.0, AVAILABLE_MAX_WIDTH)
            } else {
                AVAILABLE_MAX_WIDTH
            }
        }
        _ => {
            if vw > 0.0 {
                (vw * 0.92).clamp(520.0, COMPACT_WIDTH)
            } else {
                COMPACT_WIDTH
            }
        }
    }
}
