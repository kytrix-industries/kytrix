use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::{AHashMap, AHashSet};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{XStreamEvent, XUserProfile},
    error::MutationOutcome,
    ports::{KytrixDataSource, MediaStore},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::virtual_list::VirtualListHandle,
    kit::icon::IconName,
    math::{LogicalSize, px},
    text::shaper::TextShaper,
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
    config::XFeedConfig,
    dialog::{DialogRenderContext, ManageAccountsDialog},
    model::{
        DialogError, DialogNotice, EntitlementQuota, MediaEntry, SelectionData, TweetFeed,
        XFeedError, XFeedWarm, empty_accounts_notice, logged_out_notice, push_plausible_url,
        retain_unnamed_hints, valid_search_query,
    },
    service::{EntitlementSnapshot, MediaUpdate, TimelineEvent, XRpcOutput, XRpcSlot, XService},
    ui::{
        DEFAULT_FEED_VIEWPORT_HEIGHT_PX, DEFAULT_FEED_VIEWPORT_WIDTH_PX, FeedRenderState,
        ToolbarRenderState, UiAction, UiActionQueue, build_feed_virtual_model,
        clear_children_and_layout_cache, estimate_tweet_row_height, render_feed, render_toolbar,
    },
};

pub struct XFeedWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    source: Option<Arc<dyn KytrixDataSource>>,
    media_store: Option<Arc<dyn MediaStore>>,
    service: Option<XService>,
    actions: UiActionQueue,
    shaper: Option<TextShaper>,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_viewport: LogicalSize,
    selections: Option<SelectionData>,
    hints: AHashMap<SmolStr, SmolStr>,
    session_quota: Option<EntitlementQuota>,
    session_quota_override: Option<EntitlementQuota>,
    feed: TweetFeed,
    media: AHashMap<SmolStr, MediaEntry>,
    flash_tweet_id: Option<SmolStr>,
    scroll_y: f32,
    list_handle: Option<VirtualListHandle>,
    viewport_width: f32,
    viewport_height: f32,
    stream_active: bool,
    history_loaded: bool,
    warm_restored: bool,
    fetching_selections: bool,
    searching_users: bool,
    mutating_selections: bool,
    error: Option<XFeedError>,
    error_from_selections: bool,
    dialog_load_error: Option<DialogError>,
    search_results: Option<Arc<[XUserProfile]>>,
    search_error: Option<DialogError>,
    dialog: Option<ManageAccountsDialog>,
    toolbar_dirty: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl XFeedWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.media_store.is_none()
            && let Some(store) = ctx.host.service::<dyn MediaStore>()
        {
            if let Some(service) = self.service.as_mut() {
                service.set_media_store(Arc::clone(&store));
            }
            self.media_store = Some(store);
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(XService::new(
                Arc::clone(source),
                self.media_store.clone(),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn effective_limit(&self) -> Option<usize> {
        if let Some(override_quota) = self.session_quota_override {
            return match override_quota {
                EntitlementQuota::Limited(limit) => Some(limit as usize),
                EntitlementQuota::Unlimited => None,
            };
        }
        match (
            self.session_quota,
            self.selections.as_ref().map(SelectionData::limit),
        ) {
            (Some(EntitlementQuota::Unlimited), _) => None,
            (Some(EntitlementQuota::Limited(session_lim)), Some(resp_lim)) => {
                Some((session_lim as usize).min(resp_lim))
            }
            (Some(EntitlementQuota::Limited(session_lim)), None) => Some(session_lim as usize),
            (None, Some(resp_lim)) => Some(resp_lim),
            (None, None) => None,
        }
    }

    fn apply_entitlements(&mut self, snapshot: Option<EntitlementSnapshot>) {
        let Some(snapshot) = snapshot else {
            return;
        };
        let Some(quota) = snapshot.quota else {
            return;
        };
        let changed = if snapshot.revision > 1 {
            let prev = self.session_quota_override;
            self.session_quota = Some(quota);
            self.session_quota_override = Some(quota);
            prev != self.session_quota_override
        } else {
            let prev = self.session_quota;
            self.session_quota = Some(quota);
            prev != self.session_quota
        };
        if changed {
            self.toolbar_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_body_dirty();
            }
        }
    }

    fn set_selections(&mut self, data: Option<SelectionData>) {
        if let Some(sel) = data.as_ref() {
            self.hints = retain_unnamed_hints(&self.hints, sel.selections());
        } else {
            self.hints.clear();
        }
        self.selections = data;
        self.ensure_media_requests();
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_body_dirty();
        }
    }

    fn ensure_media_requests(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let mut urls = self.feed.media_urls();
        let mut seen: AHashSet<SmolStr> = urls.iter().cloned().collect();
        if let Some(selections) = self.selections.as_ref() {
            for selection in selections.selections() {
                if let Some(profile) = selection.profile.as_ref() {
                    push_plausible_url(profile.avatar_url.as_str(), &mut urls, &mut seen);
                }
            }
        }
        if let Some(results) = self.search_results.as_ref() {
            for profile in results.iter() {
                push_plausible_url(profile.avatar_url.as_str(), &mut urls, &mut seen);
            }
        }
        for url in urls {
            if !self.media.contains_key(&url) {
                let entry = if service.request_media(url.clone()) {
                    MediaEntry::Loading
                } else {
                    MediaEntry::Failed
                };
                self.media.insert(url, entry);
            }
        }
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = !error.is_entitlement_required() && !self.feed.is_empty();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.warm_restored || !self.feed.is_empty() {
            return (WidgetStatusState::Ready, true);
        }
        if let Some(data) = &self.selections {
            if data.is_empty() {
                return (WidgetStatusState::Waiting(empty_accounts_notice()), false);
            }
            if self.stream_active || self.history_loaded {
                return (WidgetStatusState::Ready, true);
            }
        } else if self.history_loaded && self.stream_active && !self.fetching_selections {
            return (WidgetStatusState::Ready, true);
        }
        (WidgetStatusState::Connecting, false)
    }

    fn measured_feed_viewport(&self, ctx: &WidgetContext<'_>) -> (f32, f32) {
        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if w > 40.0 && h > 24.0 {
                return (w, h);
            }
        }
        let est_w = (ctx.ui.window.viewport().width.value() - 16.0).max(240.0);
        let est_h = (ctx.ui.window.viewport().height.value() - 48.0).max(160.0);
        (
            if est_w > 40.0 {
                est_w
            } else {
                DEFAULT_FEED_VIEWPORT_WIDTH_PX
            },
            if est_h > 24.0 {
                est_h
            } else {
                DEFAULT_FEED_VIEWPORT_HEIGHT_PX
            },
        )
    }

    fn clear_account_data(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        self.selections = None;
        self.hints.clear();
        self.session_quota = None;
        self.session_quota_override = None;
        self.feed.clear();
        self.media.clear();
        self.flash_tweet_id = None;
        self.scroll_y = 0.0;
        self.stream_active = false;
        self.history_loaded = false;
        self.warm_restored = false;
        self.fetching_selections = false;
        self.searching_users = false;
        self.mutating_selections = false;
        self.error = None;
        self.error_from_selections = false;
        self.dialog_load_error = None;
        self.search_results = None;
        self.search_error = None;
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>, preserve_warm: bool) {
        if let Some(service) = self.service.as_mut() {
            service.stop_all();
        }
        self.error = None;
        self.error_from_selections = false;
        self.dialog_load_error = None;
        self.search_error = None;
        self.stream_active = false;
        self.history_loaded = false;
        self.fetching_selections = false;
        self.searching_users = false;
        self.mutating_selections = false;
        self.flash_tweet_id = None;

        if self.account_id.is_none() {
            self.clear_account_data(ctx);
            return;
        }

        if !preserve_warm {
            self.warm_restored = false;
            self.selections = None;
            self.hints.clear();
            self.feed.clear();
            self.media.clear();
            self.search_results = None;
            self.scroll_y = 0.0;
        } else {
            self.media.clear();
        }

        if !self.ensure_service(ctx) {
            self.error = Some(XFeedError::Unavailable);
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        let initial_entitlements = if let Some(service) = self.service.as_mut() {
            service.start_entitlements_watch();
            let snapshot = service.current_entitlements();
            service.start_timeline();
            snapshot
        } else {
            None
        };
        self.apply_entitlements(initial_entitlements);
        if preserve_warm {
            self.ensure_media_requests();
        }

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

    fn submit_search(&mut self) {
        if self.account_id.is_none() || self.searching_users || self.mutating_selections {
            return;
        }
        let Some(raw_query) = self.dialog.as_ref().map(|d| d.search_query().clone()) else {
            return;
        };
        if !valid_search_query(raw_query.as_str()) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::InvalidSearchQuery)));
            }
            return;
        }
        let Some(service) = self.service.as_mut() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::StreamUnavailable)));
            }
            return;
        };
        self.searching_users = true;
        self.search_error = None;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_notice(None);
            dialog.mark_body_dirty();
        }
        let trimmed = SmolStr::new(raw_query.trim());
        service.search_users(trimmed);
    }

    fn submit_add_account(&mut self, username: SmolStr) {
        if self.account_id.is_none() || self.fetching_selections || self.mutating_selections {
            return;
        }
        let Some(selections) = self.selections.as_ref() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::StreamUnavailable)));
            }
            return;
        };
        if selections.contains_username(username.as_str(), &self.hints) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::AlreadyMonitored)));
            }
            return;
        }
        if let Some(limit) = self.effective_limit()
            && selections.len() >= limit
        {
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
        self.mutating_selections = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_notice(None);
            dialog.mark_body_dirty();
        }
        service.add_selection(username);
    }

    fn submit_delete_account(&mut self, x_user_id: SmolStr) {
        if self.account_id.is_none() || self.fetching_selections || self.mutating_selections {
            return;
        }
        let Some(service) = self.service.as_mut() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.set_notice(Some(DialogNotice::Error(DialogError::StreamUnavailable)));
            }
            return;
        };
        self.mutating_selections = true;
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.set_notice(None);
            dialog.mark_body_dirty();
        }
        service.delete_selection(x_user_id);
    }

    fn drain_service_updates(&mut self) {
        let (entitlements, stream_events, rpc_results, media_updates) = {
            let Some(service) = self.service.as_mut() else {
                return;
            };
            (
                service.drain_entitlements(),
                service.drain_stream_events(),
                service.drain_rpc_results(),
                service.drain_media_updates(),
            )
        };

        for snapshot in entitlements {
            self.apply_entitlements(snapshot);
        }

        let mut need_media_scan = false;

        for event in stream_events {
            match event {
                TimelineEvent::Connecting => {
                    self.stream_active = false;
                    self.status_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                TimelineEvent::Subscribed => {
                    if !self.fetching_selections {
                        self.fetching_selections = true;
                        self.dialog_load_error = None;
                        if let Some(service) = self.service.as_mut() {
                            service.fetch_selections();
                        }
                    }
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                TimelineEvent::History(batch) => {
                    self.history_loaded = true;
                    let changed = self.feed.accept_batch(batch);
                    if changed {
                        need_media_scan = true;
                        self.body_dirty = true;
                    }
                    self.status_dirty = true;
                }
                TimelineEvent::Active => {
                    self.stream_active = true;
                    if !self.error_from_selections {
                        self.error = None;
                    }
                    self.status_dirty = true;
                    self.body_dirty = true;
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                TimelineEvent::Event(sub_event) => match sub_event {
                    XStreamEvent::Profile(profile) => {
                        let changed = self.feed.upsert_profile(profile);
                        let pruned = self.feed.prune_profiles();
                        if changed || pruned {
                            need_media_scan = true;
                            self.body_dirty = true;
                        }
                    }
                    XStreamEvent::Post(post) => {
                        let post_id = post.post_id.clone();
                        if let Some(inserted_idx) = self.feed.push(post) {
                            let _ = self.feed.prune_profiles();
                            if self.scroll_y > 0.5
                                && inserted_idx == 0
                                && let Some(item) = self.feed.get(0)
                            {
                                self.scroll_y +=
                                    estimate_tweet_row_height(item, self.viewport_width);
                            }
                            self.flash_tweet_id = Some(post_id);
                            need_media_scan = true;
                            self.body_dirty = true;
                            self.status_dirty = true;
                        }
                    }
                },
                TimelineEvent::Failed(error) => {
                    self.stream_active = false;
                    if error.is_entitlement_required() {
                        self.feed.clear();
                        self.selections = None;
                        self.hints.clear();
                        self.warm_restored = false;
                        self.fetching_selections = false;
                        if let Some(service) = self.service.as_mut() {
                            service.cancel_selections_fetch();
                        }
                    }
                    self.error = Some(error);
                    self.error_from_selections = false;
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
                (XRpcSlot::FetchSelections, XRpcOutput::Selections(result)) => {
                    self.fetching_selections = false;
                    match result {
                        Ok(data) => {
                            self.dialog_load_error = None;
                            if self.error_from_selections {
                                self.error = None;
                                self.error_from_selections = false;
                            }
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
                            if self.selections.is_none() && self.error.is_none() {
                                self.error = Some(XFeedError::Service(service_err));
                                self.error_from_selections = true;
                                self.status_dirty = true;
                            }
                        }
                    }
                }
                (XRpcSlot::SearchUsers, XRpcOutput::SearchUsers { result, .. }) => {
                    self.searching_users = false;
                    match result {
                        Ok(profiles) => {
                            self.search_error = None;
                            self.search_results = Some(profiles);
                            need_media_scan = true;
                        }
                        Err(service_err) => {
                            self.search_results = None;
                            self.search_error = Some(DialogError::Service(service_err));
                        }
                    }
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.mark_body_dirty();
                    }
                }
                (XRpcSlot::MutateSelection, XRpcOutput::Added { username, outcome }) => {
                    self.mutating_selections = false;
                    match outcome {
                        MutationOutcome::Confirmed(selection) => {
                            if selection.profile.is_none() {
                                self.hints.insert(selection.x_user_id.clone(), username);
                            }
                            let updated = self
                                .selections
                                .as_ref()
                                .map(|current| current.with_added(selection));
                            if let Some(next) = updated {
                                self.set_selections(Some(next));
                            }
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Added));
                            }
                        }
                        MutationOutcome::Rejected(service_err) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Error(DialogError::Service(
                                    service_err,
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
                (XRpcSlot::MutateSelection, XRpcOutput::Deleted { x_user_id, outcome }) => {
                    self.mutating_selections = false;
                    match outcome {
                        MutationOutcome::Confirmed(()) => {
                            self.hints.remove(&x_user_id);
                            let updated = self
                                .selections
                                .as_ref()
                                .map(|current| current.with_deleted(x_user_id.as_str()));
                            if let Some(next) = updated {
                                self.set_selections(Some(next));
                            }
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(None);
                            }
                        }
                        MutationOutcome::Rejected(service_err) => {
                            if let Some(dialog) = self.dialog.as_mut() {
                                dialog.set_notice(Some(DialogNotice::Error(DialogError::Service(
                                    service_err,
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

        let mut media_changed = false;
        for update in media_updates {
            match update {
                MediaUpdate::Loading(url) => {
                    if !matches!(self.media.get(&url), Some(MediaEntry::Loading)) {
                        self.media.insert(url, MediaEntry::Loading);
                        media_changed = true;
                    }
                }
                MediaUpdate::Ready {
                    url,
                    resource_id,
                    image,
                } => {
                    self.media
                        .insert(url, MediaEntry::Ready { resource_id, image });
                    media_changed = true;
                }
                MediaUpdate::Failed(url) => {
                    self.media.insert(url, MediaEntry::Failed);
                    media_changed = true;
                }
            }
        }
        if media_changed {
            self.body_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_body_dirty();
            }
        }

        if need_media_scan {
            self.ensure_media_requests();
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
                        self.dialog = Some(ManageAccountsDialog::new());
                        if self.selections.is_none() && !self.fetching_selections {
                            self.request_fetch_selections();
                        }
                    }
                }
                UiAction::CloseManageDialog => {
                    if let Some(mut dialog) = self.dialog.take() {
                        dialog.close(&mut ctx.ui);
                    }
                    self.searching_users = false;
                    self.search_results = None;
                    self.search_error = None;
                }
                UiAction::SelectDialogPage(page) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_page(page);
                    }
                }
                UiAction::RefreshSelections => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_notice(None);
                    }
                    self.request_fetch_selections();
                }
                UiAction::SetFilterText(value) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_filter_text(value);
                    }
                }
                UiAction::SetSearchQuery(value) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_search_query(value);
                    }
                    self.search_results = None;
                    self.search_error = None;
                }
                UiAction::SubmitSearch => {
                    self.submit_search();
                }
                UiAction::AddAccount(username) => {
                    self.submit_add_account(username);
                }
                UiAction::DeleteAccount(x_user_id) => {
                    self.submit_delete_account(x_user_id);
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
                UiAction::ScrollDialogMonitored(delta_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.scroll_monitored(delta_y);
                    }
                }
                UiAction::SetDialogMonitoredScrollY(next_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_monitored_scroll_y(next_y);
                    }
                }
                UiAction::ScrollDialogResults(delta_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.scroll_results(delta_y);
                    }
                }
                UiAction::SetDialogResultsScrollY(next_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_results_scroll_y(next_y);
                    }
                }
                UiAction::RetryMedia(url) => {
                    let entry = if self
                        .service
                        .as_mut()
                        .is_some_and(|service| service.retry_media(url.clone()))
                    {
                        MediaEntry::Loading
                    } else {
                        MediaEntry::Failed
                    };
                    self.media.insert(url, entry);
                    self.body_dirty = true;
                }
                UiAction::OpenUrl(url) => {
                    ctx.host.open_url(url.as_str());
                }
                UiAction::ClickTweetText {
                    node,
                    position,
                    links,
                    fallback_url,
                } => {
                    let shaper = self.shaper.get_or_insert_with(TextShaper::new);
                    let target = ctx
                        .ui
                        .window
                        .text_byte_index_at(node, position, shaper)
                        .and_then(|byte| {
                            links
                                .iter()
                                .find(|link| link.range.contains(&byte))
                                .map(|link| link.url.as_str())
                        })
                        .unwrap_or(fallback_url.as_str());
                    ctx.host.open_url(target);
                }
            }
        }

        if scroll_requested && !self.feed.is_empty() {
            let prev = self.scroll_y;
            let (vp_w, vp_h) = self.measured_feed_viewport(ctx);
            self.viewport_width = vp_w;
            self.viewport_height = vp_h;
            let mut model = build_feed_virtual_model(&self.feed, vp_w, px(vp_h));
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
            self.body_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_shell_dirty();
            }
        }
        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let measured_w = geom.world_rect.size.width.value();
            let measured_h = geom.world_rect.size.height.value();
            if measured_w > 40.0
                && measured_h > 24.0
                && ((measured_w - self.viewport_width).abs() > 4.0
                    || (measured_h - self.viewport_height).abs() > 2.0)
            {
                let mut prev_model = build_feed_virtual_model(
                    &self.feed,
                    self.viewport_width,
                    px(self.viewport_height),
                );
                prev_model.scroll_by(self.scroll_y);
                let mut next_model =
                    build_feed_virtual_model(&self.feed, measured_w, px(measured_h));
                next_model.scroll_by(self.scroll_y);
                let width_changed = (measured_w - self.viewport_width).abs() > 4.0;
                self.viewport_width = measured_w;
                self.viewport_height = measured_h;
                if width_changed || prev_model.visible_range() != next_model.visible_range() {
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
            let (vp_w, vp_h) = self.measured_feed_viewport(ctx);
            self.viewport_width = vp_w;
            self.viewport_height = vp_h;
            let flash_tweet = self.flash_tweet_id.take();
            render_feed(
                &mut ctx.ui,
                FeedRenderState {
                    body_slot: self.body_slot,
                    feed: &self.feed,
                    media: &self.media,
                    scroll_y: &mut self.scroll_y,
                    viewport_width: vp_w,
                    viewport_height: px(vp_h),
                    time_zone,
                    flash_tweet_id: flash_tweet.as_deref(),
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
                stream_ready: self.stream_active || self.history_loaded,
                selections: self.selections.as_ref(),
                effective_limit: self.effective_limit(),
                hints: &self.hints,
                media: &self.media,
                fetching: self.fetching_selections,
                searching: self.searching_users,
                mutating: self.mutating_selections,
                load_error: self.dialog_load_error.as_ref(),
                search_results: self.search_results.as_ref(),
                search_error: self.search_error.as_ref(),
                actions: &self.actions,
                dispatcher: &ctx.host.dispatcher,
                lang: &ctx.host.language,
            };
            dialog.sync_ui(&mut ctx.ui, &render_ctx);
            self.dialog = Some(dialog);
        }
    }
}

