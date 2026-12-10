use config::{AppConfig, Appearance, DataTimeZone, GlassRestraint, MarketColorScheme, UiDensity};
use i18n::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    controls::{Badge, BadgeTone, Button, ButtonTone, SegmentedControl, SegmentedOption, Switch},
    kit::{Separator, UiContext},
    theme::{ControlSize, TextRole},
};

use super::{
    ActionQueue, SettingsAction, SettingsContext, SettingsEvent, mount_section_card,
    mount_setting_row, push_action,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppearanceAction {
    SetAppearance(Appearance),
    SetMarketColorScheme(MarketColorScheme),
    SetDensity(UiDensity),
    SetGlassRestraint(GlassRestraint),
    ToggleReduceMotion,
    SetLocale(Locale),
    SetTimeZone(i8),
}

struct TimeZonePreset {
    offset: i8,
    label_en: &'static str,
    label_zh: &'static str,
}

const TIME_ZONE_PRESETS: [TimeZonePreset; 5] = [
    TimeZonePreset {
        offset: -5,
        label_en: "UTC-5 (New York)",
        label_zh: "UTC-5 (纽约)",
    },
    TimeZonePreset {
        offset: 0,
        label_en: "UTC+0 (London)",
        label_zh: "UTC+0 (伦敦)",
    },
    TimeZonePreset {
        offset: 1,
        label_en: "UTC+1 (Frankfurt)",
        label_zh: "UTC+1 (法兰克福)",
    },
    TimeZonePreset {
        offset: 8,
        label_en: "UTC+8 (HK/SG)",
        label_zh: "UTC+8 (香港/新加坡)",
    },
    TimeZonePreset {
        offset: 9,
        label_en: "UTC+9 (Tokyo)",
        label_zh: "UTC+9 (东京)",
    },
];

pub fn format_utc_offset(hours: i8) -> SmolStr {
    if hours >= 0 {
        format_smolstr!("UTC+{hours}")
    } else {
        format_smolstr!("UTC{hours}")
    }
}

pub(super) fn apply_action(
    action: AppearanceAction,
    ctx: &SettingsContext<'_>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    let result = match action {
        AppearanceAction::SetAppearance(mode) => ctx.services.config.update(|cfg| {
            cfg.appearance = mode;
            Ok(())
        }),
        AppearanceAction::SetMarketColorScheme(scheme) => ctx.services.config.update(|cfg| {
            cfg.market_color_scheme = scheme;
            Ok(())
        }),
        AppearanceAction::SetDensity(density) => ctx.services.config.update(|cfg| {
            cfg.density = density;
            Ok(())
        }),
        AppearanceAction::SetGlassRestraint(restraint) => ctx.services.config.update(|cfg| {
            cfg.glass_restraint = restraint;
            Ok(())
        }),
        AppearanceAction::ToggleReduceMotion => ctx.services.config.update(|cfg| {
            cfg.reduce_motion = !cfg.reduce_motion;
            Ok(())
        }),
        AppearanceAction::SetLocale(locale) => {
            let saved = ctx.services.config.update(|cfg| {
                cfg.locale = locale;
                Ok(())
            });
            if saved.is_ok() {
                ctx.tr.set_locale(locale);
            }
            saved
        }
        AppearanceAction::SetTimeZone(hours) => ctx.services.config.update(|cfg| {
            cfg.data_time_zone = DataTimeZone::new(hours)?;
            Ok(())
        }),
    };

    match result {
        Ok(_) => {
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        Err(err) => Err(SmolStr::new(err.to_string())),
    }
}

pub(super) fn mount_appearance(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let theme_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.appearance.title")),
        None,
    );

    let mode_slot = mount_setting_row(
        ui,
        theme_card,
        tr.text("settings_ui.appearance.mode"),
        Some(tr.text("settings_ui.appearance.mode_description")),
    );
    let mode_selected = match cfg.appearance {
        Appearance::Light => 0,
        Appearance::Dark => 1,
        Appearance::System => 2,
    };
    let mode_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("light", tr.text("settings_ui.appearance.light")),
            SegmentedOption::new("dark", tr.text("settings_ui.appearance.dark")),
            SegmentedOption::new("system", tr.text("settings_ui.appearance.system")),
        ],
        mode_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, mode_slot, move |idx| {
        let next = match idx {
            0 => Appearance::Light,
            1 => Appearance::Dark,
            _ => Appearance::System,
        };
        push_action(
            &mode_actions,
            SettingsAction::Appearance(AppearanceAction::SetAppearance(next)),
        );
    });

    Separator::horizontal().mount(ui, theme_card);

    let scheme_slot = mount_setting_row(
        ui,
        theme_card,
        tr.text("shell.settings.market_color_scheme"),
        None,
    );
    let scheme_selected = match cfg.market_color_scheme {
        MarketColorScheme::International => 0,
        MarketColorScheme::Asia => 1,
    };
    let scheme_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new(
                "international",
                tr.text("shell.settings.market_color_international"),
            ),
            SegmentedOption::new("asia", tr.text("shell.settings.market_color_asia")),
        ],
        scheme_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, scheme_slot, move |idx| {
        let next = if idx == 0 {
            MarketColorScheme::International
        } else {
            MarketColorScheme::Asia
        };
        push_action(
            &scheme_actions,
            SettingsAction::Appearance(AppearanceAction::SetMarketColorScheme(next)),
        );
    });

    Separator::horizontal().mount(ui, theme_card);

    let density_slot = mount_setting_row(ui, theme_card, tr.text("shell.settings.density"), None);
    let density_selected = match cfg.density {
        UiDensity::Compact => 0,
        UiDensity::Balanced => 1,
        UiDensity::Comfortable => 2,
    };
    let density_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("compact", tr.text("shell.settings.density_compact")),
            SegmentedOption::new("balanced", tr.text("shell.settings.density_balanced")),
            SegmentedOption::new("comfortable", tr.text("shell.settings.density_comfortable")),
        ],
        density_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, density_slot, move |idx| {
        let next = match idx {
            0 => UiDensity::Compact,
            1 => UiDensity::Balanced,
            _ => UiDensity::Comfortable,
        };
        push_action(
            &density_actions,
            SettingsAction::Appearance(AppearanceAction::SetDensity(next)),
        );
    });

    Separator::horizontal().mount(ui, theme_card);

    let glass_slot = mount_setting_row(
        ui,
        theme_card,
        tr.text("shell.settings.glass_restraint"),
        None,
    );
    let glass_selected = match cfg.glass_restraint {
        GlassRestraint::Subtle => 0,
        GlassRestraint::Standard => 1,
        GlassRestraint::Crisp => 2,
    };
    let glass_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("subtle", tr.text("shell.settings.glass_subtle")),
            SegmentedOption::new("standard", tr.text("shell.settings.glass_standard")),
            SegmentedOption::new("crisp", tr.text("shell.settings.glass_crisp")),
        ],
        glass_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, glass_slot, move |idx| {
        let next = match idx {
            0 => GlassRestraint::Subtle,
            1 => GlassRestraint::Standard,
            _ => GlassRestraint::Crisp,
        };
        push_action(
            &glass_actions,
            SettingsAction::Appearance(AppearanceAction::SetGlassRestraint(next)),
        );
    });

    Separator::horizontal().mount(ui, theme_card);

    let motion_slot = mount_setting_row(
        ui,
        theme_card,
        tr.text("shell.settings.reduce_motion"),
        None,
    );
    let motion_actions = actions.clone();
    Switch::new(cfg.reduce_motion).mount_with(ui, motion_slot, move || {
        push_action(
            &motion_actions,
            SettingsAction::Appearance(AppearanceAction::ToggleReduceMotion),
        );
    });

    let lang_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.appearance.language")),
        Some(tr.text("settings_ui.appearance.language_description")),
    );
    let lang_slot = mount_setting_row(
        ui,
        lang_card,
        tr.text("settings_ui.appearance.language"),
        None,
    );
    let lang_selected = match cfg.locale {
        Locale::En => 0,
        Locale::ZhCn => 1,
    };
    let lang_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("en", tr.text("settings_ui.appearance.language_en")),
            SegmentedOption::new("zh-CN", tr.text("settings_ui.appearance.language_zh_cn")),
        ],
        lang_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, lang_slot, move |idx| {
        let next = if idx == 0 { Locale::En } else { Locale::ZhCn };
        push_action(
            &lang_actions,
            SettingsAction::Appearance(AppearanceAction::SetLocale(next)),
        );
    });
}

