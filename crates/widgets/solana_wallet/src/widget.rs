use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashSet;
use i18n::locale::Locale;
use kytrix_model::{error::MutationOutcome, ports::KytrixDataSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{controls::virtual_list::VirtualListHandle, kit::icon::IconName, tree::NodeId};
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
    config::SolanaWalletConfig,
    dialog::{DialogSnapshot, ManageAddressesDialog},
    model::{
        SelectionData, SelectionFeedback, SessionQuota, SolanaWalletDataError, SolanaWalletError,
        SolanaWalletWarm, TransferFeed, empty_addresses_notice, logged_out_notice,
        validate_solana_address,
    },
    service::{SelectionRpcResult, SolanaWalletService, TransferStreamEvent},
    ui::{
        BodyRenderState, TRANSFER_ROW_HEIGHT, UiAction, UiActionQueue,
        clear_children_and_layout_cache, render_body, render_toolbar,
    },
};

pub struct SolanaWalletWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    config: SolanaWalletConfig,
    source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<SolanaWalletService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_viewport_size: (u32, u32),
    selections: Option<SelectionData>,
    monitored_set: AHashSet<SmolStr>,
    session_quota: Option<SessionQuota>,
    transfers: TransferFeed,
    pending_flashes: AHashSet<SmolStr>,
    stream_active: bool,
    selection_loading: bool,
    selection_mutating: bool,
    stream_error: Option<SolanaWalletError>,
    selection_error: Option<SolanaWalletError>,
    scroll_y: f32,
    list_handle: Option<VirtualListHandle>,
    dialog: Option<ManageAddressesDialog>,
    toolbar_dirty: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl SolanaWalletWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(SolanaWalletService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn effective_limit(&self) -> Option<usize> {
        let fetched = self.selections.as_ref().map(|data| data.limit);
        match (self.session_quota, fetched) {
            (Some(quota), Some(_)) if quota.revision > 1 => Some(quota.limit),
            (Some(quota), Some(fetched_limit)) => Some(quota.limit.min(fetched_limit)),
            (Some(quota), None) => Some(quota.limit),
            (None, Some(fetched_limit)) => Some(fetched_limit),
            (None, None) => None,
        }
    }

    fn monitored_quota_pair(&self) -> Option<(usize, usize)> {
        self.account_id.as_ref()?;
        let selections = self.selections.as_ref()?;
        let limit = self.effective_limit()?;
        Some((selections.selections.len(), limit))
    }

    fn has_displayable_content(&self) -> bool {
        let has_monitored = self
            .selections
            .as_ref()
            .is_some_and(|data| !data.selections.is_empty());
        has_monitored && (self.stream_active || !self.transfers.is_empty())
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.stream_error {
            let has_content = !error.is_entitlement_required() && self.has_displayable_content();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if let Some(error) = &self.selection_error {
            let has_content = !error.is_entitlement_required() && self.has_displayable_content();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if let Some(selections) = &self.selections {
            if selections.selections.is_empty() {
                return (
                    WidgetStatusState::Waiting(empty_addresses_notice(lang)),
                    false,
                );
            }
            return (WidgetStatusState::Ready, true);
        }
        if !self.transfers.is_empty() {
            return (WidgetStatusState::Ready, true);
        }
        if self.stream_active {
            (WidgetStatusState::Loading, false)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    fn rebuild_monitored_set(&mut self) {
        self.monitored_set = self
            .selections
            .as_ref()
            .map(SelectionData::address_set)
            .unwrap_or_default();
    }

    fn start_for_current_state(&mut self, ctx: &mut WidgetContext<'_>, preserve_warm: bool) {
        if let Some(service) = self.service.as_mut() {
            service.stop_all();
        }
        self.stream_active = false;
        self.stream_error = None;
        self.selection_error = None;
        self.selection_loading = false;
        self.selection_mutating = false;
        self.pending_flashes.clear();

        if !preserve_warm {
            self.selections = None;
            self.monitored_set.clear();
            self.transfers.clear();
            self.scroll_y = 0.0;
        }

        if self.account_id.is_none() {
            self.session_quota = None;
            if let Some(mut dialog) = self.dialog.take() {
                dialog.close(&mut ctx.ui);
            }
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            self.stream_error = Some(SolanaWalletError::Unavailable);
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_body_dirty();
            }
            return;
        }

        if let Some(service) = self.service.as_mut() {
            service.start_session_watch();
            if let Some(quota) = service.current_session_quota() {
                self.session_quota = Some(quota);
            }
            service.start_transfers();
        }

        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_body_dirty();
        }
    }

    fn request_fetch_selections(&mut self, ctx: &WidgetContext<'_>) {
        if self.account_id.is_none() || self.selection_loading || self.selection_mutating {
            return;
        }
        if !self.ensure_service(ctx) {
            self.selection_error = Some(SolanaWalletError::Unavailable);
            self.status_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_body_dirty();
            }
            return;
        }
        self.selection_loading = true;
        self.selection_error = None;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_feedback(None);
        }
        if let Some(service) = self.service.as_mut() {
            service.fetch_selections();
        }
    }

    fn drain_service_updates(&mut self, ctx: &WidgetContext<'_>) {
        let Some(service) = self.service.as_mut() else {
            return;
        };

        let quotas = service.drain_session_quotas();
        let stream_events = service.drain_transfer_events();
        let rpc_results = service.drain_rpc_results();

        for quota in quotas {
            if self.session_quota != quota {
                self.session_quota = quota;
                self.toolbar_dirty = true;
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.mark_body_dirty();
                }
            }
        }

        let mut should_fetch_selections = false;
        for event in stream_events {
            match event {
                TransferStreamEvent::Connecting => {
                    self.stream_active = false;
                    self.status_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                TransferStreamEvent::Active => {
                    self.stream_active = true;
                    self.stream_error = None;
                    if self.selections.is_none() || self.dialog.is_some() {
                        should_fetch_selections = true;
                    }
                    self.status_dirty = true;
                    self.body_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                TransferStreamEvent::GapDetected => {
                    should_fetch_selections = true;
                }
                TransferStreamEvent::Transfer(transfer) => {
                    let event_id = transfer.event_id.clone();
                    if self.transfers.push(transfer) {
                        if self.scroll_y > 0.5 {
                            self.scroll_y += TRANSFER_ROW_HEIGHT;
                        }
                        self.pending_flashes.insert(event_id);
                        self.body_dirty = true;
                        self.status_dirty = true;
                    }
                }
                TransferStreamEvent::Failed(error) => {
                    self.stream_active = false;
                    if error.is_entitlement_required() {
                        self.transfers.clear();
                        self.selections = None;
                        self.monitored_set.clear();
                        self.body_dirty = true;
                        self.toolbar_dirty = true;
                    }
                    self.stream_error = Some(error);
                    self.status_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
            }
        }

        for completion in rpc_results {
            match completion.result {
                SelectionRpcResult::Fetched(result) => {
                    self.selection_loading = false;
                    match result {
                        Ok(data) => {
                            self.selections = Some(data);
                            self.rebuild_monitored_set();
                            self.selection_error = None;
                            self.toolbar_dirty = true;
                            self.body_dirty = true;
                            self.status_dirty = true;
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.mark_body_dirty();
                            }
                        }
                        Err(error) => {
                            if error.is_entitlement_required() {
                                self.transfers.clear();
                                self.selections = None;
                                self.monitored_set.clear();
                                self.body_dirty = true;
                                self.toolbar_dirty = true;
                            }
                            self.selection_error = Some(error.clone());
                            self.status_dirty = true;
                            if let Some(dialog) = self.dialog.as_mut() {
                                if self.selections.is_some() {
                                    dialog.set_feedback(Some(SelectionFeedback::Service(error)));
                                } else {
                                    dialog.mark_body_dirty();
                                }
                            }
                        }
                    }
                }
                SelectionRpcResult::Added { requested, outcome } => {
                    self.selection_mutating = false;
                    let limit = self.effective_limit().unwrap_or(0);
                    let feedback = match outcome {
                        MutationOutcome::Confirmed(selection) => {
                            match self.selections.as_ref().and_then(|current| {
                                current.with_added(&requested, selection, limit).ok()
                            }) {
                                Some(updated) => {
                                    self.selections = Some(updated);
                                    self.rebuild_monitored_set();
                                    self.selection_error = None;
                                    self.toolbar_dirty = true;
                                    self.body_dirty = true;
                                    self.status_dirty = true;
                                    if let Some(dialog) = self.dialog.as_mut() {
                                        dialog.clear_input();
                                    }
                                    Some(SelectionFeedback::Added)
                                }
                                None => Some(SelectionFeedback::Inconsistent(
                                    SolanaWalletDataError::InconsistentSelections,
                                )),
                            }
                        }
                        MutationOutcome::Rejected(err) => Some(SelectionFeedback::Rejected(err)),
                        MutationOutcome::Unknown(unknown) => {
                            Some(SelectionFeedback::Unknown(unknown))
                        }
                    };
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_feedback(feedback);
                    }
                }
                SelectionRpcResult::Deleted { requested, outcome } => {
                    self.selection_mutating = false;
                    let feedback = match outcome {
                        MutationOutcome::Confirmed(()) => {
                            match self
                                .selections
                                .as_ref()
                                .map(|current| current.with_deleted(&requested))
                            {
                                Some(updated) => {
                                    self.selections = Some(updated);
                                    self.rebuild_monitored_set();
                                    self.toolbar_dirty = true;
                                    self.body_dirty = true;
                                    self.status_dirty = true;
                                    None
                                }
                                None => Some(SelectionFeedback::Inconsistent(
                                    SolanaWalletDataError::InconsistentSelections,
                                )),
                            }
                        }
                        MutationOutcome::Rejected(err) => Some(SelectionFeedback::Rejected(err)),
                        MutationOutcome::Unknown(unknown) => {
                            Some(SelectionFeedback::Unknown(unknown))
                        }
                    };
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_feedback(feedback);
                    }
                }
            }
        }

        if should_fetch_selections && !self.selection_loading && !self.selection_mutating {
            self.request_fetch_selections(ctx);
        }
    }

    fn process_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                UiAction::OpenManageDialog => self.open_dialog(ctx),
                UiAction::CloseManageDialog => self.close_dialog(ctx),
                UiAction::SetAddressInput(text) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_input_text(text);
                    }
                }
                UiAction::SubmitAddAddress => self.submit_add_address(ctx),
                UiAction::DeleteAddress(address) => self.submit_delete_address(address, ctx),
                UiAction::RefreshSelections => self.request_fetch_selections(ctx),
                UiAction::ScrollBody(delta_y) => {
                    if delta_y.is_finite() && delta_y != 0.0 {
                        let next = (self.scroll_y + delta_y).max(0.0);
                        if (next - self.scroll_y).abs() > 0.25 {
                            self.scroll_y = next;
                            self.body_dirty = true;
                        }
                    }
                }
                UiAction::SetScrollY(next_y) => {
                    if next_y.is_finite() {
                        let next = next_y.max(0.0);
                        if (next - self.scroll_y).abs() > 0.25 {
                            self.scroll_y = next;
                            self.body_dirty = true;
                        }
                    }
                }
                UiAction::ScrollDialogList(delta_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.scroll_list(delta_y);
                    }
                }
                UiAction::SetDialogScrollY(next_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_scroll_y(next_y);
                    }
                }
                UiAction::OpenUrl(url) => {
                    ctx.host.open_url(url.as_str());
                }
                UiAction::CopyAddress(address) => {
                    ctx.host.set_clipboard(address.as_str());
                }
            }
        }
    }

    fn open_dialog(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() || self.dialog.is_some() {
            return;
        }
        self.dialog = Some(ManageAddressesDialog::new());
        self.request_fetch_selections(ctx);
    }

    fn close_dialog(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
    }

    fn submit_add_address(&mut self, ctx: &WidgetContext<'_>) {
        if self.account_id.is_none() || self.selection_loading || self.selection_mutating {
            return;
        }
        let Some(raw_input) = self
            .dialog
            .as_ref()
            .map(|dialog| SmolStr::new(dialog.input_text()))
        else {
            return;
        };
        let validated = match validate_solana_address(raw_input.as_str()) {
            Ok(address) => address,
            Err(err) => {
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.set_feedback(Some(SelectionFeedback::Validation(err)));
                }
                return;
            }
        };
        let Some(selections) = self.selections.as_ref() else {
            return;
        };
        if selections.contains(validated.as_str()) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_feedback(Some(SelectionFeedback::Duplicate));
            }
            return;
        }
        let effective_limit = self.effective_limit().unwrap_or(selections.limit);
        if selections.selections.len() >= effective_limit {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_feedback(Some(SelectionFeedback::QuotaFull));
            }
            return;
        }
        if !self.ensure_service(ctx) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_feedback(Some(SelectionFeedback::Service(
                    SolanaWalletError::Unavailable,
                )));
            }
            return;
        }
        self.selection_mutating = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_feedback(None);
        }
        if let Some(service) = self.service.as_mut() {
            service.add_selection(validated);
        }
    }

    fn submit_delete_address(&mut self, address: SmolStr, ctx: &WidgetContext<'_>) {
        if self.account_id.is_none()
            || self.selection_loading
            || self.selection_mutating
            || self.selections.is_none()
        {
            return;
        }
        if !self.ensure_service(ctx) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_feedback(Some(SelectionFeedback::Service(
                    SolanaWalletError::Unavailable,
                )));
            }
            return;
        }
        self.selection_mutating = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_feedback(None);
        }
        if let Some(service) = self.service.as_mut() {
            service.delete_selection(address);
        }
    }

    fn sync_viewport_size(&mut self, ctx: &WidgetContext<'_>) {
        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let w = geom.world_rect.size.width.value().round().max(0.0) as u32;
            let h = geom.world_rect.size.height.value().round().max(0.0) as u32;
            if w > 0 && h > 0 && (w, h) != self.last_viewport_size {
                self.last_viewport_size = (w, h);
                self.body_dirty = true;
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.mark_theme_or_locale_dirty();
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
                self.header_slot,
                self.account_id.is_none(),
                self.monitored_quota_pair(),
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
            self.toolbar_dirty = false;
        }
        if self.body_dirty {
            let mut body_state = BodyRenderState {
                transfers: self.transfers.items(),
                monitored: &self.monitored_set,
                time_zone: self.last_time_zone,
                scroll_y: &mut self.scroll_y,
                pending_flashes: &self.pending_flashes,
                list_handle: &mut self.list_handle,
                actions: &self.actions,
                dispatcher: &ctx.host.dispatcher,
                lang: &ctx.host.language,
            };
            render_body(&mut ctx.ui, self.body_slot, &mut body_state);
            self.pending_flashes.clear();
            self.body_dirty = false;
        }
        let effective_limit = self.effective_limit();
        let signed_in = self.account_id.is_some();
        let stream_active = self.stream_active;
        let selections = self.selections.as_ref();
        let loading = self.selection_loading;
        let mutating = self.selection_mutating;
        let load_error = self.selection_error.as_ref().or(self.stream_error.as_ref());
        if let Some(dialog) = self.dialog.as_mut() {
            let snapshot = DialogSnapshot {
                signed_in,
                stream_active,
                selections,
                effective_limit,
                loading,
                mutating,
                load_error,
            };
            dialog.sync_ui(
                &mut ctx.ui,
                &snapshot,
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
        }
    }
}

