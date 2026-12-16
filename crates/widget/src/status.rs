use std::rc::Rc;

use smol_str::SmolStr;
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
pub struct NoticeSpec {
    pub title: LocalizedText,
    pub description: Option<LocalizedText>,
    pub icon: Option<IconName>,
    pub action_label: Option<LocalizedText>,
}

impl NoticeSpec {
    pub fn new(title: LocalizedText) -> Self {
        Self {
            title,
            description: None,
            icon: Some(IconName::Info),
            action_label: None,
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

    pub fn with_action(mut self, label: LocalizedText) -> Self {
        self.action_label = Some(label);
        self
    }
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

pub struct WidgetSurface {
    root: NodeId,
    banner_slot: NodeId,
    content_slot: NodeId,
    overlay_slot: NodeId,
    state: WidgetStatusState,
    has_content: bool,
    retry_handler: Option<RetryHandler>,
    action_handler: Option<RetryHandler>,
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

    pub fn set_action_handler(&mut self, handler: Option<RetryHandler>) {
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
                    if let Some(label) = &notice.action_label {
                        let action = self.action_handler.clone();
                        Button::new(label.resolve(lang))
                            .tone(ButtonTone::Primary)
                            .size(ControlSize::Sm)
                            .mount_with(ctx, empty_box, move || {
                                if let Some(cb) = &action {
                                    cb();
                                }
                            });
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
