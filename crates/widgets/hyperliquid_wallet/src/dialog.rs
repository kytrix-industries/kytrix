use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::t_smol;
use market_participants_model::identifier::WalletAddress;
use smol_str::SmolStr;
use ui_core::{
    interaction::PopupId,
    math::{LogicalEdges, px},
    platform::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::{TextOverflow, TextWrap},
    tree::NodeId,
};
use ui_kit::{controls::virtual_list::ScrollCallback, prelude::*};
use widget::services::LanguageState;

use crate::config::{AddressValidationError, MAX_WALLET_ADDRESSES};

const ADDRESS_ROW_HEIGHT: f32 = 34.0;

#[derive(Clone, Debug)]
pub enum DialogAction {
    Close,
    InputChanged(SmolStr),
    SubmitAddress,
    RemoveAddress(WalletAddress),
    ScrollList(f32),
}

pub type DialogActionQueue = Rc<RefCell<Vec<DialogAction>>>;

struct MountedDialog {
    scrim_node: NodeId,
    body_slot: NodeId,
    popup_id: PopupId,
    input_text_node: Option<NodeId>,
    ignore_dismiss: Rc<Cell<bool>>,
}

struct DialogBodyRender<'a> {
    body_slot: NodeId,
    addresses: &'a [WalletAddress],
    input_focused: bool,
    actions: &'a DialogActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

pub struct ManageWalletsDialog {
    input_text: SmolStr,
    validation_error: Option<AddressValidationError>,
    list_scroll_y: f32,
    mounted: Option<MountedDialog>,
    shell_dirty: bool,
    body_dirty: bool,
}

impl Default for ManageWalletsDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ManageWalletsDialog {
    pub fn new() -> Self {
        Self {
            input_text: SmolStr::new_static(""),
            validation_error: None,
            list_scroll_y: 0.0,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
        }
    }

    pub fn input_text(&self) -> &str {
        self.input_text.as_str()
    }

    pub fn set_input_text(&mut self, next: SmolStr) {
        if self.input_text != next {
            self.input_text = next;
            self.validation_error = None;
            self.body_dirty = true;
        }
    }

    pub fn clear_input(&mut self) {
        self.input_text = SmolStr::new_static("");
        self.validation_error = None;
        self.body_dirty = true;
    }

    pub fn set_error(&mut self, error: Option<AddressValidationError>) {
        self.validation_error = error;
        self.body_dirty = true;
    }

    pub fn scroll_list(&mut self, delta_y: f32) {
        self.list_scroll_y = (self.list_scroll_y + delta_y).max(0.0);
        self.body_dirty = true;
    }

    pub fn mark_body_dirty(&mut self) {
        self.body_dirty = true;
    }

    pub fn mark_presentation_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn was_dismissed_externally(&self, ui: &UiContext<'_>) -> bool {
        self.mounted.as_ref().is_some_and(|mounted| {
            !ui.window
                .interaction
                .popups
                .entries()
                .iter()
                .any(|entry| entry.id == mounted.popup_id)
        })
    }

    pub fn close(&mut self, ui: &mut UiContext<'_>) {
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        ui.window.interaction.popups.close(mounted.popup_id);
        if ui.window.tree.is_alive(mounted.scrim_node) {
            remove_subtree_and_cache(ui, mounted.scrim_node);
        }
        ui.window.mark_scene_dirty();
    }