impl Widget for SolanaWalletWidget {
    type Config = SolanaWalletConfig;
    type Warm = SolanaWalletWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.solana_wallet"),
        "widget.names.solana_wallet",
        WidgetCategory::Wallets,
        IconName::Wallet,
        SolanaWalletConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.solana_wallet")
    .with_min_size(260.0, 180.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));

        let mut selections = None;
        let mut session_quota = None;
        let mut transfers = TransferFeed::with_capacity();
        let has_warm = matching_warm.is_some();
        if let Some(warm) = matching_warm {
            selections = warm.selections;
            session_quota = warm.session_quota;
            transfers = TransferFeed::from_items(warm.transfers);
        }
        let monitored_set = selections
            .as_ref()
            .map(SelectionData::address_set)
            .unwrap_or_default();

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            config: init.config,
            source: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_viewport_size: (0, 0),
            selections,
            monitored_set,
            session_quota,
            transfers,
            pending_flashes: AHashSet::new(),
            stream_active: false,
            selection_loading: false,
            selection_mutating: false,
            stream_error: None,
            selection_error: None,
            scroll_y: 0.0,
            list_handle: None,
            dialog: None,
            toolbar_dirty: true,
            body_dirty: true,
            status_dirty: true,
        };

        widget.start_for_current_state(ctx, has_warm);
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
                self.start_for_current_state(ctx, false);
            }
        }

        if self.source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_state(ctx, false);
        }

        let current_lang = ctx.host.language.current();
        if current_lang != self.last_language {
            self.last_language = current_lang;
            self.list_handle = None;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_theme_or_locale_dirty();
            }
        }

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            self.body_dirty = true;
        }

        self.sync_viewport_size(ctx);
        self.drain_service_updates(ctx);
        self.process_actions(ctx);
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_current_state(ctx, false);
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
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_theme_or_locale_dirty();
        }
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if self.selections.is_none() && self.transfers.is_empty() {
            return None;
        }
        Some(SolanaWalletWarm {
            account_id,
            selections: self.selections.clone(),
            session_quota: self.session_quota,
            transfers: self.transfers.items().to_vec(),
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.list_handle = None;
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
