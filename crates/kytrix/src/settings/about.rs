use std::{rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    math::px,
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, ProgressBar,
            ProgressBarHandle, Spinner,
        },
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    theme::{ControlSize, TextRole, Theme},
};

use super::{
    ActionQueue, SettingsAction, SettingsContext, SettingsEvent, mount_section_card, push_action,
};
use crate::updater::UpdaterPhase;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AboutAction {
    CheckUpdates,
    OpenUpdaterDialog,
}

pub(super) fn apply_action(
    action: AboutAction,
    ctx: &SettingsContext<'_>,
    events: &mut Vec<SettingsEvent>,
) {
    match action {
        AboutAction::CheckUpdates => {
            ctx.services.updater.check_now();
        }
        AboutAction::OpenUpdaterDialog => {
            events.push(SettingsEvent::OpenUpdaterDialog);
        }
    }
}

fn phase_status(
    phase: &UpdaterPhase,
    pkg_version: &str,
    tr: &i18n::Translate,
) -> (SmolStr, BadgeTone, bool) {
    match phase {
        UpdaterPhase::Idle => (format_smolstr!("v{pkg_version}"), BadgeTone::Neutral, false),
        UpdaterPhase::Checking => (
            tr.text("shell.settings.checking_updates"),
            BadgeTone::Info,
            true,
        ),
        UpdaterPhase::UpToDate => (tr.text("shell.settings.up_to_date"), BadgeTone::Up, false),
        UpdaterPhase::Available(manifest) => {
            let ver = manifest.version.to_string();
            (
                tr.format("shell.settings.update_available", &[("version", &ver)]),
                BadgeTone::Accent,
                false,
            )
        }
        UpdaterPhase::Downloading {
            percent,
            speed_mb_s,
            paused,
            pausing,
            ..
        } => {
            let pct = percent.unwrap_or(0);
            let label = if *pausing {
                tr.text("window.updater.pausing")
            } else if *paused {
                tr.format("shell.updater.paused", &[("percent", &pct)])
            } else {
                let speed = format_smolstr!("{speed_mb_s:.1} MB/s");
                tr.format(
                    "shell.updater.downloading",
                    &[("percent", &pct), ("speed", &speed)],
                )
            };
            (
                label,
                if *paused {
                    BadgeTone::Warning
                } else {
                    BadgeTone::Info
                },
                !*paused,
            )
        }
        UpdaterPhase::ReadyToInstall { manifest, .. } => (
            format_smolstr!(
                "{} v{}",
                tr.text("shell.updater.ready_title"),
                manifest.version
            ),
            BadgeTone::Up,
            false,
        ),
        UpdaterPhase::Installing(_) => (tr.text("shell.updater.installing"), BadgeTone::Info, true),
        UpdaterPhase::Failed { .. } => {
            (tr.text("error.updater.download"), BadgeTone::Danger, false)
        }
    }
}

pub(super) struct AboutView {
    spinner_node: NodeId,
    status_badge: BadgeHandle,
    progress_wrap: NodeId,
    progress_bar: ProgressBarHandle,
    banner_wrap: NodeId,
    alert_banner: AlertBannerHandle,
    check_btn: NodeId,
    notes_wrap: NodeId,
    last_phase: UpdaterPhase,
}

impl AboutView {
    pub(super) const fn spinner_node(&self) -> NodeId {
        self.spinner_node
    }