pub(super) fn mount_time_zone(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let current_hours = cfg.data_time_zone.hours();

    let card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.data_format.time_zone")),
        Some(tr.text("settings_ui.data_format.description")),
    );

    let step_row = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(12.0), px(0.0)),
        VisualStyle::default(),
    );

    let left = ui.mount_box(
        step_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    Badge::new(format_utc_offset(current_hours))
        .tone(BadgeTone::Accent)
        .mount(ui, left);
    ui.mount_text(
        left,
        format_smolstr!(
            "{} .. {}",
            format_utc_offset(DataTimeZone::MIN_HOURS),
            format_utc_offset(DataTimeZone::MAX_HOURS)
        ),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );

    let steppers = ui.mount_box(
        step_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    let dec_actions = actions.clone();
    Button::new("-1h")
        .tone(ButtonTone::Glass)
        .size(ControlSize::Sm)
        .tabular(true)
        .disabled(current_hours <= DataTimeZone::MIN_HOURS)
        .mount_with(ui, steppers, move || {
            let next = current_hours.saturating_sub(1).max(DataTimeZone::MIN_HOURS);
            push_action(
                &dec_actions,
                SettingsAction::Appearance(AppearanceAction::SetTimeZone(next)),
            );
        });
    let inc_actions = actions.clone();
    Button::new("+1h")
        .tone(ButtonTone::Glass)
        .size(ControlSize::Sm)
        .tabular(true)
        .disabled(current_hours >= DataTimeZone::MAX_HOURS)
        .mount_with(ui, steppers, move || {
            let next = current_hours.saturating_add(1).min(DataTimeZone::MAX_HOURS);
            push_action(
                &inc_actions,
                SettingsAction::Appearance(AppearanceAction::SetTimeZone(next)),
            );
        });

    Separator::horizontal().mount(ui, card);

    let presets_row = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .gap(px(6.0), px(6.0)),
        VisualStyle::default(),
    );
    for preset in &TIME_ZONE_PRESETS {
        let label = match tr.locale() {
            Locale::En => SmolStr::new_static(preset.label_en),
            Locale::ZhCn => SmolStr::new_static(preset.label_zh),
        };
        let is_active = current_hours == preset.offset;
        let offset = preset.offset;
        let preset_actions = actions.clone();
        Button::new(label)
            .tone(if is_active {
                ButtonTone::Primary
            } else {
                ButtonTone::Glass
            })
            .size(ControlSize::Sm)
            .active(is_active)
            .mount_with(ui, presets_row, move || {
                push_action(
                    &preset_actions,
                    SettingsAction::Appearance(AppearanceAction::SetTimeZone(offset)),
                );
            });
    }

    Separator::horizontal().mount(ui, card);

    let grid = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(0.0), px(2.0)))
            .gap(px(4.0), px(4.0)),
        VisualStyle::default(),
    );
    for hours in DataTimeZone::MIN_HOURS..=DataTimeZone::MAX_HOURS {
        let is_active = current_hours == hours;
        let cell_actions = actions.clone();
        Button::new(format_utc_offset(hours))
            .tone(if is_active {
                ButtonTone::Primary
            } else {
                ButtonTone::Secondary
            })
            .size(ControlSize::Xs)
            .active(is_active)
            .tabular(true)
            .mount_with(ui, grid, move || {
                push_action(
                    &cell_actions,
                    SettingsAction::Appearance(AppearanceAction::SetTimeZone(hours)),
                );
            });
    }
}
