use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    math::px,
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, Spinner},
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    theme::{ControlSize, TextRole},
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

pub(super) fn mount_about(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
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

    let (status_label, status_tone, show_spinner) = match ctx.updater_phase {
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
    };

    let status_row = ui.mount_box(
        brand_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    if show_spinner {
        Spinner::new(px(14.0)).mount(ui, status_row);
    }
    Badge::new(status_label)
        .tone(status_tone)
        .mount(ui, status_row);

    match ctx.updater_phase {
        UpdaterPhase::Downloading { percent, .. } => {
            let frac = f32::from(percent.unwrap_or(0)) / 100.0;
            ProgressBar::new(frac)
                .height(px(5.0))
                .tone(BadgeTone::Info)
                .mount(ui, card);
        }
        UpdaterPhase::ReadyToInstall { .. } => {
            AlertBanner::new(tr.text("shell.updater.ready_title"), AlertTone::Success)
                .detail(tr.text("shell.updater.ready_message"))
                .mount(ui, card);
        }
        UpdaterPhase::Failed { reason, .. } => {
            AlertBanner::new(tr.text("error.updater.download"), AlertTone::Danger)
                .detail(reason.clone())
                .mount(ui, card);
        }
        _ => {}
    }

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
    Button::new(tr.text("shell.settings.check_updates"))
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
    if has_release_notes {
        let notes_actions = actions.clone();
        Button::new(tr.text("shell.settings.view_release_notes"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Info)
            .mount_with(ui, action_row, move || {
                push_action(
                    &notes_actions,
                    SettingsAction::About(AboutAction::OpenUpdaterDialog),
                );
            });
    }
}
