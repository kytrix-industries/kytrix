use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader},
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
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    model::{
        DialogError, DialogNotice, SelectionData, explorer_url_for_address, strip_paragraph_markup,
    },
    ui::{UiAction, UiActionQueue, clear_children_and_layout_cache, clear_subtree_layout_cache},
};

const ADDRESS_ROW_HEIGHT_PX: f32 = 34.0;

pub struct DialogRenderContext<'a> {
    pub signed_in: bool,
    pub stream_ready: bool,
    pub selections: Option<&'a SelectionData>,
    pub effective_limit: Option<usize>,
    pub fetching: bool,
    pub mutating: bool,
    pub load_error: Option<&'a DialogError>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

struct MountedDialog {
    handle: ModalHandle,
    input_text_node: Option<NodeId>,
    ignore_dismiss: Rc<Cell<bool>>,
    dismissed: Rc<Cell<bool>>,
}

pub struct ManageAddressesDialog {
    draft_address: SmolStr,
    notice: Option<DialogNotice>,
    list_scroll_y: f32,
    list_handle: Option<VirtualListHandle>,
    mounted: Option<MountedDialog>,
    shell_dirty: bool,
    body_dirty: bool,
    list_dirty: bool,
}

impl Default for ManageAddressesDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ManageAddressesDialog {
    pub fn new() -> Self {
        Self {
            draft_address: SmolStr::default(),
            notice: None,
            list_scroll_y: 0.0,
            list_handle: None,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
            list_dirty: false,
        }
    }

    pub fn draft_address(&self) -> &SmolStr {
        &self.draft_address
    }

    pub fn set_draft_address(&mut self, value: SmolStr) {
        if self.draft_address == value {
            return;
        }
        self.draft_address = value;
        if matches!(self.notice, Some(DialogNotice::Error(_))) {
            self.notice = None;
        }
        self.body_dirty = true;
    }

    pub fn clear_draft(&mut self) {
        if !self.draft_address.is_empty() {
            self.draft_address = SmolStr::default();
            self.body_dirty = true;
        }
    }

    pub fn set_notice(&mut self, notice: Option<DialogNotice>) {
        if self.notice != notice {
            self.notice = notice;
            self.body_dirty = true;
        }
    }

    pub fn scroll_list(&mut self, delta_y: f32) {
        if delta_y.is_finite() {
            self.list_scroll_y = (self.list_scroll_y + delta_y).max(0.0);
            self.list_dirty = true;
        }
    }

    pub fn set_scroll_y(&mut self, next_y: f32) {
        if next_y.is_finite() {
            self.list_scroll_y = next_y.max(0.0);
            self.list_dirty = true;
        }
    }

    pub fn mark_body_dirty(&mut self) {
        self.body_dirty = true;
    }