    pub(super) fn sync(&mut self, window: &mut Window, ctx: &SettingsContext<'_>, theme: &Theme) {
        if self.last_phase == *ctx.updater_phase {
            return;
        }
        self.last_phase = ctx.updater_phase.clone();
        let tr = ctx.tr;
        let pkg_version = env!("CARGO_PKG_VERSION");
        let (status_label, status_tone, show_spinner) =
            phase_status(ctx.updater_phase, pkg_version, tr);

        let spin_lay = if show_spinner {
            LayoutStyle::default()
                .size(px(14.0), px(14.0))
                .flex_shrink(0.0)
        } else {
            LayoutStyle::default()
                .size(px(14.0), px(14.0))
                .flex_shrink(0.0)
                .display_none()
        };
        let _ = window
            .tree
            .set_layout_style(self.spinner_node, Rc::new(spin_lay));

        self.status_badge
            .set_content(window, status_label, status_tone, theme);

        let prog_lay = if let UpdaterPhase::Downloading { percent, .. } = ctx.updater_phase {
            let frac = f32::from(percent.unwrap_or(0)) / 100.0;
            self.progress_bar.set_value(window, frac);
            LayoutStyle::default().column().width_percent(1.0)
        } else {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .display_none()
        };
        let _ = window
            .tree
            .set_layout_style(self.progress_wrap, Rc::new(prog_lay));

        let banner_lay = match ctx.updater_phase {
            UpdaterPhase::ReadyToInstall { .. } => {
                self.alert_banner.set_content(
                    window,
                    AlertTone::Success,
                    tr.text("shell.updater.ready_title"),
                    Some(tr.text("shell.updater.ready_message")),
                    theme,
                );
                LayoutStyle::default().column().width_percent(1.0)
            }
            UpdaterPhase::Failed { reason, .. } => {
                self.alert_banner.set_content(
                    window,
                    AlertTone::Danger,
                    tr.text("error.updater.download"),
                    Some(reason.clone()),
                    theme,
                );
                LayoutStyle::default().column().width_percent(1.0)
            }
            _ => LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .display_none(),
        };
        let _ = window
            .tree
            .set_layout_style(self.banner_wrap, Rc::new(banner_lay));

        let check_busy = matches!(
            ctx.updater_phase,
            UpdaterPhase::Checking | UpdaterPhase::Downloading { .. } | UpdaterPhase::Installing(_)
        );
        if let Some(vis) = window.tree.visual_style(self.check_btn).cloned() {
            let mut next_vis = (*vis).clone();
            next_vis.opacity = if check_busy { 0.50 } else { 1.0 };
            let _ = window
                .tree
                .set_visual_style(self.check_btn, Arc::new(next_vis));
        }
        let _ = window.tree.merge_inherited_patch(
            self.check_btn,
            InheritedPatch {
                enabled: InheritValue::Value(!check_busy),
                pointer_events: InheritValue::Value(!check_busy),
                cursor: InheritValue::Value(if check_busy {
                    Cursor::NotAllowed
                } else {
                    Cursor::Pointer
                }),
                ..Default::default()
            },
        );

        let has_release_notes = matches!(
            ctx.updater_phase,
            UpdaterPhase::Available(_)
                | UpdaterPhase::Downloading { .. }
                | UpdaterPhase::ReadyToInstall { .. }
        );
        let notes_lay = if has_release_notes {
            LayoutStyle::default()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window
            .tree
            .set_layout_style(self.notes_wrap, Rc::new(notes_lay));
    }
}

pub(super) fn mount_about(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> AboutView {
    let tr = ctx.tr;
    let card = mount_section_card(ui, parent, None, None);

    let brand_row = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(12.0), px(0.0)),
        VisualStyle::default(),
    );