    pub fn sync_ui(
        &mut self,
        ui: &mut UiContext<'_>,
        addresses: &[WalletAddress],
        actions: &DialogActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        let needs_shell = self.mounted.is_none() || self.shell_dirty;
        let mut restore_focus = self
            .mounted
            .as_ref()
            .and_then(|m| m.input_text_node)
            .is_some_and(|node| ui.window.interaction.focus.focused() == Some(node));

        if needs_shell {
            self.close(ui);
            let win_w = ui.window.viewport.width.value().max(340.0);
            let dialog_w = (win_w - 40.0).clamp(320.0, 560.0);

            let cancel_q = Rc::clone(actions);
            let cancel_wake = dispatcher.clone();
            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismiss_q = Rc::clone(actions);
            let dismiss_wake = dispatcher.clone();

            let root = ui.root();
            let (scrim_node, body_slot, popup_id) =
                Dialog::new(lang.text("widget.hyperliquid_wallet.manage_addresses"))
                    .width(px(dialog_w))
                    .cancel_label(lang.text("common.close"))
                    .show_confirm(false)
                    .dismissible(true)
                    .mount_with(
                        ui,
                        root,
                        || {},
                        move || {
                            cancel_q.borrow_mut().push(DialogAction::Close);
                            cancel_wake.wake();
                        },
                        Some(Box::new(move |_| {
                            if !dismiss_flag.get() {
                                dismiss_q.borrow_mut().push(DialogAction::Close);
                                dismiss_wake.wake();
                            }
                        })),
                    );
            clear_layout_cache_recursive(ui, scrim_node);

            self.mounted = Some(MountedDialog {
                scrim_node,
                body_slot,
                popup_id,
                input_text_node: None,
                ignore_dismiss,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
            restore_focus = true;
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_focus = mounted
                    .input_text_node
                    .is_some_and(|node| ui.window.interaction.focus.focused() == Some(node));
            }
            let body_slot = mounted.body_slot;
            let input_node = self.render_body(
                ui,
                DialogBodyRender {
                    body_slot,
                    addresses,
                    input_focused: restore_focus,
                    actions,
                    dispatcher,
                    lang,
                },
            );
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.input_text_node = input_node;
            }
            if restore_focus && let Some(node) = input_node {
                ui.window
                    .interaction
                    .focus
                    .focus(&ui.window.tree, node, false);
            }
            self.body_dirty = false;
        }
    }

    fn render_body(
        &mut self,
        ui: &mut UiContext<'_>,
        render: DialogBodyRender<'_>,
    ) -> Option<NodeId> {
        let DialogBodyRender {
            body_slot,
            addresses,
            input_focused,
            actions,
            dispatcher,
            lang,
        } = render;
        clear_children_and_cache(ui, body_slot);

        let win_h = ui.window.viewport.height.value().max(320.0);
        let panel_h = (win_h - 220.0).clamp(200.0, 360.0);

        let container = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(panel_h))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let count_row = ui.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        let count_text = t_smol!(
            lang.translate(),
            "widget.hyperliquid_wallet.monitored_count",
            current = addresses.len(),
            limit = MAX_WALLET_ADDRESSES
        );
        ui.mount_text(
            count_row,
            count_text,
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let input_row = ui.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );

