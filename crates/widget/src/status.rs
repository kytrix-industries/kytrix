use std::rc::Rc;

use market_model::{
    error::{MarketError, VenueLoadState},
    venue::VenueId,
};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, BrandLoader},
    },
    kit::{context::UiContext, icon::IconName, surface::EmptyState},
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};

use crate::services::LanguageState;

pub const ACTION_SELECT_INSTRUMENT: u16 = 1;
pub const ACTION_CONFIGURE_CREDENTIALS: u16 = 2;
pub const ACTION_OPEN_CONNECTION_CENTER: u16 = 3;
pub const ACTION_CONNECT_VENUE_BASE: u16 = 16;

pub const fn action_connect_venue(venue: VenueId) -> u16 {
    ACTION_CONNECT_VENUE_BASE + (venue as u16)
}

pub fn decode_connect_venue(action_id: u16) -> Option<VenueId> {
    let idx = action_id.checked_sub(ACTION_CONNECT_VENUE_BASE)? as usize;
    VenueId::ALL.get(idx).copied()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalizedText {
    Key(SmolStr),
    Literal(SmolStr),
}

impl LocalizedText {
    pub fn key(k: impl Into<SmolStr>) -> Self {
        Self::Key(k.into())
    }

    pub fn literal(s: impl Into<SmolStr>) -> Self {
        Self::Literal(s.into())
    }

    pub fn resolve(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Key(k) => lang.text(k.as_str()),
            Self::Literal(s) => s.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeAction {
    pub id: u16,
    pub label: LocalizedText,
    pub tone: ButtonTone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeSpec {
    pub title: LocalizedText,
    pub description: Option<LocalizedText>,
    pub icon: Option<IconName>,
    pub actions: SmallVec<[NoticeAction; 3]>,
}

impl NoticeSpec {
    pub fn new(title: LocalizedText) -> Self {
        Self {
            title,
            description: None,
            icon: Some(IconName::Info),
            actions: SmallVec::new(),
        }
    }

    pub fn with_description(mut self, description: LocalizedText) -> Self {
        self.description = Some(description);
        self
    }

    pub const fn with_icon(mut self, icon: Option<IconName>) -> Self {
        self.icon = icon;
        self
    }

    pub fn with_action(mut self, id: u16, label: LocalizedText, tone: ButtonTone) -> Self {
        self.actions.push(NoticeAction { id, label, tone });
        self
    }

    pub fn with_primary_action(self, id: u16, label: LocalizedText) -> Self {
        self.with_action(id, label, ButtonTone::Primary)
    }

    pub fn with_secondary_action(self, id: u16, label: LocalizedText) -> Self {
        self.with_action(id, label, ButtonTone::Secondary)
    }
}

fn format_venue_load_error(err: &MarketError, lang: &LanguageState) -> SmolStr {
    let tr = lang.translate();
    match err {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = lang.text(venue.display_name_key());
            tr.try_format(
                "window.market_participants.credentials_required_message",
                &[("market", &market)],
            )
            .unwrap_or_else(|| SmolStr::new(err.to_string()))
        }
        MarketError::UnsupportedCapability { route, capability } => {
            let route_s = format_smolstr!("{}:{}", route.venue.as_str(), route.scope.as_str());
            let cap_s = format_smolstr!("{capability:?}");
            tr.try_format(
                "error.market.unsupported_capability",
                &[("capability", &cap_s), ("route", &route_s)],
            )
            .unwrap_or_else(|| SmolStr::new(err.to_string()))
        }
        MarketError::Network { reason, .. } => tr
            .try_format("error.market.network", &[("cause", reason)])
            .unwrap_or_else(|| reason.clone()),
        MarketError::Protocol { reason } => tr
            .try_format("error.market.protocol", &[("operation", reason)])
            .unwrap_or_else(|| reason.clone()),
        MarketError::InvalidRequest { reason } => tr
            .try_format("error.market.invalid_request", &[("operation", reason)])
            .unwrap_or_else(|| reason.clone()),
        MarketError::Timeout => tr
            .try_text("error.transport.timeout")
            .unwrap_or_else(|| SmolStr::new(err.to_string())),
        MarketError::ServiceClosed => tr
            .try_text("error.market.service_closed")
            .unwrap_or_else(|| SmolStr::new(err.to_string())),
        MarketError::ListingNotFound(_)
        | MarketError::NoOrderBook
        | MarketError::RateLimited
        | MarketError::Cancelled => SmolStr::new(err.to_string()),
    }
}

pub fn venue_waiting_notice(
    venue: VenueId,
    state: &VenueLoadState,
    needs_credentials: bool,
    lang: &LanguageState,
    switch_action: Option<(u16, LocalizedText)>,
) -> NoticeSpec {
    let tr = lang.translate();
    let venue_name = lang.text(venue.display_name_key());
    let mut notice = match state {
        VenueLoadState::Loading => {
            let title = tr.format("shell.selector.connecting_venue", &[("venue", &venue_name)]);
            NoticeSpec::new(LocalizedText::literal(title)).with_icon(Some(IconName::Plug))
        }
        VenueLoadState::Unloaded if needs_credentials => {
            let title = tr.format(
                "window.market_participants.credentials_required_title",
                &[("market", &venue_name)],
            );
            let desc = tr.format("shell.selector.credentials_hint", &[("venue", &venue_name)]);
            NoticeSpec::new(LocalizedText::literal(title))
                .with_description(LocalizedText::literal(desc))
                .with_icon(Some(IconName::Lock))
                .with_primary_action(
                    ACTION_CONFIGURE_CREDENTIALS,
                    LocalizedText::key("shell.connection_center.configure_credentials"),
                )
        }
        VenueLoadState::Failed(err)
            if matches!(err, MarketError::CredentialsRequired(_)) || needs_credentials =>
        {
            let title = tr.format(
                "window.market_participants.credentials_required_title",
                &[("market", &venue_name)],
            );
            let desc = tr.format("shell.selector.credentials_hint", &[("venue", &venue_name)]);
            NoticeSpec::new(LocalizedText::literal(title))
                .with_description(LocalizedText::literal(desc))
                .with_icon(Some(IconName::Lock))
                .with_primary_action(
                    ACTION_CONFIGURE_CREDENTIALS,
                    LocalizedText::key("shell.connection_center.configure_credentials"),
                )
        }
        VenueLoadState::Failed(err) => {
            let title = tr.format(
                "window.market_participants.failed",
                &[("market", &venue_name)],
            );
            let desc = format_venue_load_error(err, lang);
            NoticeSpec::new(LocalizedText::literal(title))
                .with_description(LocalizedText::literal(desc))
                .with_icon(Some(IconName::AlertTriangle))
                .with_primary_action(
                    action_connect_venue(venue),
                    LocalizedText::key("common.retry"),
                )
        }
        VenueLoadState::Unloaded | VenueLoadState::Loaded => {
            let title = tr.format(
                "widget.common.venue_disconnected_title",
                &[("venue", &venue_name)],
            );
            let desc = tr.format(
                "widget.common.venue_disconnected_desc",
                &[("venue", &venue_name)],
            );
            let connect_label = tr.format("widget.common.connect_venue", &[("venue", &venue_name)]);
            NoticeSpec::new(LocalizedText::literal(title))
                .with_description(LocalizedText::literal(desc))
                .with_icon(Some(IconName::WifiSlash))
                .with_primary_action(
                    action_connect_venue(venue),
                    LocalizedText::literal(connect_label),
                )
        }
    };
    if let Some((id, label)) = switch_action {
        notice = notice.with_secondary_action(id, label);
    }
    notice
}

pub fn no_venue_connected_notice(_lang: &LanguageState) -> NoticeSpec {
    NoticeSpec::new(LocalizedText::key("widget.common.no_venue_connected_title"))
        .with_description(LocalizedText::key("widget.common.no_venue_connected_desc"))
        .with_icon(Some(IconName::WifiSlash))
        .with_primary_action(
            ACTION_OPEN_CONNECTION_CENTER,
            LocalizedText::key("widget.common.open_connections"),
        )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureSpec {
    pub code: SmolStr,
    pub message: LocalizedText,
    pub retry_label: Option<LocalizedText>,
    pub retry_enabled: bool,
}

impl FailureSpec {
    pub fn new(code: impl Into<SmolStr>, message: LocalizedText) -> Self {
        Self {
            code: code.into(),
            message,
            retry_label: Some(LocalizedText::key("common.retry")),
            retry_enabled: true,
        }
    }

    pub const fn retry_enabled(mut self, enabled: bool) -> Self {
        self.retry_enabled = enabled;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WidgetStatusState {
    #[default]
    Ready,
    Connecting,
    Loading,
    Waiting(NoticeSpec),
    Failed(FailureSpec),
}

impl WidgetStatusState {
    pub const fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    pub fn failure(&self) -> Option<&FailureSpec> {
        match self {
            Self::Failed(spec) => Some(spec),
            _ => None,
        }
    }
}

pub type RetryHandler = Rc<dyn Fn()>;
pub type SurfaceActionHandler = Rc<dyn Fn(u16)>;

pub struct WidgetSurface {
    root: NodeId,
    banner_slot: NodeId,
    content_slot: NodeId,
    overlay_slot: NodeId,
    state: WidgetStatusState,
    has_content: bool,
    retry_handler: Option<RetryHandler>,
    action_handler: Option<SurfaceActionHandler>,
}

impl WidgetSurface {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let banner_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .display_none(),
            VisualStyle::default(),
        );
        let body_stack = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let content_slot = ctx.mount_box(
            body_stack,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0)),
            VisualStyle::default(),
        );
        let overlay_slot = ctx.mount_box(
            body_stack,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .justify_center()
                .display_none(),
            VisualStyle::default(),
        );
        Self {
            root,
            banner_slot,
            content_slot,
            overlay_slot,
            state: WidgetStatusState::Ready,
            has_content: true,
            retry_handler: None,
            action_handler: None,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn content_slot(&self) -> NodeId {
        self.content_slot
    }

    pub const fn state(&self) -> &WidgetStatusState {
        &self.state
    }

    pub const fn has_content(&self) -> bool {
        self.has_content
    }

    pub fn set_retry_handler(&mut self, handler: Option<RetryHandler>) {
        self.retry_handler = handler;
    }

    pub fn set_action_handler(&mut self, handler: Option<SurfaceActionHandler>) {
        self.action_handler = handler;
    }

    pub fn update(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        state: WidgetStatusState,
        has_content: bool,
    ) {
        if self.state == state && self.has_content == has_content {
            return;
        }
        self.state = state;
        self.has_content = has_content;
        self.reconcile(ctx, lang);
    }

    pub fn refresh_presentation(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        self.reconcile(ctx, lang);
    }

    fn reconcile(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        clear_children(ctx, self.banner_slot);
        clear_children(ctx, self.overlay_slot);

        let show_banner = self.has_content && self.state.is_failed();
        let show_overlay = !self.has_content;

        let banner_layout = if show_banner {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(6.0), px(4.0)))
        } else {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .display_none()
        };
        ctx.set_layout_style(self.banner_slot, banner_layout);

        if let Some(failure) = self.state.failure().filter(|_| show_banner) {
            let banner = AlertBanner::new(failure.message.resolve(lang), AlertTone::Danger)
                .mount(ctx, self.banner_slot)
                .root();
            if let Some(label) = &failure.retry_label {
                let retry = self.retry_handler.clone();
                Button::new(label.resolve(lang))
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .disabled(!failure.retry_enabled)
                    .mount_with(ctx, banner, move || {
                        if let Some(cb) = &retry {
                            cb();
                        }
                    });
            }
        }

        let content_layout = if self.has_content {
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
        } else {
            LayoutStyle::default().column().fill().display_none()
        };
        ctx.set_layout_style(self.content_slot, content_layout);

        let overlay_layout = if show_overlay {
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .justify_center()
                .gap(px(8.0), px(8.0))
                .padding(LogicalEdges::all(px(16.0)))
        } else {
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .display_none()
        };
        ctx.set_layout_style(self.overlay_slot, overlay_layout);

        if show_overlay {
            match &self.state {
                WidgetStatusState::Connecting => {
                    BrandLoader::new(px(36.0)).mount(ctx, self.overlay_slot);
                    ctx.mount_text(
                        self.overlay_slot,
                        lang.text("common.connecting"),
                        TextRole::Meta,
                        ctx.theme.palette.text_muted,
                        LayoutStyle::default(),
                    );
                }
                WidgetStatusState::Loading | WidgetStatusState::Ready => {
                    BrandLoader::new(px(36.0)).mount(ctx, self.overlay_slot);
                }
                WidgetStatusState::Waiting(notice) => {
                    let mut empty = EmptyState::new(notice.title.resolve(lang)).icon(notice.icon);
                    if let Some(desc) = &notice.description {
                        empty = empty.description(desc.resolve(lang));
                    }
                    let empty_box = empty.mount(ctx, self.overlay_slot);
                    if !notice.actions.is_empty() {
                        let sp = ctx.theme.spacing;
                        let actions_row = ctx.mount_box(
                            empty_box,
                            LayoutStyle::default()
                                .row()
                                .wrap()
                                .width_percent(1.0)
                                .align_center()
                                .justify_center()
                                .gap(sp.sm, sp.xs),
                            VisualStyle::default(),
                        );
                        for action in &notice.actions {
                            let handler = self.action_handler.clone();
                            let action_id = action.id;
                            Button::new(action.label.resolve(lang))
                                .tone(action.tone)
                                .size(ControlSize::Sm)
                                .mount_with(ctx, actions_row, move || {
                                    if let Some(cb) = &handler {
                                        cb(action_id);
                                    }
                                });
                        }
                    }
                }
                WidgetStatusState::Failed(failure) => {
                    let empty_box = EmptyState::new(failure.message.resolve(lang))
                        .icon(Some(IconName::AlertTriangle))
                        .mount(ctx, self.overlay_slot);
                    if let Some(label) = &failure.retry_label {
                        let retry = self.retry_handler.clone();
                        Button::new(label.resolve(lang))
                            .tone(ButtonTone::Default)
                            .size(ControlSize::Sm)
                            .disabled(!failure.retry_enabled)
                            .mount_with(ctx, empty_box, move || {
                                if let Some(cb) = &retry {
                                    cb();
                                }
                            });
                    }
                }
            }
        }
        ctx.window.mark_scene_dirty();
    }
}

pub fn clear_children(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
}