impl Widget for XFeedWidget {
    type Config = XFeedConfig;
    type Warm = XFeedWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.x_feed"),
        "widget.names.x_feed",
        WidgetCategory::Intelligence,
        IconName::Globe,
        XFeedConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.x_feed")
    .with_min_size(340.0, 220.0);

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
        let mut session_quota = None;
        let mut session_quota_override = None;
        let mut feed = TweetFeed::new();
        let mut scroll_y = 0.0_f32;
        let mut warm_restored = false;
        if let Some(warm) = matching_warm {
            selections = warm.selections;
            session_quota = warm.session_quota;
            session_quota_override = warm.session_quota_override;
            feed = TweetFeed::from_warm(warm.tweets, warm.profiles);
            scroll_y = warm.scroll_y;
            warm_restored = true;
        }

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            source: None,
            media_store: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            shaper: None,
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_viewport,
            selections,
            hints: AHashMap::new(),
            session_quota,
            session_quota_override,
            feed,
            media: AHashMap::new(),
            flash_tweet_id: None,
            scroll_y,
            list_handle: None,
            viewport_width: DEFAULT_FEED_VIEWPORT_WIDTH_PX,
            viewport_height: DEFAULT_FEED_VIEWPORT_HEIGHT_PX,
            stream_active: false,
            history_loaded: false,
            warm_restored,
            fetching_selections: false,
            searching_users: false,
            mutating_selections: false,
            error: None,
            error_from_selections: false,
            dialog_load_error: None,
            search_results: None,
            search_error: None,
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
                self.start_for_current_account(ctx, false);
            }
        }

        if self.source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            let preserve_warm = self.warm_restored || !self.feed.is_empty();
            self.start_for_current_account(ctx, preserve_warm);
        }

        let current_lang = ctx.host.language.current();
        if current_lang != self.last_language {
            self.last_language = current_lang;
            self.list_handle = None;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.mark_shell_dirty();
            }
        }

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            self.body_dirty = true;
        }

        self.sync_layout_metrics(ctx);
        self.drain_service_updates();
        self.apply_ui_actions(ctx);
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.account_id = ctx.host.account.current();
        self.last_account_gen = ctx.host.account.generation();
        let preserve_warm = !self.feed.is_empty();
        self.start_for_current_account(ctx, preserve_warm);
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
            dialog.mark_shell_dirty();
        }
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        XFeedConfig
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if self.selections.is_none() && self.feed.is_empty() {
            return None;
        }
        Some(XFeedWarm {
            account_id,
            selections: self.selections.clone(),
            session_quota: self.session_quota,
            session_quota_override: self.session_quota_override,
            tweets: self.feed.to_vec(),
            profiles: self.feed.profiles_clone(),
            scroll_y: self.scroll_y,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.service = None;
        self.list_handle = None;
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