    pub fn mark_shell_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn is_externally_dismissed(&self, ctx: &UiContext<'_>) -> bool {
        let Some(mounted) = self.mounted.as_ref() else {
            return false;
        };
        mounted.dismissed.get()
            || !ctx.window.has_open_popups()
            || !ctx.window.is_alive(mounted.handle.scrim())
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

    pub fn sync_ui(&mut self, ctx: &mut UiContext<'_>, state: &DialogRenderContext<'_>) {
        let needs_shell = self.mounted.is_none() || self.shell_dirty;
        let mut restore_input_focus = self
            .mounted
            .as_ref()
            .and_then(|mounted| mounted.input_text_node)
            .is_some_and(|node| ctx.window.focused_node() == Some(node));

        if needs_shell {
            self.close(ctx);
            let (win_w, _win_h) = root_window_size(ctx);
            let dialog_w = (win_w - 40.0).clamp(340.0, 620.0);

            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismissed = Rc::new(Cell::new(false));
            let dismissed_flag = Rc::clone(&dismissed);
            let dismiss_actions = Rc::clone(state.actions);
            let dismiss_wake = state.dispatcher.clone();

            let handle = ModalShell::new(state.lang.text("widget.ethereum_wallet.dialog_title"))
                .preset(ModalPreset::Form)
                .width(px(dialog_w))
                .show_footer(true)
                .dismissible(true)
                .mount(
                    ctx,
                    Some(Box::new(move |_, _| {
                        dismissed_flag.set(true);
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
                let close_btn = Button::new(state.lang.text("common.close"))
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

            self.mounted = Some(MountedDialog {
                handle,
                input_text_node: None,
                ignore_dismiss,
                dismissed,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_input_focus = mounted
                    .input_text_node
                    .is_some_and(|node| ctx.window.focused_node() == Some(node));
            }
            let body_slot = mounted.handle.body();
            let input_node = self.render_body(ctx, body_slot, restore_input_focus, state);
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.input_text_node = input_node;
            }
            if restore_input_focus && let Some(node) = input_node {
                ctx.window.focus_node(node, false);
            }
            self.body_dirty = false;
            self.list_dirty = false;
        } else if self.list_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            let (_win_w, win_h) = root_window_size(ctx);
            let panel_h = (win_h - 210.0).clamp(180.0, 360.0);
            let list_viewport_h = (panel_h - 110.0).max(ADDRESS_ROW_HEIGHT_PX * 3.0);
            let synced = if let Some(data) = state.selections.filter(|d| !d.is_empty())
                && let Some(handle) = self
                    .list_handle
                    .as_ref()
                    .filter(|h| ctx.window.is_alive(h.root()))
                    .cloned()
            {
                let mut model = VirtualListModel::uniform(
                    data.len(),
                    px(ADDRESS_ROW_HEIGHT_PX),
                    px(list_viewport_h.max(ADDRESS_ROW_HEIGHT_PX)),
                );
                model.scroll_by(self.list_scroll_y);
                self.list_scroll_y = model.scroll_y.value();
                handle.sync_theme(ctx.window, &ctx.theme);
                self.sync_address_rows(ctx, &handle, &model, data, state);
                clear_subtree_layout_cache(ctx, mounted.handle.body());
                true
            } else {
                false
            };
            if !synced {
                let body_slot = mounted.handle.body();
                let input_node = self.render_body(ctx, body_slot, restore_input_focus, state);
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
        state: &DialogRenderContext<'_>,
    ) -> Option<NodeId> {
        self.list_handle = None;
        clear_children_and_layout_cache(ctx, body_slot);

        let (_win_w, win_h) = root_window_size(ctx);
        let panel_h = (win_h - 210.0).clamp(180.0, 360.0);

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
                .gap(px(8.0), px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let count = state.selections.map_or(0, SelectionData::len);
        let heading_text = match (state.selections.is_some(), state.effective_limit) {
            (true, Some(limit)) => t!(
                state.lang.translate(),
                "widget.ethereum_wallet.monitored_addresses",
                current = count,
                limit = limit
            ),
            (false, _) if state.fetching => {
                state.lang.text("widget.ethereum_wallet.loading_addresses")
            }
            (_, Some(limit)) => t!(
                state.lang.translate(),
                "widget.ethereum_wallet.monitored_addresses",
                current = count,
                limit = limit
            ),
            _ => state.lang.text("widget.ethereum_wallet.dialog_title"),
        };

        let mut heading_style = ctx
            .theme
            .text_style(TextRole::SectionTitle, ctx.theme.palette.text_primary);
        heading_style.wrap = TextWrap::NoWrap;
        heading_style.overflow = TextOverflow::Ellipsis;
        heading_style.max_lines = Some(1);
        ctx.mount_text_styled(
            header,
            heading_text.clone(),
            heading_style,
            LayoutStyle::default()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .flex_shrink(1.0),
        );

        let header_right = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        if let Some(limit) = state.effective_limit {
            let quota_badge_text = format_smolstr!("{count}/{limit}");
            let tone = if count >= limit {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            let badge = Badge::new(quota_badge_text.clone())
                .tone(tone)
                .mount(ctx, header_right)
                .root();
            ctx.set_a11y(
                badge,
                accesskit::Role::Status,
                heading_text,
                Some(quota_badge_text),
            );
        }

        let can_refresh = state.signed_in && !state.fetching && !state.mutating;
        let refresh_queue = Rc::clone(state.actions);
        let refresh_wake = state.dispatcher.clone();
        IconButton::new(
            IconName::Refresh,
            state.lang.text("widget.ethereum_wallet.refresh"),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .disabled(!can_refresh)
        .mount_with(ctx, header_right, move || {
            refresh_queue.borrow_mut().push(UiAction::RefreshSelections);
            refresh_wake.wake();
        });

        let controls_enabled =
            state.signed_in && state.selections.is_some() && !state.fetching && !state.mutating;
        let input_row = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .gap(px(8.0), px(0.0))
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let input_wrap = ctx.mount_box(
            input_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let placeholder = state
            .lang
            .text("widget.ethereum_wallet.address_placeholder");
        let is_invalid = matches!(
            self.notice,
            Some(DialogNotice::Error(DialogError::InvalidAddress))
        );
        let change_queue = Rc::clone(state.actions);
        let change_wake = state.dispatcher.clone();
        let submit_queue = Rc::clone(state.actions);
        let submit_wake = state.dispatcher.clone();
        let input_handle = TextInput::new(self.draft_address.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .a11y_label(placeholder)
            .disabled(!controls_enabled)
            .invalid(is_invalid)
            .focused(input_focused)
            .mount_with(
                ctx,
                input_wrap,
                move |next| {
                    change_queue
                        .borrow_mut()
                        .push(UiAction::SetDraftAddress(next));
                    change_wake.wake();
                },
                move |_| {
                    submit_queue.borrow_mut().push(UiAction::SubmitAddAddress);
                    submit_wake.wake();
                },
            );
        let input_text_node = input_handle.text_node();

        let add_wrap = ctx.mount_box(
            input_row,
            LayoutStyle::default().row().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let add_queue = Rc::clone(state.actions);
        let add_wake = state.dispatcher.clone();
        Button::new(state.lang.text("widget.ethereum_wallet.add_address"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Plus)
            .disabled(!controls_enabled)
            .mount_with(ctx, add_wrap, move || {
                add_queue.borrow_mut().push(UiAction::SubmitAddAddress);
                add_wake.wake();
            });

        if let Some(notice) = &self.notice {
            match notice {
                DialogNotice::Added => {
                    AlertBanner::new(
                        state.lang.text("widget.ethereum_wallet.add_success"),
                        AlertTone::Success,
                    )
                    .mount(ctx, container);
                }
                DialogNotice::Error(error) => {
                    let mut banner =
                        AlertBanner::new(error.localized_message(state.lang), AlertTone::Danger);
                    if let Some(detail) = error.detail() {
                        banner = banner.detail(detail);
                    }
                    banner.mount(ctx, container);
                }
            }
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

        if !state.signed_in {
            let text =
                strip_paragraph_markup(&state.lang.text("widget.ethereum_wallet.logged_out"));
            EmptyState::new(text)
                .icon(Some(IconName::Lock))
                .mount(ctx, list_panel);
        } else if state.selections.is_none() && state.fetching {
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
                state.lang.text("widget.ethereum_wallet.loading_addresses"),
                TextRole::Meta,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        } else if let (None, Some(error)) = (state.selections, state.load_error) {
            let failed_box = ctx.mount_box(
                list_panel,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(8.0))
                    .padding(LogicalEdges::all(px(10.0))),
                VisualStyle::default(),
            );
            EmptyState::new(state.lang.text("widget.ethereum_wallet.load_failed"))
                .description(error.localized_message(state.lang))
                .icon(Some(IconName::AlertTriangle))
                .mount(ctx, failed_box);
            let retry_queue = Rc::clone(state.actions);
            let retry_wake = state.dispatcher.clone();
            Button::new(state.lang.text("common.retry"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, failed_box, move || {
                    retry_queue.borrow_mut().push(UiAction::RefreshSelections);
                    retry_wake.wake();
                });
        } else if let Some(data) = state.selections {
            if data.is_empty() {
                let text = strip_paragraph_markup(
                    &state.lang.text("widget.ethereum_wallet.empty_addresses"),
                );
                EmptyState::new(text)
                    .icon(Some(IconName::Wallet))
                    .mount(ctx, list_panel);
            } else {
                let list_viewport_h = (panel_h - 110.0).max(ADDRESS_ROW_HEIGHT_PX * 3.0);
                self.render_address_list(ctx, list_panel, data, list_viewport_h, state);
            }
        } else if !state.stream_ready {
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
                state.lang.text("common.connecting"),
                TextRole::Meta,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }

        clear_subtree_layout_cache(ctx, body_slot);
        Some(input_text_node)
    }

    fn render_address_list(
        &mut self,
        ctx: &mut UiContext<'_>,
        list_panel: NodeId,
        data: &SelectionData,
        viewport_h: f32,
        state: &DialogRenderContext<'_>,
    ) {
        let mut model = VirtualListModel::uniform(
            data.len(),
            px(ADDRESS_ROW_HEIGHT_PX),
            px(viewport_h.max(ADDRESS_ROW_HEIGHT_PX)),
        );
        model.scroll_by(self.list_scroll_y);
        self.list_scroll_y = model.scroll_y.value();

        let on_scroll: Option<ScrollCallback> = {
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                queue
                    .borrow_mut()
                    .push(UiAction::ScrollDialogAddresses(delta_y));
                wake.wake();
            })))
        };
        let on_scroll_to: Option<ScrollCallback> = {
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                queue.borrow_mut().push(UiAction::SetDialogScrollY(next_y));
                wake.wake();
            })))
        };

        let handle = VirtualList::new(state.lang.text("widget.ethereum_wallet.dialog_title"))
            .separators(true)
            .mount(ctx, list_panel, on_scroll, on_scroll_to);
        self.sync_address_rows(ctx, &handle, &model, data, state);
        self.list_handle = Some(handle);
    }

    fn sync_address_rows(
        &self,
        ctx: &mut UiContext<'_>,
        handle: &VirtualListHandle,
        model: &VirtualListModel,
        data: &SelectionData,
        state: &DialogRenderContext<'_>,
    ) {
        let delete_disabled = !state.signed_in || state.fetching || state.mutating;
        let copy_label = state.lang.text("window.account.copy_wallet_address");
        let delete_label = state.lang.text("widget.ethereum_wallet.delete_address");

        handle.sync_rows(ctx, model, |ctx, slot, idx| {
            let Some(selection) = data.selections().get(idx) else {
                return;
            };
            let address = selection.address.clone();
            ctx.set_a11y(slot, accesskit::Role::ListItem, address.clone(), None);

            let row = ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(ADDRESS_ROW_HEIGHT_PX))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(6.0), px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
                ctx.theme.surface_visual(SurfaceRole::FlatRow),
            );

            let mut addr_style = ctx
                .theme
                .text_style(TextRole::Code, ctx.theme.palette.text_primary);
            addr_style.wrap = TextWrap::NoWrap;
            addr_style.overflow = TextOverflow::Ellipsis;
            addr_style.max_lines = Some(1);
            ctx.mount_text_styled(
                row,
                address.clone(),
                addr_style,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .flex_shrink(1.0),
            );

            let actions_box = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(4.0), px(0.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );

            let copy_addr = address.clone();
            let copy_queue = Rc::clone(state.actions);
            let copy_wake = state.dispatcher.clone();
            IconButton::new(IconName::Copy, format_smolstr!("{copy_label} {address}"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, actions_box, move || {
                    copy_queue
                        .borrow_mut()
                        .push(UiAction::CopyText(copy_addr.clone()));
                    copy_wake.wake();
                });

            let url = explorer_url_for_address(&address);
            let url_queue = Rc::clone(state.actions);
            let url_wake = state.dispatcher.clone();
            IconButton::new(
                IconName::ExternalLink,
                format_smolstr!("Etherscan {address}"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, actions_box, move || {
                url_queue.borrow_mut().push(UiAction::OpenUrl(url.clone()));
                url_wake.wake();
            });

            let delete_addr = address.clone();
            let delete_queue = Rc::clone(state.actions);
            let delete_wake = state.dispatcher.clone();
            IconButton::new(IconName::Trash, format_smolstr!("{delete_label} {address}"))
                .tone(ButtonTone::Danger)
                .size(ControlSize::Xs)
                .disabled(delete_disabled)
                .mount_with(ctx, actions_box, move || {
                    delete_queue
                        .borrow_mut()
                        .push(UiAction::DeleteAddress(delete_addr.clone()));
                    delete_wake.wake();
                });
        });
    }
}

fn root_window_size(ctx: &UiContext<'_>) -> (f32, f32) {
    let vp = ctx.window.viewport();
    (vp.width.value().max(360.0), vp.height.value().max(260.0))
}
