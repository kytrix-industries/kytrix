use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashSet;
use i18n::locale::Locale;
use kytrix_model::{error::MutationOutcome, ports::KytrixDataSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::virtual_list::{VirtualListHandle, VirtualListModel},
    kit::icon::IconName,
    math::{LogicalSize, px},
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    config::EthereumWalletConfig,
    dialog::{DialogRenderContext, ManageAddressesDialog},
    model::{
        DialogError, DialogNotice, EthereumWalletError, EthereumWalletWarm, SelectionData,
        TransferFeed, canonicalize_ethereum_address, empty_addresses_notice, logged_out_notice,
    },
    service::{
        EthereumWalletService, SelectionRpcOutput, SelectionRpcSlot, SessionLimitSnapshot,
        WalletStreamEvent,
    },
    ui::{
        FeedRenderState, TRANSFER_ROW_HEIGHT_PX, ToolbarRenderState, UiAction, UiActionQueue,
        clear_children_and_layout_cache, render_feed, render_toolbar,
    },
};

const DEFAULT_FEED_VIEWPORT_HEIGHT_PX: f32 = 420.0;

pub struct EthereumWalletWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<EthereumWalletService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_viewport: LogicalSize,
    selections: Option<SelectionData>,
    monitored_set: AHashSet<SmolStr>,
    session_limit: Option<u32>,
    session_limit_override: Option<u32>,
    feed: TransferFeed,
    flash_event_id: Option<SmolStr>,
    scroll_y: f32,
    list_handle: Option<VirtualListHandle>,
    viewport_height: f32,
    stream_active: bool,
    warm_restored: bool,
    fetching_selections: bool,
    mutating_selections: bool,
    stream_error: Option<EthereumWalletError>,
    selection_error: Option<EthereumWalletError>,
    dialog_load_error: Option<DialogError>,
    dialog: Option<ManageAddressesDialog>,
    toolbar_dirty: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl EthereumWalletWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(EthereumWalletService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn effective_limit(&self) -> Option<usize> {
        if let Some(override_limit) = self.session_limit_override {
            return Some(override_limit as usize);
        }
        match (
            self.session_limit,
            self.selections.as_ref().map(SelectionData::limit),
        ) {
            (Some(session_lim), Some(resp_lim)) => Some((session_lim as usize).min(resp_lim)),
            (Some(session_lim), None) => Some(session_lim as usize),
            (None, Some(resp_lim)) => Some(resp_lim),
            (None, None) => None,
        }
    }

    fn has_monitored_addresses(&self) -> bool {
        self.selections
            .as_ref()
            .is_some_and(|data| !data.is_empty())
    }

    fn set_selections(&mut self, data: Option<SelectionData>) {
        self.monitored_set = data
            .as_ref()
            .map(SelectionData::address_set)
            .unwrap_or_default();
        self.selections = data;
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_body_dirty();
        }
    }

    fn apply_session_limit(&mut self, snapshot: Option<SessionLimitSnapshot>) {
        let Some(snapshot) = snapshot else {
            return;
        };
        let changed = if snapshot.revision > 1 {
            let prev = self.session_limit_override;
            self.session_limit = Some(snapshot.limit);
            self.session_limit_override = Some(snapshot.limit);
            prev != self.session_limit_override
        } else {
            let prev = self.session_limit;
            self.session_limit = Some(snapshot.limit);
            prev != self.session_limit
        };
        if changed {
            self.toolbar_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_body_dirty();
            }
        }
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.stream_error {
            let has_content = !error.is_entitlement_required()
                && self.has_monitored_addresses()
                && (self.stream_active || !self.feed.is_empty());
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if let Some(error) = &self.selection_error {
            let has_content = !error.is_entitlement_required()
                && self.has_monitored_addresses()
                && (self.stream_active || !self.feed.is_empty());
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if let Some(data) = &self.selections {
            if data.is_empty() {
                return (
                    WidgetStatusState::Waiting(empty_addresses_notice(lang)),
                    false,
                );
            }
            if self.stream_active || !self.feed.is_empty() || self.warm_restored {
                return (WidgetStatusState::Ready, true);
            }
        }
        (WidgetStatusState::Connecting, false)
    }

    fn measured_feed_viewport_height(&self, ctx: &WidgetContext<'_>) -> f32 {
        ctx.ui
            .window
            .node_geometry(self.body_slot)
            .map(|geom| geom.world_rect.size.height.value())
            .filter(|&height| height > 24.0)
            .unwrap_or_else(|| {
                let estimated = ctx.ui.window.viewport().height.value() - 48.0;
                if estimated > 24.0 {
                    estimated
                } else {
                    DEFAULT_FEED_VIEWPORT_HEIGHT_PX
                }
            })
    }

    fn clear_account_data(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        self.selections = None;
        self.monitored_set.clear();
        self.session_limit = None;
        self.session_limit_override = None;
        self.feed.clear();
        self.flash_event_id = None;
        self.scroll_y = 0.0;
        self.stream_active = false;
        self.warm_restored = false;
        self.fetching_selections = false;
        self.mutating_selections = false;
        self.stream_error = None;
        self.selection_error = None;
        self.dialog_load_error = None;
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>, preserve_warm: bool) {
        if let Some(service) = self.service.as_mut() {
            service.stop_all();
        }
        self.stream_error = None;
        self.selection_error = None;
        self.dialog_load_error = None;
        self.stream_active = false;
        self.fetching_selections = false;
        self.mutating_selections = false;
        self.flash_event_id = None;

        if self.account_id.is_none() {
            self.clear_account_data(ctx);
            return;
        }

        if !preserve_warm {
            self.warm_restored = false;
            self.selections = None;
            self.monitored_set.clear();
            self.feed.clear();
            self.scroll_y = 0.0;
        }

        if !self.ensure_service(ctx) {
            self.stream_error = Some(EthereumWalletError::Unavailable);
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        let initial_limit = if let Some(service) = self.service.as_mut() {
            service.start_session_watch();
            let limit = service.current_session_limit();
            service.start_stream();
            self.fetching_selections = true;
            service.fetch_selections();
            limit
        } else {
            None
        };
        self.apply_session_limit(initial_limit);

        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn request_fetch_selections(&mut self) {
        if self.account_id.is_none() || self.fetching_selections || self.mutating_selections {
            return;
        }
        self.dialog_load_error = None;
        if let Some(service) = self.service.as_mut() {
            self.fetching_selections = true;
            service.fetch_selections();
        }
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_body_dirty();
        }
    }

    fn submit_add_address(&mut self) {
        if self.account_id.is_none() || self.fetching_selections || self.mutating_selections {
            return;
        }
        let Some(raw) = self.dialog.as_ref().map(|d| d.draft_address().clone()) else {
            return;
        };
        let canonical = match canonicalize_ethereum_address(&raw) {
            Ok(address) => address,
            Err(_) => {
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.set_notice(Some(DialogNotice::Error(DialogError::InvalidAddress)));
                }
                return;
            }
        };
        let Some(selections) = self.selections.as_ref() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::StreamUnavailable)));
            }
            return;
        };
        if selections.contains(&canonical) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::Duplicate)));
            }
            return;
        }
        let limit = self.effective_limit().unwrap_or_else(|| selections.limit());
        if selections.len() >= limit {
            let current = selections.len();
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::QuotaFull {
                    current,
                    limit,
                })));
            }
            return;
        }
        let Some(service) = self.service.as_mut() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::StreamUnavailable)));
            }
            return;
        };
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_notice(None);
            dialog.mark_body_dirty();
        }
        self.mutating_selections = true;
        service.add_selection(canonical);
    }

    fn submit_delete_address(&mut self, address: SmolStr) {
        if self.account_id.is_none() || self.fetching_selections || self.mutating_selections {
            return;
        }
        let Some(service) = self.service.as_mut() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::StreamUnavailable)));
            }
            return;
        };
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_notice(None);
            dialog.mark_body_dirty();
        }
        self.mutating_selections = true;
        service.delete_selection(address);
    }

    fn drain_service_updates(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let session_limits = service.drain_session_limits();
        let stream_events = service.drain_stream_events();
        let rpc_results = service.drain_rpc_results();

        for limit in session_limits {
            self.apply_session_limit(limit);
        }

        let mut should_resync = false;
        for event in stream_events {
            match event {
                WalletStreamEvent::Connecting => {
                    self.stream_active = false;
                    self.status_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                WalletStreamEvent::Active => {
                    self.stream_active = true;
                    self.stream_error = None;
                    self.status_dirty = true;
                    self.body_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                WalletStreamEvent::GapDetected => {
                    should_resync = true;
                }
                WalletStreamEvent::Transfer(transfer) => {
                    let event_id = transfer.event_id.clone();
                    if let Some(inserted_idx) = self.feed.push(transfer) {
                        if self.scroll_y > 0.5 && inserted_idx == 0 {
                            self.scroll_y += TRANSFER_ROW_HEIGHT_PX;
                        }
                        self.flash_event_id = Some(event_id);
                        self.body_dirty = true;
                        self.status_dirty = true;
                    }
                }
                WalletStreamEvent::Failed(error) => {
                    self.stream_active = false;
                    if error.is_entitlement_required() {
                        self.feed.clear();
                        self.selections = None;
                        self.monitored_set.clear();
                        self.warm_restored = false;
                    }
                    self.stream_error = Some(error);
                    self.toolbar_dirty = true;
                    self.body_dirty = true;
                    self.status_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
            }
        }

        for completion in rpc_results {
            match (completion.slot, completion.result) {
                (SelectionRpcSlot::Fetch, SelectionRpcOutput::Fetched(result)) => {
                    self.fetching_selections = false;
                    match result {
                        Ok(data) => {
                            if self
                                .stream_error
                                .as_ref()
                                .is_some_and(EthereumWalletError::is_entitlement_required)
                            {
                                continue;
                            }
                            self.dialog_load_error = None;
                            self.selection_error = None;
                            self.set_selections(Some(data));
                        }
                        Err(service_err) => {
                            let dialog_err = DialogError::Service(service_err.clone());
                            self.dialog_load_error = Some(dialog_err.clone());
                            if let Some(dialog) = self.dialog.as_mut() {
                                if self.selections.is_some() {
                                    dialog.set_notice(Some(DialogNotice::Error(dialog_err)));
                                } else {
                                    dialog.mark_body_dirty();
                                }
                            }
                            if self.selections.is_none() && self.selection_error.is_none() {
                                self.selection_error =
                                    Some(EthereumWalletError::from_service(service_err));
                                self.status_dirty = true;
                            }
                        }
                    }
                }
                (SelectionRpcSlot::Mutate, SelectionRpcOutput::Added { requested, outcome }) => {
                    self.mutating_selections = false;
                    match outcome {
                        MutationOutcome::Confirmed(selection) => {
                            let effective = self.effective_limit().unwrap_or_else(|| {
                                self.selections.as_ref().map_or(0, SelectionData::limit)
                            });
                            let updated = self.selections.as_ref().and_then(|current| {
                                current.with_added(&requested, selection, effective).ok()
                            });
                            match updated {
                                Some(next) => {
                                    self.set_selections(Some(next));
                                    if let Some(dialog) = self.dialog.as_mut() {
                                        dialog.clear_draft();
                                        dialog.set_notice(Some(DialogNotice::Added));
                                    }
                                }
                                None => {
                                    if let Some(dialog) = self.dialog.as_mut() {
                                        dialog.set_notice(Some(DialogNotice::Error(
                                            DialogError::InconsistentSelections,
                                        )));
                                    }
                                }
                            }
                        }
                        MutationOutcome::Rejected(err) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Error(DialogError::Service(
                                    err,
                                ))));
                            }
                        }
                        MutationOutcome::Unknown(unknown) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Error(DialogError::Unknown(
                                    unknown,
                                ))));
                            }
                        }
                    }
                }
                (SelectionRpcSlot::Mutate, SelectionRpcOutput::Deleted { requested, outcome }) => {
                    self.mutating_selections = false;
                    match outcome {
                        MutationOutcome::Confirmed(()) => {
                            let updated = self
                                .selections
                                .as_ref()
                                .map(|current| current.with_deleted(&requested));
                            match updated {
                                Some(next) => {
                                    self.set_selections(Some(next));
                                    if let Some(dialog) = self.dialog.as_mut() {
                                        dialog.set_notice(None);
                                    }
                                }
                                None => {
                                    if let Some(dialog) = self.dialog.as_mut() {
                                        dialog.set_notice(Some(DialogNotice::Error(
                                            DialogError::InconsistentSelections,
                                        )));
                                    }
                                }
                            }
                        }
                        MutationOutcome::Rejected(err) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Error(DialogError::Service(
                                    err,
                                ))));
                            }
                        }
                        MutationOutcome::Unknown(unknown) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Error(DialogError::Unknown(
                                    unknown,
                                ))));
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if should_resync {
            self.request_fetch_selections();
        }
    }

    fn apply_ui_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        if actions.is_empty() {
            return;
        }
        let mut next_scroll = self.scroll_y;
        let mut scroll_requested = false;
        for action in actions {
            match action {
                UiAction::OpenManageDialog => {
                    if self.account_id.is_some() && self.dialog.is_none() {
                        self.dialog = Some(ManageAddressesDialog::new());
                        if self.selections.is_none() && !self.fetching_selections {
                            self.request_fetch_selections();
                        }
                    }
                }
                UiAction::CloseManageDialog => {
                    if let Some(mut dialog) = self.dialog.take() {
                        dialog.close(&mut ctx.ui);
                    }
                }
                UiAction::RefreshSelections => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_notice(None);
                    }
                    self.request_fetch_selections();
                }
                UiAction::SetDraftAddress(value) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_draft_address(value);
                    }
                }
                UiAction::SubmitAddAddress => {
                    self.submit_add_address();
                }
                UiAction::DeleteAddress(address) => {
                    self.submit_delete_address(address);
                }
                UiAction::ScrollFeed(delta_y) => {
                    if delta_y.is_finite() {
                        next_scroll += delta_y;
                        scroll_requested = true;
                    }
                }
                UiAction::SetScrollY(next_y) => {
                    if next_y.is_finite() {
                        next_scroll = next_y;
                        scroll_requested = true;
                    }
                }
                UiAction::ScrollDialogAddresses(delta_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.scroll_list(delta_y);
                    }
                }
                UiAction::SetDialogScrollY(next_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_scroll_y(next_y);
                    }
                }
                UiAction::CopyText(text) => {
                    ctx.host.set_clipboard(&text);
                }
                UiAction::OpenUrl(url) => {
                    ctx.host.open_url(&url);
                }
            }
        }

        if scroll_requested && !self.feed.is_empty() {
            let prev = self.scroll_y;
            let vp_h = self.measured_feed_viewport_height(ctx);
            self.viewport_height = vp_h;
            let mut model = VirtualListModel::uniform(
                self.feed.len(),
                px(TRANSFER_ROW_HEIGHT_PX),
                px(vp_h.max(TRANSFER_ROW_HEIGHT_PX)),
            );
            model.scroll_by(next_scroll);
            self.scroll_y = model.scroll_y.value();
            if (self.scroll_y - prev).abs() > 1e-3 {
                self.body_dirty = true;
            }
        }
    }

    fn sync_layout_metrics(&mut self, ctx: &mut WidgetContext<'_>) {
        let viewport = ctx.ui.window.viewport();
        if viewport != self.last_viewport {
            self.last_viewport = viewport;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_shell_dirty();
            }
        }
        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let measured = geom.world_rect.size.height.value();
            if measured > 24.0 && (measured - self.viewport_height).abs() > 1.0 {
                let row_count = self.feed.len().max(1);
                let mut prev_model = VirtualListModel::uniform(
                    row_count,
                    px(TRANSFER_ROW_HEIGHT_PX),
                    px(self.viewport_height.max(TRANSFER_ROW_HEIGHT_PX)),
                );
                prev_model.scroll_by(self.scroll_y);
                let mut next_model = VirtualListModel::uniform(
                    row_count,
                    px(TRANSFER_ROW_HEIGHT_PX),
                    px(measured.max(TRANSFER_ROW_HEIGHT_PX)),
                );
                next_model.scroll_by(self.scroll_y);
                self.viewport_height = measured;
                if prev_model.visible_range() != next_model.visible_range() {
                    self.body_dirty = true;
                }
            }
        }
    }

    fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.status_dirty {
            let (status, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(status, has_content);
            self.status_dirty = false;
        }
        if self.toolbar_dirty {
            render_toolbar(
                &mut ctx.ui,
                ToolbarRenderState {
                    toolbar_slot: self.header_slot,
                    signed_in: self.account_id.is_some(),
                    monitored_count: self.selections.as_ref().map(SelectionData::len),
                    effective_limit: self.effective_limit(),
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.toolbar_dirty = false;
        }
        if self.body_dirty {
            let time_zone = ctx.host.current_time_zone(ctx.reactive);
            let vp_h = self.measured_feed_viewport_height(ctx);
            self.viewport_height = vp_h;
            let flash_event = self.flash_event_id.take();
            render_feed(
                &mut ctx.ui,
                FeedRenderState {
                    body_slot: self.body_slot,
                    feed: &self.feed,
                    monitored: &self.monitored_set,
                    scroll_y: &mut self.scroll_y,
                    viewport_height: px(vp_h),
                    time_zone,
                    flash_event_id: flash_event.as_deref(),
                    list_handle: &mut self.list_handle,
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.body_dirty = false;
        }

        if let Some(dialog) = self.dialog.as_ref()
            && dialog.is_externally_dismissed(&ctx.ui)
            && let Some(mut dialog) = self.dialog.take()
        {
            dialog.close(&mut ctx.ui);
        }

        if let Some(mut dialog) = self.dialog.take() {
            let render_ctx = DialogRenderContext {
                signed_in: self.account_id.is_some(),
                stream_ready: self.stream_active,
                selections: self.selections.as_ref(),
                effective_limit: self.effective_limit(),
                fetching: self.fetching_selections,
                mutating: self.mutating_selections,
                load_error: self.dialog_load_error.as_ref(),
                actions: &self.actions,
                dispatcher: &ctx.host.dispatcher,
                lang: &ctx.host.language,
            };
            dialog.sync_ui(&mut ctx.ui, &render_ctx);
            self.dialog = Some(dialog);
        }
    }
}

impl Widget for EthereumWalletWidget {
    type Config = EthereumWalletConfig;
    type Warm = EthereumWalletWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.ethereum_wallet"),
        "widget.names.ethereum_wallet",
        WidgetCategory::Wallets,
        IconName::Wallet,
        EthereumWalletConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.ethereum_wallet")
    .with_min_size(320.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let last_viewport = ctx.ui.window.viewport();

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let mut selections = None;
        let mut monitored_set = AHashSet::new();
        let mut session_limit = None;
        let mut session_limit_override = None;
        let mut feed = TransferFeed::new();
        let mut scroll_y = 0.0_f32;
        let mut warm_restored = false;
        if let Some(warm) = matching_warm {
            monitored_set = warm
                .selections
                .as_ref()
                .map(SelectionData::address_set)
                .unwrap_or_default();
            selections = warm.selections;
            session_limit = warm.session_limit;
            session_limit_override = warm.session_limit_override;
            feed = TransferFeed::from_items(warm.transfers);
            scroll_y = warm.scroll_y;
            warm_restored = true;
        }

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            source: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_viewport,
            selections,
            monitored_set,
            session_limit,
            session_limit_override,
            feed,
            flash_event_id: None,
            scroll_y,
            list_handle: None,
            viewport_height: DEFAULT_FEED_VIEWPORT_HEIGHT_PX,
            stream_active: false,
            warm_restored,
            fetching_selections: false,
            mutating_selections: false,
            stream_error: None,
            selection_error: None,
            dialog_load_error: None,
            dialog: None,
            toolbar_dirty: true,
            body_dirty: true,
            status_dirty: true,
        };

        widget.start_for_current_account(ctx, warm_restored);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.clear_account_data(ctx);
                self.start_for_current_account(ctx, false);
            }
        }

        if self.source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx, self.warm_restored);
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_lang != self.last_language || current_tz != self.last_time_zone {
            let lang_changed = current_lang != self.last_language;
            if lang_changed {
                self.list_handle = None;
            }
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                if lang_changed {
                    dialog.mark_shell_dirty();
                } else {
                    dialog.mark_body_dirty();
                }
            }
        }

        self.drain_service_updates();
        self.apply_ui_actions(ctx);
        self.sync_layout_metrics(ctx);
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        let preserve = self.selections.is_some() && !self.feed.is_empty();
        self.start_for_current_account(ctx, preserve);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let next_lang = ctx.host.language.current();
        if next_lang != self.last_language {
            self.list_handle = None;
        }
        self.last_language = next_lang;
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        if let Some(handle) = &self.list_handle {
            handle.sync_theme(ctx.ui.window, &ctx.ui.theme);
        }
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_shell_dirty();
        }
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        EthereumWalletConfig
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if self.selections.is_none() && self.feed.is_empty() {
            return None;
        }
        Some(EthereumWalletWarm {
            account_id,
            selections: self.selections.clone(),
            session_limit: self.session_limit,
            session_limit_override: self.session_limit_override,
            transfers: self.feed.to_vec(),
            scroll_y: self.scroll_y,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        self.list_handle = None;
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
