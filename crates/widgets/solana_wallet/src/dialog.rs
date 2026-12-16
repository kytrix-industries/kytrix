use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, Badge, BadgeTone, BrandLoader},
        input::TextInput,
        overlay::{ModalHandle, ModalPreset, ModalShell},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    interaction::{EventPhase, Propagation},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{ContentBox, EmptyState},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    model::{SelectionData, SelectionFeedback, SolanaWalletError, strip_paragraph_markup},
    ui::{
        MonoTextSpec, UiAction, UiActionQueue, clear_children_and_layout_cache,
        clear_subtree_layout_cache, mount_mono_text,
    },
};

const ADDRESS_ROW_HEIGHT: f32 = 34.0;

pub struct DialogSnapshot<'a> {
    pub signed_in: bool,
    pub stream_active: bool,
    pub selections: Option<&'a SelectionData>,
    pub effective_limit: Option<usize>,
    pub loading: bool,
    pub mutating: bool,
    pub load_error: Option<&'a SolanaWalletError>,
}

struct DialogRenderEnv<'a> {
    snapshot: &'a DialogSnapshot<'a>,
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

struct MountedManageDialog {
    handle: ModalHandle,
    input_text_node: Option<NodeId>,
    ignore_dismiss: Rc<Cell<bool>>,
}

pub struct ManageAddressesDialog {
    input_text: SmolStr,
    feedback: Option<SelectionFeedback>,
    list_scroll_y: f32,
    list_handle: Option<VirtualListHandle>,
    mounted: Option<MountedManageDialog>,
    shell_dirty: bool,
    body_dirty: bool,
    list_dirty: bool,
}

impl ManageAddressesDialog {
    pub fn new() -> Self {
        Self {
            input_text: SmolStr::default(),
            feedback: None,
            list_scroll_y: 0.0,
            list_handle: None,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
            list_dirty: false,
        }
    }

    pub fn input_text(&self) -> &str {
        self.input_text.as_str()
    }

    pub fn set_input_text(&mut self, text: SmolStr) {
        if self.input_text == text {
            return;
        }
        self.input_text = text;
        if matches!(
            self.feedback,
            Some(
                SelectionFeedback::Added
                    | SelectionFeedback::Validation(_)
                    | SelectionFeedback::Duplicate
                    | SelectionFeedback::QuotaFull
            )
        ) {
            self.feedback = None;
        }
        self.body_dirty = true;
    }

    pub fn clear_input(&mut self) {
        self.input_text = SmolStr::default();
        self.body_dirty = true;
    }

    pub fn set_feedback(&mut self, feedback: Option<SelectionFeedback>) {
        self.feedback = feedback;
        self.body_dirty = true;
    }

    pub fn scroll_list(&mut self, delta_y: f32) {
        if delta_y.is_finite() && delta_y != 0.0 {
            let next = (self.list_scroll_y + delta_y).max(0.0);
            if (next - self.list_scroll_y).abs() > 0.25 {
                self.list_scroll_y = next;
                self.list_dirty = true;
            }
        }
    }

    pub fn set_scroll_y(&mut self, next_y: f32) {
        if next_y.is_finite() {
            let next = next_y.max(0.0);
            if (next - self.list_scroll_y).abs() > 0.25 {
                self.list_scroll_y = next;
                self.list_dirty = true;
            }
        }
    }

    pub fn mark_body_dirty(&mut self) {
        self.body_dirty = true;
    }

    pub fn mark_theme_or_locale_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn close(&mut self, ctx: &mut UiContext<'_>) {
        self.list_handle = None;
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        ctx.window.close_overlay_immediately(mounted.handle.id());
        ctx.window.mark_scene_dirty();
    }