        let field_wrap = ui.mount_box(
            input_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let placeholder = lang.text("widget.hyperliquid_wallet.placeholder");
        let change_q = Rc::clone(actions);
        let change_wake = dispatcher.clone();
        let submit_q = Rc::clone(actions);
        let submit_wake = dispatcher.clone();
        let (_, input_text_node) = TextInput::new(self.input_text.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .invalid(self.validation_error.is_some())
            .focused(input_focused)
            .a11y_label(placeholder)
            .mount_with(
                ui,
                field_wrap,
                move |next| {
                    change_q.borrow_mut().push(DialogAction::InputChanged(next));
                    change_wake.wake();
                },
                move |_| {
                    submit_q.borrow_mut().push(DialogAction::SubmitAddress);
                    submit_wake.wake();
                },
            );

        let add_q = Rc::clone(actions);
        let add_wake = dispatcher.clone();
        Button::new(lang.text("widget.hyperliquid_wallet.add"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Plus)
            .mount_with(ui, input_row, move || {
                add_q.borrow_mut().push(DialogAction::SubmitAddress);
                add_wake.wake();
            });

        if let Some(error) = self.validation_error {
            AlertBanner::new(error.localize(lang), AlertTone::Danger).mount(ui, container);
        }

        let list_panel = SunkenBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .padding(LogicalEdges::all(px(4.0)))
                    .overflow_hidden(),
            )
            .mount(ui, container);

        if addresses.is_empty() {
            EmptyState::new(lang.text("widget.hyperliquid_wallet.empty_monitored"))
                .icon(Some(IconName::Wallet))
                .mount(ui, list_panel);
        } else {
            let list_h = (panel_h - 90.0).max(ADDRESS_ROW_HEIGHT * 2.0);
            let mut model =
                VirtualListModel::uniform(addresses.len(), px(ADDRESS_ROW_HEIGHT), px(list_h));
            model.scroll_by(self.list_scroll_y);
            self.list_scroll_y = model.scroll_y.value();

            let scroll_cb: Option<ScrollCallback> = {
                let q = Rc::clone(actions);
                let wake = dispatcher.clone();
                Some(Rc::new(RefCell::new(move |delta_y: f32| {
                    q.borrow_mut().push(DialogAction::ScrollList(delta_y));
                    wake.wake();
                })))
            };

            VirtualList::new(lang.text("widget.hyperliquid_wallet.scroll_addresses"))
                .separators(true)
                .mount(ui, list_panel, &model, scroll_cb, |ui, slot, idx| {
                    if let Some(address) = addresses.get(idx) {
                        mount_address_row(ui, slot, address, actions, dispatcher, lang);
                    }
                });
        }

        clear_layout_cache_recursive(ui, body_slot);
        Some(input_text_node)
    }
}

fn mount_address_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    address: &WalletAddress,
    actions: &DialogActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(ADDRESS_ROW_HEIGHT))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .overflow_hidden(),
        ui.theme.surface_visual(SurfaceRole::FlatRow),
    );

    let mut addr_style = ui
        .theme
        .text_style(TextRole::Numeric, ui.theme.palette.text_primary);
    addr_style.wrap = TextWrap::NoWrap;
    addr_style.overflow = TextOverflow::Ellipsis;
    addr_style.max_lines = Some(1);
    ui.mount_text_styled(
        row,
        SmolStr::new(address.as_str()),
        addr_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0),
    );

    let remove_label = t_smol!(
        lang.translate(),
        "widget.hyperliquid_wallet.remove_address",
        address = address.as_str()
    );
    let addr_clone = address.clone();
    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    IconButton::new(IconName::Trash, remove_label)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ui, row, move || {
            q.borrow_mut()
                .push(DialogAction::RemoveAddress(addr_clone.clone()));
            wake.wake();
        });
}

pub fn clear_layout_cache_recursive(ui: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        ui.window.layout.clear_cache(node);
        let mut child = ui.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.tree.next_sibling(c);
        }
    }
    invalidate_ancestors(ui, root);
}

pub fn remove_subtree_and_cache(ui: &mut UiContext<'_>, root: NodeId) {
    let parent = ui.window.tree.parent(root);
    let mut stack = vec![root];
    let mut removed = Vec::with_capacity(16);
    while let Some(node) = stack.pop() {
        removed.push(node);
        let mut child = ui.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.tree.next_sibling(c);
        }
    }
    ui.window.remove_node(root);
    for node in removed {
        ui.window.layout.clear_cache(node);
    }
    if let Some(p) = parent {
        invalidate_ancestors(ui, p);
    }
}

pub fn clear_children_and_cache(ui: &mut UiContext<'_>, parent: NodeId) {
    let children: Vec<NodeId> = ui.window.tree.children(parent).collect();
    for child in children {
        remove_subtree_and_cache(ui, child);
    }
    invalidate_ancestors(ui, parent);
}

fn invalidate_ancestors(ui: &mut UiContext<'_>, start: NodeId) {
    let mut cursor = Some(start);
    while let Some(node) = cursor {
        ui.window.layout.clear_cache(node);
        cursor = ui.window.tree.parent(node);
    }
    let root = ui.window.tree.root();
    ui.window
        .tree
        .mark_dirty(root, ui_core::tree::DirtyFlags::LAYOUT);
}