    let brand_col = ui.mount_box(
        brand_row,
        LayoutStyle::default().column().gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        brand_col,
        SmolStr::new_static("Kytrix"),
        TextRole::Heading,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    let pkg_version = env!("CARGO_PKG_VERSION");
    let running_version = ctx.updater.current_version();
    let version_text = if running_version.to_string() == pkg_version {
        format_smolstr!("{} v{pkg_version}", tr.text("settings_ui.about.version"))
    } else {
        format_smolstr!(
            "{} v{pkg_version} ({running_version})",
            tr.text("settings_ui.about.version")
        )
    };
    ui.mount_text(
        brand_col,
        version_text,
        TextRole::Code,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );

    let (status_label, status_tone, show_spinner) =
        phase_status(ctx.updater_phase, pkg_version, tr);

    let status_row = ui.mount_box(
        brand_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    let spinner_node = Spinner::new(px(14.0)).mount(ui, status_row);
    if !show_spinner {
        let _ = ui.window.tree.set_layout_style(
            spinner_node,
            Rc::new(
                LayoutStyle::default()
                    .size(px(14.0), px(14.0))
                    .flex_shrink(0.0)
                    .display_none(),
            ),
        );
    }
    let status_badge = Badge::new(status_label)
        .tone(status_tone)
        .mount(ui, status_row);

    let (prog_vis, prog_val) = match ctx.updater_phase {
        UpdaterPhase::Downloading { percent, .. } => {
            (true, f32::from(percent.unwrap_or(0)) / 100.0)
        }
        _ => (false, 0.0),
    };
    let progress_wrap = ui.mount_box(
        card,
        if prog_vis {
            LayoutStyle::default().column().width_percent(1.0)
        } else {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .display_none()
        },
        VisualStyle::default(),
    );
    let progress_bar = ProgressBar::new(prog_val)
        .height(px(5.0))
        .tone(BadgeTone::Info)
        .mount(ui, progress_wrap);

    let (banner_vis, b_tone, b_title, b_detail) = match ctx.updater_phase {
        UpdaterPhase::ReadyToInstall { .. } => (
            true,
            AlertTone::Success,
            tr.text("shell.updater.ready_title"),
            Some(tr.text("shell.updater.ready_message")),
        ),
        UpdaterPhase::Failed { reason, .. } => (
            true,
            AlertTone::Danger,
            tr.text("error.updater.download"),
            Some(reason.clone()),
        ),
        _ => (false, AlertTone::Info, SmolStr::new_static(""), None),
    };
    let banner_wrap = ui.mount_box(
        card,
        if banner_vis {
            LayoutStyle::default().column().width_percent(1.0)
        } else {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .display_none()
        },
        VisualStyle::default(),
    );
    let mut b_builder = AlertBanner::new(b_title, b_tone);
    if let Some(d) = b_detail {
        b_builder = b_builder.detail(d);
    }
    let alert_banner = b_builder.mount(ui, banner_wrap);

    Separator::horizontal().mount(ui, card);

    let action_row = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );

    let check_busy = matches!(
        ctx.updater_phase,
        UpdaterPhase::Checking | UpdaterPhase::Downloading { .. } | UpdaterPhase::Installing(_)
    );
    let check_actions = actions.clone();
    let check_btn = Button::new(tr.text("shell.settings.check_updates"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .leading_icon(IconName::Refresh)
        .disabled(check_busy)
        .mount_with(ui, action_row, move || {
            push_action(
                &check_actions,
                SettingsAction::About(AboutAction::CheckUpdates),
            );
        });

    let has_release_notes = matches!(
        ctx.updater_phase,
        UpdaterPhase::Available(_)
            | UpdaterPhase::Downloading { .. }
            | UpdaterPhase::ReadyToInstall { .. }
    );
    let notes_wrap = ui.mount_box(
        action_row,
        if has_release_notes {
            LayoutStyle::default()
        } else {
            LayoutStyle::default().display_none()
        },
        VisualStyle::default(),
    );
    let notes_actions = actions.clone();
    Button::new(tr.text("shell.settings.view_release_notes"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Sm)
        .leading_icon(IconName::Info)
        .mount_with(ui, notes_wrap, move || {
            push_action(
                &notes_actions,
                SettingsAction::About(AboutAction::OpenUpdaterDialog),
            );
        });

    AboutView {
        spinner_node,
        status_badge,
        progress_wrap,
        progress_bar,
        banner_wrap,
        alert_banner,
        check_btn,
        notes_wrap,
        last_phase: ctx.updater_phase.clone(),
    }
}