    pub fn sync_ui(
        &mut self,
        ctx: &mut UiContext<'_>,
        snapshot: &DialogSnapshot<'_>,
        actions: &UiActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        let needs_shell = self.mounted.is_none() || self.shell_dirty;

        let mut restore_focus = self
            .mounted
            .as_ref()
            .and_then(|m| m.input_text_node)
            .is_some_and(|node| ctx.window.focused_node() == Some(node));

        if needs_shell {
            self.close(ctx);
            let (win_w, _win_h) = root_window_size(ctx);
            let dialog_w = (win_w - 40.0).clamp(360.0, 620.0);

            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismiss_actions = Rc::clone(actions);
            let dismiss_wake = dispatcher.clone();

            let handle = ModalShell::new(lang.text("widget.solana_wallet.dialog_title"))
                .preset(ModalPreset::Form)
                .width(px(dialog_w))
                .show_footer(true)
                .dismissible(true)
                .mount(
                    ctx,
                    Some(Box::new(move |_, _| {
                        if !dismiss_flag.get() {
                            dismiss_actions
                                .borrow_mut()
                                .push(UiAction::CloseManageDialog);
                            dismiss_wake.wake();
                        }
                    })),
                );
            if let Some(footer) = handle.footer() {
                let pid = handle.id();
                let close_flag = Rc::new(Cell::new(false));
                let cf = Rc::clone(&close_flag);
                let close_btn = Button::new(lang.text("common.close"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(ctx, footer, move || cf.set(true));
                ctx.window
                    .on_event(close_btn.root(), EventPhase::Target, move |_, win| {
                        if close_flag.replace(false) {
                            win.dismiss_overlay(pid);
                        }
                        Propagation::Continue
                    });
            }
            clear_subtree_layout_cache(ctx, handle.scrim());

            self.mounted = Some(MountedManageDialog {
                handle,
                input_text_node: None,
                ignore_dismiss,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_focus = mounted
                    .input_text_node
                    .is_some_and(|node| ctx.window.focused_node() == Some(node));
            }
            let body_slot = mounted.handle.body();
            let env = DialogRenderEnv {
                snapshot,
                actions,
                dispatcher,
                lang,
            };
            let input_node = self.render_body(ctx, body_slot, restore_focus, &env);
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.input_text_node = input_node;
            }
            if restore_focus && let Some(node) = input_node {
                ctx.window.focus_node(node, false);
            }
            self.body_dirty = false;
            self.list_dirty = false;
        } else if self.list_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            let (_win_w, win_h) = root_window_size(ctx);
            let panel_h = (win_h - 210.0).clamp(200.0, 380.0);
            let list_viewport_h = (panel_h - 110.0).max(ADDRESS_ROW_HEIGHT * 3.0);
            let busy = snapshot.loading || snapshot.mutating;
            let synced = if let Some(data) =
                snapshot.selections.filter(|d| !d.selections.is_empty())
                && let Some(handle) = self
                    .list_handle
                    .as_ref()
                    .filter(|h| ctx.window.is_alive(h.root()))
                    .cloned()
            {
                let mut model = VirtualListModel::uniform(
                    data.selections.len(),
                    px(ADDRESS_ROW_HEIGHT),
                    px(list_viewport_h),
                );
                model.scroll_by(self.list_scroll_y);
                self.list_scroll_y = model.scroll_y.value();
                handle.sync_theme(ctx.window, &ctx.theme);
                let env = DialogRenderEnv {
                    snapshot,
                    actions,
                    dispatcher,
                    lang,
                };
                self.sync_address_rows(ctx, &handle, &model, data, busy, &env);
                clear_subtree_layout_cache(ctx, mounted.handle.body());
                true
            } else {
                false
            };
            if !synced {
                let body_slot = mounted.handle.body();
                let env = DialogRenderEnv {
                    snapshot,
                    actions,
                    dispatcher,
                    lang,
                };
                let input_node = self.render_body(ctx, body_slot, restore_focus, &env);
                if let Some(mounted) = self.mounted.as_mut() {
                    mounted.input_text_node = input_node;
                }
            }
            self.list_dirty = false;
        }
    }

    fn render_body(
        &mut self,
        ctx: &mut UiContext<'_>,
        body_slot: NodeId,
        input_focused: bool,
        env: &DialogRenderEnv<'_>,
    ) -> Option<NodeId> {
        let snapshot = env.snapshot;
        let actions = env.actions;
        let dispatcher = env.dispatcher;
        let lang = env.lang;
        self.list_handle = None;
        clear_children_and_layout_cache(ctx, body_slot);

        let (_win_w, win_h) = root_window_size(ctx);
        let panel_h = (win_h - 210.0).clamp(200.0, 380.0);
        let busy = snapshot.loading || snapshot.mutating;

        let container = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(panel_h))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let count = snapshot.selections.map_or(0, |data| data.selections.len());
        if let Some(limit) = snapshot.effective_limit {
            let quota_text = t!(
                lang.translate(),
                "widget.solana_wallet.monitored_addresses",
                current = count,
                limit = limit
            );
            let tone = if count >= limit {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            let badge = Badge::new(quota_text.clone())
                .tone(tone)
                .mount(ctx, header)
                .root();
            ctx.set_a11y(
                badge,
                accesskit::Role::Status,
                SmolStr::new_static("Quota"),
                Some(quota_text),
            );
        } else {
            ctx.mount_text(
                header,
                lang.text("widget.solana_wallet.dialog_title"),
                TextRole::SectionTitle,
                ctx.theme.palette.text_secondary,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );
        }

        let refresh_wrap = ctx.mount_box(
            header,
            LayoutStyle::default().row().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let refresh_actions = Rc::clone(actions);
        let refresh_wake = dispatcher.clone();
        IconButton::new(IconName::Refresh, lang.text("widget.solana_wallet.refresh"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .disabled(!snapshot.signed_in || busy)
            .mount_with(ctx, refresh_wrap, move || {
                refresh_actions
                    .borrow_mut()
                    .push(UiAction::RefreshSelections);
                refresh_wake.wake();
            });

        let toolbar = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let input_wrap = ctx.mount_box(
            toolbar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let placeholder = lang.text("widget.solana_wallet.address_placeholder");
        let change_actions = Rc::clone(actions);
        let change_wake = dispatcher.clone();
        let submit_actions = Rc::clone(actions);
        let submit_wake = dispatcher.clone();
        let is_invalid = self
            .feedback
            .as_ref()
            .is_some_and(SelectionFeedback::is_validation_error);
        let input_disabled = !snapshot.signed_in || snapshot.mutating;
        let input_handle = TextInput::new(self.input_text.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .a11y_label(placeholder)
            .invalid(is_invalid)
            .disabled(input_disabled)
            .focused(input_focused)
            .mount_with(
                ctx,
                input_wrap,
                move |next| {
                    change_actions
                        .borrow_mut()
                        .push(UiAction::SetAddressInput(next));
                    change_wake.wake();
                },
                move |_| {
                    submit_actions.borrow_mut().push(UiAction::SubmitAddAddress);
                    submit_wake.wake();
                },
            );
        let input_text_node = input_handle.text_node();
        if let Some(mut content) = ctx.window.text_content(input_text_node).cloned()
            && let Some(style) = content.style_override.as_mut()
        {
            style.wrap = TextWrap::NoWrap;
            style.overflow = TextOverflow::Ellipsis;
            style.max_lines = Some(1);
            ctx.window.set_text_content(input_text_node, content);
        }

        let add_wrap = ctx.mount_box(
            toolbar,
            LayoutStyle::default().row().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let add_actions = Rc::clone(actions);
        let add_wake = dispatcher.clone();
        let add_disabled = !snapshot.signed_in
            || snapshot.selections.is_none()
            || busy
            || self.input_text.trim().is_empty();
        Button::new(lang.text("widget.solana_wallet.add_address"))
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .disabled(add_disabled)
            .mount_with(ctx, add_wrap, move || {
                add_actions.borrow_mut().push(UiAction::SubmitAddAddress);
                add_wake.wake();
            });

        if let Some(feedback) = &self.feedback {
            let banner_wrap = ctx.mount_box(
                container,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            AlertBanner::new(feedback.localized_message(lang), feedback.tone())
                .mount(ctx, banner_wrap);
        }

        let list_panel = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .padding(LogicalEdges::all(px(4.0)))
                    .overflow_hidden(),
            )
            .mount(ctx, container);

        if !snapshot.signed_in {
            EmptyState::new(strip_paragraph_markup(
                lang.text("widget.solana_wallet.logged_out").as_str(),
            ))
            .icon(Some(IconName::Lock))
            .mount(ctx, list_panel);
        } else if snapshot.selections.is_none() && snapshot.loading {
            let loading_box = ctx.mount_box(
                list_panel,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(8.0)),
                VisualStyle::default(),
            );
            BrandLoader::new(px(32.0)).mount(ctx, loading_box);
            ctx.mount_text(
                loading_box,
                lang.text("widget.solana_wallet.loading_addresses"),
                TextRole::Meta,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        } else if let Some(error) = snapshot
            .load_error
            .filter(|_| snapshot.selections.is_none())
        {
            let failed_box = ctx.mount_box(
                list_panel,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(10.0))
                    .padding(LogicalEdges::all(px(12.0))),
                VisualStyle::default(),
            );
            EmptyState::new(lang.text("widget.solana_wallet.load_failed"))
                .description(error.localized_message(lang))
                .icon(Some(IconName::AlertTriangle))
                .mount(ctx, failed_box);
            let retry_actions = Rc::clone(actions);
            let retry_wake = dispatcher.clone();
            Button::new(lang.text("common.retry"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, failed_box, move || {
                    retry_actions.borrow_mut().push(UiAction::RefreshSelections);
                    retry_wake.wake();
                });
        } else if snapshot.selections.is_none() && !snapshot.stream_active {
            EmptyState::new(lang.text("widget.solana_wallet.stream_unavailable"))
                .icon(Some(IconName::AlertTriangle))
                .mount(ctx, list_panel);
        } else if let Some(data) = snapshot.selections {
            if data.selections.is_empty() {
                EmptyState::new(strip_paragraph_markup(
                    lang.text("widget.solana_wallet.empty_addresses").as_str(),
                ))
                .icon(Some(IconName::Wallet))
                .mount(ctx, list_panel);
            } else {
                let list_viewport_h = (panel_h - 110.0).max(ADDRESS_ROW_HEIGHT * 3.0);
                let mut model = VirtualListModel::uniform(
                    data.selections.len(),
                    px(ADDRESS_ROW_HEIGHT),
                    px(list_viewport_h),
                );
                model.scroll_by(self.list_scroll_y);
                self.list_scroll_y = model.scroll_y.value();

                let on_scroll: Option<ScrollCallback> = {
                    let q = Rc::clone(actions);
                    let wake = dispatcher.clone();
                    Some(Rc::new(RefCell::new(move |delta_y: f32| {
                        q.borrow_mut().push(UiAction::ScrollDialogList(delta_y));
                        wake.wake();
                    })))
                };
                let on_scroll_to: Option<ScrollCallback> = {
                    let q = Rc::clone(actions);
                    let wake = dispatcher.clone();
                    Some(Rc::new(RefCell::new(move |next_y: f32| {
                        q.borrow_mut().push(UiAction::SetDialogScrollY(next_y));
                        wake.wake();
                    })))
                };

                let handle = VirtualList::new(lang.text("widget.solana_wallet.dialog_title"))
                    .separators(false)
                    .mount(ctx, list_panel, on_scroll, on_scroll_to);
                self.sync_address_rows(ctx, &handle, &model, data, busy, env);
                self.list_handle = Some(handle);
            }
        }

        clear_subtree_layout_cache(ctx, body_slot);
        Some(input_text_node)
    }

    fn sync_address_rows(
        &self,
        ctx: &mut UiContext<'_>,
        handle: &VirtualListHandle,
        model: &VirtualListModel,
        data: &SelectionData,
        busy: bool,
        env: &DialogRenderEnv<'_>,
    ) {
        let actions = env.actions;
        let dispatcher = env.dispatcher;
        let lang = env.lang;
        let palette = ctx.theme.palette;
        let delete_label = lang.text("widget.solana_wallet.delete_address");
        let copy_label = lang.text("window.account.copy_wallet_address");

        handle.sync_rows(ctx, model, |ctx, slot, idx| {
            let Some(selection) = data.selections.get(idx) else {
                return;
            };
            let row = ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(ADDRESS_ROW_HEIGHT))
                    .overflow_hidden(),
                ctx.theme.surface_visual(SurfaceRole::FlatRow),
            );
            let inner = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_width(px(0.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(8.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );

            mount_mono_text(
                ctx,
                inner,
                selection.address.clone(),
                MonoTextSpec {
                    role: TextRole::Code,
                    weight: 500,
                    color: palette.text_primary,
                    align: TextAlign::Start,
                    grow: true,
                },
            );

            let row_actions = ctx.mount_box(
                inner,
                LayoutStyle::default()
                    .row()
                    .flex_shrink(0.0)
                    .align_center()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );

            let copy_addr = selection.address.clone();
            let copy_q = Rc::clone(actions);
            let copy_wake = dispatcher.clone();
            IconButton::new(
                IconName::Copy,
                format_smolstr!("{copy_label}: {}", selection.address),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, row_actions, move || {
                copy_q
                    .borrow_mut()
                    .push(UiAction::CopyAddress(copy_addr.clone()));
                copy_wake.wake();
            });

            let del_addr = selection.address.clone();
            let del_q = Rc::clone(actions);
            let del_wake = dispatcher.clone();
            IconButton::new(
                IconName::Trash,
                format_smolstr!("{delete_label}: {}", selection.address),
            )
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .disabled(busy)
            .mount_with(ctx, row_actions, move || {
                del_q
                    .borrow_mut()
                    .push(UiAction::DeleteAddress(del_addr.clone()));
                del_wake.wake();
            });

            ctx.mount_box(
                row,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(1.0))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(palette.divider),
            );
        });
    }
}

impl Default for ManageAddressesDialog {
    fn default() -> Self {
        Self::new()
    }
}

fn root_window_size(ctx: &UiContext<'_>) -> (f32, f32) {
    let root = ctx.root();
    ctx.window
        .node_geometry(root)
        .map(|g| {
            (
                g.world_rect.size.width.value(),
                g.world_rect.size.height.value(),
            )
        })
        .filter(|&(w, h)| w > 100.0 && h > 100.0)
        .unwrap_or((1280.0, 800.0))
}
