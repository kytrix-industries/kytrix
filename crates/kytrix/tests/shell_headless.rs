use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use config::{
    AppConfig, ConfigHub, DataTimeZone, InMemorySecretStore, MarketColorScheme, NamedProxyConfig,
    ProxyProtocol, ProxyRoute, SecretKey, SecretStore,
};
use data_core::{
    BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus,
    DownloadTask, LocalTranslator, ReleaseFetchError, ReleaseFetcher, ReleaseFormat,
    ReleaseManifest, ReleasePlatformAsset, UnixMillis, WsConnectionMetrics, WsConnectionState,
    parse_decimal,
};
use i18n::{Locale, Translate};
use jiff::{Timestamp, tz::TimeZone};
use kytrix::{
    app::{
        ShellApp, ShellHostCommand, WORKSPACE_INSET_X_PX,
        ai_runtime::SwappableLocalTranslator,
        services::{ShellServices, build_proxy_table},
    },
    chrome::{
        FROST_EDGE_HEIGHT_PX, STATUSBAR_HEIGHT, STATUSBAR_INSET_X_PX, TITLEBAR_HEIGHT,
        TITLEBAR_INSET_X_PX, TITLEBAR_TRIGGER_HEIGHT, WORKSPACE_POPOVER_WIDTH,
        evaluate_circadian_backdrop,
    },
    market_hours::{EquityRegion, MarketSessionStatus, evaluate_global_sessions, format_countdown},
    selector::SelectorKind,
    settings::{
        account::{generate_gaze_avatar_svg, rasterize_svg_rgba, shorten_wallet_address},
        search::{SettingsPageId, filter_nav_items},
    },
    updater::{
        UpdaterController, UpdaterPhase, current_platform_key,
        install::{InstallError, InstallerBackend},
    },
};
use kytrix_model::{
    AccountIdentity, AuthSessionState, EntitlementFeature, EntitlementValue, KytrixAuthService,
    KytrixDataSource, MediaStore, PlanCode, SessionEntitlements, WalletKind,
    test_support::FakeKytrixHub,
};
use market_model::{
    BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, CatalogReader, ContractDate,
    HyperliquidWalletSource, Instrument, InstrumentKind, InstrumentSelection, ListingInfo,
    ListingKey, ListingStatus, MarketDataSource, OptionKind, POLYMARKET_PREDICT,
    PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
    PredictionOptionSummary, QuantityKind, ScopeDescriptor, VenueDirectory, VenueId,
    VenueLoadState, VenueRoute, test_support::FakeMarketHub,
};
use parking_lot::Mutex;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use transport::{ProxyRule, RouteKey};
use ui::{
    app::LocalLayer,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{Clip, Cursor},
    theme::MarketColorScheme as KitMarketColorScheme,
    tree::{NodeId, WindowId},
};
use url::Url;
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    identity::PaneId,
    services::{InstrumentPickerPurpose, InstrumentPickerRequest},
};
use zeroize::Zeroizing;

struct FakeReleaseFetcher {
    response: Mutex<Result<Option<ReleaseManifest>, ReleaseFetchError>>,
}

impl FakeReleaseFetcher {
    fn with_manifest(manifest: Option<ReleaseManifest>) -> Self {
        Self {
            response: Mutex::new(Ok(manifest)),
        }
    }
}

impl ReleaseFetcher for FakeReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        _current_version: &'a Version,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        let res = self.response.lock().clone();
        Box::pin(async move { res })
    }
}

struct FakeDownloadManager {
    tasks: Mutex<Vec<DownloadTask>>,
    tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl FakeDownloadManager {
    fn new() -> Self {
        let (tx, _) = watch::channel(Arc::from(Vec::<DownloadTask>::new()));
        Self {
            tasks: Mutex::new(Vec::new()),
            tx,
        }
    }

    fn publish(&self) {
        let snap: Arc<[DownloadTask]> = Arc::from(self.tasks.lock().clone());
        let _ = self.tx.send(snap);
    }

    fn set_progress(&self, id: DownloadId, downloaded: u64, total: u64, speed: f32) {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.downloaded_bytes = downloaded;
            t.total_bytes = Some(total);
            t.mb_per_second = speed;
            t.status = DownloadStatus::Downloading;
        }
        drop(guard);
        self.publish();
    }

    fn complete(&self, id: DownloadId) {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.status = DownloadStatus::Completed;
            if let Some(tot) = t.total_bytes {
                t.downloaded_bytes = tot;
            }
            let _ = std::fs::write(&t.destination, b"installer-payload");
        }
        drop(guard);
        self.publish();
    }
}

impl DownloadManager for FakeDownloadManager {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        let mut guard = self.tasks.lock();
        guard.push(DownloadTask {
            id: request.id,
            url: request.url,
            destination: request.destination,
            status: DownloadStatus::Downloading,
            downloaded_bytes: 0,
            total_bytes: Some(1_000_000),
            mb_per_second: 12.5,
        });
        drop(guard);
        self.publish();
        Box::pin(async { Ok(()) })
    }

    fn pause(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.status = DownloadStatus::Paused;
            t.mb_per_second = 0.0;
        }
        drop(guard);
        self.publish();
        Box::pin(async {})
    }

    fn resume(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.status = DownloadStatus::Downloading;
            t.mb_per_second = 14.0;
        }
        drop(guard);
        self.publish();
        Box::pin(async {})
    }

    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        self.tasks.lock().retain(|t| t.id != id);
        self.publish();
        Box::pin(async {})
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        self.tasks.lock().clone()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.tx.subscribe()
    }
}

struct FakeInstallerBackend {
    installed: AtomicBool,
}

impl FakeInstallerBackend {
    fn new() -> Self {
        Self {
            installed: AtomicBool::new(false),
        }
    }
}

impl InstallerBackend for FakeInstallerBackend {
    fn is_supported(&self, _format: ReleaseFormat) -> bool {
        true
    }

    fn install(&self, _installer_path: &Path, _format: ReleaseFormat) -> Result<(), InstallError> {
        self.installed.store(true, Ordering::Release);
        Ok(())
    }
}

struct FakeLocalTranslator;

impl LocalTranslator for FakeLocalTranslator {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let lang = target_language.to_owned();
        Box::pin(async move {
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[{lang}] {v}")))
                .collect())
        })
    }
}

struct TestHarness {
    _tmp: TempDir,
    rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win_id: WindowId,
    shell: ShellApp,
    market: Arc<FakeMarketHub>,
    kytrix: Arc<FakeKytrixHub>,
    secrets: Arc<InMemorySecretStore>,
    downloads: Arc<FakeDownloadManager>,
    installer: Arc<FakeInstallerBackend>,
    market_ws_tx: watch::Sender<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_tx: watch::Sender<Option<WsConnectionMetrics>>,
    clock: Arc<Mutex<Timestamp>>,
}

impl TestHarness {
    fn build(corrupt_config: bool, manifest: Option<ReleaseManifest>, clock_ts: Timestamp) -> Self {
        Self::build_with_workspaces(corrupt_config, manifest, clock_ts, None)
    }

    fn build_with_workspaces(
        corrupt_config: bool,
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
        workspace_count: Option<usize>,
    ) -> Self {
        let initial_doc = workspace_count.map(|count| {
            let mut entries = Vec::with_capacity(count);
            for idx in 1..=count {
                entries.push(widget::persistence::WorkspaceEntry {
                    id: widget::persistence::WorkspaceId::generate(),
                    name: format_smolstr!("Workspace {idx}"),
                    layout: widget::persistence::WorkspaceLayout::Pane {
                        pane: widget::persistence::PaneSpec::empty(),
                    },
                });
            }
            widget::persistence::WorkspacesDocument {
                schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
                active: entries.first().map(|e| e.id.clone()),
                entries,
                widget_defaults: Default::default(),
            }
        });
        Self::build_with_document(corrupt_config, manifest, clock_ts, initial_doc)
    }

    fn build_with_document(
        corrupt_config: bool,
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
        initial_doc: Option<widget::persistence::WorkspacesDocument>,
    ) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.json");
        let ws_path = tmp.path().join("workspaces.json");
        if corrupt_config {
            std::fs::write(&cfg_path, "{broken json!!!").expect("write corrupt config");
        }
        if let Some(doc) = initial_doc {
            std::fs::write(
                &ws_path,
                serde_json::to_string_pretty(&doc).expect("serialize workspaces"),
            )
            .expect("write workspaces");
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let handle = rt.handle().clone();

        let secrets = Arc::new(InMemorySecretStore::new());
        let (config_hub, config_recovery) =
            ConfigHub::open_at(cfg_path, Arc::clone(&secrets) as Arc<dyn SecretStore>)
                .expect("config hub");

        let market = Arc::new(FakeMarketHub::new());
        let kytrix = Arc::new(FakeKytrixHub::new());
        let downloads = Arc::new(FakeDownloadManager::new());
        let fetcher: Arc<dyn ReleaseFetcher> =
            Arc::new(FakeReleaseFetcher::with_manifest(manifest));
        let installer = Arc::new(FakeInstallerBackend::new());
        let updater = UpdaterController::new(
            handle.clone(),
            Version::new(0, 0, 3),
            fetcher,
            Arc::clone(&downloads) as Arc<dyn DownloadManager>,
            Arc::clone(&installer) as Arc<dyn InstallerBackend>,
        );
        let ai_translator = SwappableLocalTranslator::new(handle.clone());
        let (market_ws_tx, market_ws_metrics) =
            watch::channel(Arc::from(Vec::<WsConnectionMetrics>::new()));
        let (kytrix_ws_tx, kytrix_ws_metrics) = watch::channel(None);

        let clock = Arc::new(Mutex::new(clock_ts));
        let clock_reader = Arc::clone(&clock);
        let services = ShellServices {
            runtime: handle,
            clock: Arc::new(move || *clock_reader.lock()),
            local_time_zone: TimeZone::UTC,
            config: Arc::new(config_hub),
            config_recovery,
            workspaces_path: ws_path,
            secrets: Arc::clone(&secrets) as Arc<dyn SecretStore>,
            transport: None,
            venue_directory: Arc::clone(&market) as Arc<dyn VenueDirectory>,
            catalog: Arc::clone(&market) as Arc<dyn CatalogReader>,
            market_data: Arc::clone(&market) as Arc<dyn MarketDataSource>,
            hl_wallet: Arc::clone(&market) as Arc<dyn HyperliquidWalletSource>,
            auth: Arc::clone(&kytrix) as Arc<dyn KytrixAuthService>,
            kytrix_data: Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>,
            media_store: Arc::clone(&kytrix) as Arc<dyn MediaStore>,
            downloads: Arc::clone(&downloads) as Arc<dyn DownloadManager>,
            updater,
            ai_translator,
            market_ws_metrics,
            kytrix_ws_metrics,
        };

        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win_id = headless
            .create_window(
                "Kytrix Test",
                LogicalSize::new(px(1024.0), px(640.0)),
                ScaleFactor::ONE,
            )
            .expect("headless window");
        let dispatcher = Dispatcher::new();
        let shell = {
            let (win, reactive) = headless
                .window_and_reactive_mut(win_id)
                .expect("window + reactive");
            ShellApp::mount(win, reactive, services, dispatcher, false)
        };

        let mut h = Self {
            _tmp: tmp,
            rt,
            headless,
            win_id,
            shell,
            market,
            kytrix,
            secrets,
            downloads,
            installer,
            market_ws_tx,
            kytrix_ws_tx,
            clock,
        };
        h.step_ms(16.0);
        h
    }

    fn step_ms(&mut self, dt_ms: f64) -> bool {
        let anim = {
            let (win, reactive) = self
                .headless
                .window_and_reactive_mut(self.win_id)
                .expect("window");
            self.shell.tick_frame(win, reactive, dt_ms / 1000.0)
        };
        self.headless
            .step_window(self.win_id, dt_ms)
            .expect("step window");
        anim
    }

    fn key_down(&mut self, code: KeyCode, modifiers: Modifiers) -> bool {
        let input = InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            repeat: false,
            text: None,
        };
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        self.shell.handle_input(win, reactive, &input)
    }

    fn type_text(&mut self, text: &str) {
        let input = InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::default(),
            repeat: false,
            text: Some(SmolStr::new(text)),
        };
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(win, reactive, &input);
    }

    fn set_clock(&self, ts: Timestamp) {
        *self.clock.lock() = ts;
    }

    fn node_center(&self, node: NodeId) -> LogicalPoint {
        let rect = self
            .headless
            .window(self.win_id)
            .expect("win")
            .node_geometry(node)
            .expect("node geometry")
            .world_rect;
        LogicalPoint::new(
            px(rect.origin.x.0 + rect.size.width.0 * 0.5),
            px(rect.origin.y.0 + rect.size.height.0 * 0.5),
        )
    }

    fn move_pointer(&mut self, position: LogicalPoint) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerMove {
                position,
                modifiers: Modifiers::default(),
            },
        );
    }

    fn pointer_down(&mut self, position: LogicalPoint) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerDown {
                position,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }

    fn pointer_up(&mut self, position: LogicalPoint) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerUp {
                position,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }

    fn click_point(&mut self, position: LogicalPoint) {
        self.move_pointer(position);
        self.pointer_down(position);
        self.pointer_up(position);
    }

    fn click_node(&mut self, node: NodeId) {
        let center = self.node_center(node);
        self.click_point(center);
    }

    fn collect_subtree_texts(&self, root: NodeId) -> Vec<(NodeId, SmolStr)> {
        let win = self.headless.window(self.win_id).expect("win");
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(node) = stack.pop() {
            if let Some(content) = win.text_content(node) {
                out.push((node, content.text.clone()));
            }
            for child in win.children(node) {
                stack.push(child);
            }
        }
        out
    }

    fn sync_config(&mut self) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        self.shell.sync_theme_and_locale(win, reactive);
    }

    fn wait_until(&mut self, max: Duration, mut pred: impl FnMut(&mut Self) -> bool) {
        let start = std::time::Instant::now();
        while start.elapsed() < max {
            self.step_ms(16.0);
            if pred(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("condition not satisfied within {:?}", max);
    }
}

fn spot_caps() -> CapabilitySet {
    CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::MarketTrade)
        .with(CapabilityId::Tickers)
}

fn perp_caps() -> CapabilitySet {
    spot_caps()
        .with(CapabilityId::OpenInterest)
        .with(CapabilityId::ForceOrder)
}

fn make_listing(
    route: VenueRoute,
    native_symbol: &str,
    base: &str,
    kind: InstrumentKind,
) -> ListingInfo {
    let instrument = match kind {
        InstrumentKind::Perpetual => Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        },
        _ => Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(native_symbol),
        price_tick: parse_decimal("0.01").expect("dec"),
        qty_step: parse_decimal("0.001").expect("dec"),
        contract_size: (kind == InstrumentKind::Perpetual)
            .then(|| parse_decimal("1").expect("dec")),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: if kind == InstrumentKind::Perpetual {
            perp_caps()
        } else {
            spot_caps()
        },
    }
}

#[test]
fn market_hours_global_sessions_cover_all_states_and_dst() {
    let us_open_summer: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let snap = evaluate_global_sessions(us_open_summer);
    assert_eq!(snap.americas.region, EquityRegion::Americas);
    assert_eq!(snap.americas.status, MarketSessionStatus::Open);
    assert_eq!(snap.americas.tz_abbr.as_str(), "EDT");
    assert_eq!(snap.europe.region, EquityRegion::Europe);
    assert_eq!(snap.europe.status, MarketSessionStatus::Open);
    assert_eq!(snap.europe.tz_abbr.as_str(), "BST");
    assert_eq!(snap.asia.region, EquityRegion::Asia);
    assert_eq!(snap.asia.status, MarketSessionStatus::Closed);
    assert_eq!(snap.utc_clock.as_str(), "UTC 14:30:00");

    let us_pre_winter: Timestamp = "2026-01-14T12:00:00Z".parse().expect("ts");
    let snap_w = evaluate_global_sessions(us_pre_winter);
    assert_eq!(snap_w.americas.status, MarketSessionStatus::Pre);
    assert_eq!(snap_w.americas.tz_abbr.as_str(), "EST");
    assert_eq!(snap_w.europe.status, MarketSessionStatus::Open);
    assert_eq!(snap_w.europe.tz_abbr.as_str(), "GMT");

    let us_post: Timestamp = "2026-07-15T21:15:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(us_post).americas.status,
        MarketSessionStatus::Post
    );

    let us_overnight: Timestamp = "2026-07-16T02:00:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(us_overnight).americas.status,
        MarketSessionStatus::Overnight
    );

    let saturday: Timestamp = "2026-07-18T14:00:00Z".parse().expect("ts");
    let sat = evaluate_global_sessions(saturday);
    assert_eq!(sat.americas.status, MarketSessionStatus::Closed);
    assert_eq!(sat.europe.status, MarketSessionStatus::Closed);
    assert_eq!(sat.asia.status, MarketSessionStatus::Closed);

    let asia_open: Timestamp = "2026-07-15T02:15:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(asia_open).asia.status,
        MarketSessionStatus::Open
    );

    let asia_lunch: Timestamp = "2026-07-15T04:15:00Z".parse().expect("ts");
    assert_eq!(
        evaluate_global_sessions(asia_lunch).asia.status,
        MarketSessionStatus::Lunch
    );

    assert_eq!(format_countdown(45).as_str(), "45m");
    assert_eq!(format_countdown(135).as_str(), "2h 15m");
}

#[test]
fn shell_three_zone_mount_recovery_and_shortcuts() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build_with_workspaces(true, None, fixed, Some(2));

    assert!(h.shell.has_recovery_alert());
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.has_recovery_alert());

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };

    assert!(!h.shell.settings_modal().is_open());
    assert!(h.key_down(KeyCode::Comma, primary));
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.settings_modal().is_open());

    assert_eq!(h.shell.manager().entries().len(), 2);
    let ws1_id = h.shell.manager().entries()[0].id.clone();
    let ws2_id = h.shell.manager().entries()[1].id.clone();
    assert_eq!(h.shell.manager().active_id(), &ws1_id);

    assert!(h.key_down(KeyCode::Digit2, primary));
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws2_id);

    assert!(h.key_down(KeyCode::Digit1, primary));
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);

    h.shell.shutdown();
    assert!(h.shell.services().workspaces_path.exists());
}

#[test]
fn workspace_popover_anchor_crud_escape_and_mutual_exclusion() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.workspace_popover().active_card_node().is_none());

    let trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    let trigger_rect = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_geometry(trigger)
        .expect("trigger geom")
        .world_rect;

    h.click_node(trigger);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Opening workspace popover must launch enter animation"
    );
    h.step_ms(160.0);

    let card0 = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("popover card");
    {
        let win = h.headless.window(h.win_id).expect("win");
        let card_rect = win.node_geometry(card0).expect("card geom").world_rect;
        assert!(
            (card_rect.origin.x.0 - trigger_rect.origin.x.0).abs() < 1.5,
            "workspace popover must align with top workspace pill: card={card_rect:?}, trigger={trigger_rect:?}"
        );
        assert!(
            card_rect.origin.y.0 >= trigger_rect.origin.y.0 + trigger_rect.size.height.0 + 3.0,
            "workspace popover must sit below trigger: {card_rect:?}, trigger={trigger_rect:?}"
        );
        assert!(
            (card_rect.size.width.0 - WORKSPACE_POPOVER_WIDTH).abs() < 1.0,
            "unexpected popover width: {card_rect:?}"
        );
        let mut stack = vec![card0];
        let mut saw_rename_pencil = false;
        while let Some(node) = stack.pop() {
            if win.a11y_label(node) == Some("Rename") {
                saw_rename_pencil = win.children(node).iter().any(|&ch| {
                    win.image_content(ch).is_some_and(|img| {
                        img.resource_id == ui::kit::icon::IconName::PencilSimpleLine.resource_id()
                    })
                });
                break;
            }
            for ch in win.children(node) {
                stack.push(ch);
            }
        }
        assert!(
            saw_rename_pencil,
            "workspace popover rename button must use PencilSimpleLine icon"
        );
    }

    let texts = h.collect_subtree_texts(card0);
    for (_, text) in &texts {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("settings")
                && !lower.contains("sign in")
                && !lower.contains("account")
                && !lower.contains("pin"),
            "workspace popover must only contain workspace controls, found: {text}"
        );
    }

    h.shell.workspace_popover_mut().begin_add();
    h.step_ms(16.0);
    let text_node0 = h
        .shell
        .workspace_popover()
        .form_text_node()
        .expect("add input");
    assert_eq!(h.shell.workspace_popover().active_card_node(), Some(card0));

    h.step_ms(16.0);
    assert_eq!(h.shell.workspace_popover().active_card_node(), Some(card0));
    assert_eq!(
        h.shell.workspace_popover().form_text_node(),
        Some(text_node0)
    );

    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().form_error().is_some());
    assert!(h.shell.workspace_popover().is_open());
    assert_eq!(h.shell.manager().entries().len(), 1);

    h.type_text("Workspace 1");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().form_error().is_some());
    assert_eq!(h.shell.manager().entries().len(), 1);

    h.shell.workspace_popover_mut().begin_add();
    h.step_ms(16.0);
    h.type_text("Macro Desk");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().entries().len(), 2);
    let ws1_id = h.shell.manager().entries()[0].id.clone();
    let ws2_id = h.shell.manager().entries()[1].id.clone();
    assert_eq!(h.shell.manager().active_id(), &ws2_id);
    assert!(
        !h.shell.workspace_popover().is_open(),
        "Adding a workspace must auto-close the dropdown"
    );
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Closing workspace popover must run exit animation"
    );
    h.step_ms(160.0);

    h.shell
        .workspace_popover_mut()
        .begin_rename(ws2_id.clone(), "Macro Desk");
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.shell.workspace_popover().has_active_form());

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(!h.key_down(KeyCode::Digit1, primary));
    assert_eq!(h.shell.manager().active_id(), &ws2_id);

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "First Escape with active form must only cancel the form"
    );

    h.shell
        .workspace_popover_mut()
        .begin_rename(ws2_id.clone(), "Macro Desk");
    h.step_ms(16.0);
    h.type_text(" Pro");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert_eq!(
        h.shell.manager().entries()[1].name.as_str(),
        "Macro Desk Pro"
    );
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "Renaming a workspace must keep the dropdown open"
    );

    let card_for_switch = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("card");
    let ws1_text_node = h
        .collect_subtree_texts(card_for_switch)
        .into_iter()
        .find(|(_, t)| t.as_str() == "Workspace 1")
        .map(|(n, _)| n)
        .expect("ws1 row text");
    h.click_node(ws1_text_node);
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(
        !h.shell.workspace_popover().is_open(),
        "Switching workspace must auto-close the dropdown"
    );
    h.step_ms(160.0);

    h.shell
        .workspace_popover_mut()
        .begin_delete_confirm(ws2_id.clone());
    h.step_ms(16.0);
    let card_for_del = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("card");
    let del_btn_node = h
        .collect_subtree_texts(card_for_del)
        .into_iter()
        .find(|(_, t)| t.as_str() == "Delete")
        .map(|(n, _)| n)
        .expect("delete confirm button");
    h.click_node(del_btn_node);
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().entries().len(), 1);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "Deleting a workspace must keep the dropdown open"
    );

    h.shell
        .workspace_popover_mut()
        .begin_delete_confirm(ws1_id.clone());
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().has_active_form());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.click_point(LogicalPoint::new(px(900.0), px(500.0)));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.key_down(KeyCode::Comma, primary));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.settings_modal().is_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.statusbar().sessions_popover_open());
}

#[test]
fn settings_antigravity_search_live_theme_proxy_venues_and_account() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let store = i18n_locales::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);

    let proxy_hits = filter_nav_items("proxy", &tr_en);
    assert!(proxy_hits.contains(&SettingsPageId::ProxyServers));
    assert!(proxy_hits.contains(&SettingsPageId::ProxyRoutes));

    assert!(filter_nav_items("动效", &tr_zh).contains(&SettingsPageId::Appearance));
    assert!(filter_nav_items("时区", &tr_zh).contains(&SettingsPageId::TimeZone));
    assert!(filter_nav_items("长桥", &tr_zh).contains(&SettingsPageId::MarketSources));
    assert!(filter_nav_items("xyz_no_match", &tr_en).is_empty());

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.market_color_scheme = MarketColorScheme::Asia;
            cfg.reduce_motion = true;
            cfg.locale = Locale::ZhCn;
            cfg.data_time_zone = DataTimeZone::new(8).expect("utc+8");
            Ok(())
        })
        .expect("update config");
    h.sync_config();
    h.step_ms(16.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    assert_eq!(theme.config.market_scheme, KitMarketColorScheme::Asia);
    assert!(theme.config.reduce_motion);
    assert_eq!(h.shell.host().language.translate().locale(), Locale::ZhCn);
    assert_eq!(
        h.shell
            .host()
            .current_time_zone(h.headless.reactive())
            .whole_hours(),
        8
    );

    h.rt.block_on(async {
        h.secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("corp")),
                Zeroizing::new("s3cr3t".to_owned()),
            )
            .await
            .expect("set proxy pw");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("app_key"),
                },
                Zeroizing::new("lb-key".to_owned()),
            )
            .await
            .expect("set lb key");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("app_secret"),
                },
                Zeroizing::new("lb-secret".to_owned()),
            )
            .await
            .expect("set lb secret");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("access_token"),
                },
                Zeroizing::new("lb-token".to_owned()),
            )
            .await
            .expect("set lb token");
    });

    let mut net = h.shell.services().config.current().network.clone();
    net.proxies.insert(
        SmolStr::new_static("corp"),
        NamedProxyConfig {
            protocol: ProxyProtocol::Socks5,
            host: SmolStr::new_static("127.0.0.1"),
            port: 1080,
            username: Some(SmolStr::new_static("alice")),
            has_password: true,
            resolve_dns_at_remote: true,
        },
    );
    net.default_route = ProxyRoute::System;
    net.route_overrides.insert(
        SmolStr::new_static("venue:binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        },
    );
    let table =
        h.rt.block_on(build_proxy_table(&net, h.secrets.as_ref(), 42));
    assert_eq!(table.generation, 42);
    assert!(matches!(table.default, ProxyRule::System));
    match table.overrides.get(&RouteKey::new_static("venue:binance")) {
        Some(ProxyRule::Socks5(ep)) => {
            assert_eq!(ep.host.as_str(), "127.0.0.1");
            assert_eq!(ep.port, 1080);
            assert!(ep.resolve_dns_at_remote);
            let auth = ep.auth.as_ref().expect("auth");
            assert_eq!(auth.username.as_str(), "alice");
            assert_eq!(auth.password.as_str(), "s3cr3t");
        }
        other => panic!("expected socks5 proxy rule, got {other:?}"),
    }

    h.shell.services().config.bump_venue_credentials();

    let eth_short = shorten_wallet_address(
        WalletKind::Ethereum,
        "0x1234567890abcdef1234567890abcdef12345678",
    );
    assert_eq!(eth_short.as_str(), "0x12345678...12345678");
    let sol_short = shorten_wallet_address(
        WalletKind::Solana,
        "So11111111111111111111111111111111111111112",
    );
    assert_eq!(sol_short.as_str(), "So111111...11111112");

    let svg = generate_gaze_avatar_svg("user-42");
    assert!(svg.contains("<svg"));
    let (rw, rh, rgba) = rasterize_svg_rgba(&svg, 64).expect("rasterize avatar");
    assert_eq!((rw, rh), (64, 64));
    assert_eq!(rgba.len(), 64 * 64 * 4);
    assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("user-42"),
        wallet_kind: WalletKind::Ethereum,
        wallet_address: SmolStr::new_static("0x1234567890abcdef1234567890abcdef12345678"),
        plan: PlanCode::Pro,
    };
    h.kytrix.set_session(AuthSessionState::SignedIn(identity));
    let mut values = BTreeMap::new();
    values.insert(SmolStr::new_static("x"), EntitlementValue::Limit(50));
    h.kytrix.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        values,
        catalog: vec![EntitlementFeature {
            key: SmolStr::new_static("x"),
            display_name_en: SmolStr::new_static("X Accounts"),
            display_name_zh: SmolStr::new_static("X 账号跟踪"),
            description: SmolStr::new_static("Tracked X profiles"),
            unit: SmolStr::new_static("accounts"),
            min_value: 0,
            max_value: 100,
            sort_order: 1,
        }],
        next_change_at: None,
    }));
    h.shell.settings_modal_mut().open(SettingsPageId::Account);
    h.step_ms(16.0);
    assert_eq!(h.shell.host().account.current().as_deref(), Some("user-42"));
    assert_eq!(
        h.shell
            .services()
            .config
            .current()
            .account
            .as_ref()
            .map(|a| a.user_id.as_str()),
        Some("user-42")
    );

    h.kytrix.set_session(AuthSessionState::SignedOut);
    h.step_ms(16.0);
    assert!(h.shell.host().account.current().is_none());
}

#[test]
fn instrument_selector_trading_and_prediction_flows() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let polymarket = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);

    let scopes = vec![
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: polymarket.clone(),
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            has_catalog: false,
        },
    ];
    let listings = vec![
        make_listing(binance_spot.clone(), "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(binance_spot.clone(), "ETHUSDT", "ETH", InstrumentKind::Spot),
        make_listing(binance_spot, "SOLUSDT", "SOL", InstrumentKind::Spot),
        make_listing(binance_perp, "BTCUSDT", "BTC", InstrumentKind::Perpetual),
    ];
    h.market.set_catalog(scopes, listings);
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);

    let picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let picked_cb = Arc::clone(&picked);
    let _handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *picked_cb.lock() = Some(sel);
        }),
    );
    h.step_ms(16.0);
    assert_eq!(h.shell.selector_modal().kind(), Some(SelectorKind::Trading));

    {
        let trading = h
            .shell
            .selector_modal_mut()
            .trading_mut()
            .expect("trading selector");
        trading.set_query(SmolStr::new_static("eth"));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "ETH/USDT"
        );
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.selector_modal().is_open());
    assert_eq!(
        picked.lock().as_ref().map(|s| s.listing.symbol.as_str()),
        Some("ETH/USDT")
    );

    let auto_close_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::AddTab,
        },
        Box::new(|_| {}),
    );
    h.step_ms(16.0);
    assert!(h.shell.selector_modal().is_open());
    drop(auto_close_handle);
    h.step_ms(16.0);
    assert!(!h.shell.selector_modal().is_open());

    let ev_ref = PredictionEventRef {
        route: polymarket,
        event_id: SmolStr::new_static("fed-rate-cut-2026"),
    };
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events: vec![PredictionEventCard {
                event: ev_ref.clone(),
                title: SmolStr::new_static("Will the Fed cut rates in July 2026?"),
                category: cat_macro.clone(),
                options: vec![
                    PredictionOptionSummary {
                        label: SmolStr::new_static("Yes"),
                        probability: Some(parse_decimal("0.64").expect("dec")),
                    },
                    PredictionOptionSummary {
                        label: SmolStr::new_static("No"),
                        probability: Some(parse_decimal("0.36").expect("dec")),
                    },
                ],
                volume: Some(parse_decimal("4200000").expect("dec")),
                liquidity: Some(parse_decimal("850000").expect("dec")),
                end_time: UnixMillis::new(1_785_500_000_000),
            }],
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.shell.services().ai_translator.set_custom_backend(
        SmolStr::new_static("fake-hy-mt2"),
        Arc::new(FakeLocalTranslator),
    );

    let pred_picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let pred_cb = Arc::clone(&pred_picked);
    let _pred_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *pred_cb.lock() = Some(sel);
        }),
    );
    assert_eq!(
        h.shell.selector_modal().kind(),
        Some(SelectorKind::Prediction)
    );
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.cards().len() == 1)
    });

    let started = {
        let services = h.shell.services().clone();
        let tr = h.shell.host().language.translate().clone();
        let pred = h
            .shell
            .selector_modal_mut()
            .prediction_mut()
            .expect("prediction selector");
        pred.start_translation(&services, &tr)
    };
    assert!(started);
    let ev_check = ev_ref.clone();
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .and_then(|p| p.translated_title(&ev_check))
            .is_some()
    });
    let translated = h
        .shell
        .selector_modal()
        .prediction()
        .expect("pred")
        .translated_title(&ev_ref)
        .expect("translated title")
        .clone();
    assert!(translated.starts_with("[zh-CN] "));

    h.shell
        .selector_modal_mut()
        .prediction_mut()
        .expect("pred")
        .select_event(ev_ref.clone());
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.selector_modal().is_open());
    assert_eq!(
        pred_picked
            .lock()
            .as_ref()
            .map(|s| s.listing.symbol.as_str()),
        Some("fed-rate-cut-2026")
    );
}

#[test]
fn updater_lifecycle_and_statusbar_ws_telemetry() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.1.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        SmolStr::new_static("en"),
        "Improved Obsidian Quartz rendering and low-latency feeds.".to_owned(),
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 1, 0),
        notes,
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);

    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });
    assert!(h.shell.services().updater.phase().shows_titlebar_badge());

    h.shell.updater_dialog_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.updater_dialog().is_open());

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 500_000, 1_000_000, 18.4);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(50),
                ..
            }
        )
    });

    h.shell.services().updater.pause_download();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading { paused: true, .. }
        )
    });

    h.shell.services().updater.resume_download();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading { paused: false, .. }
        )
    });

    h.downloads.complete(task_id);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::ReadyToInstall { .. }
        )
    });

    h.shell.services().updater.install_ready();
    h.wait_until(Duration::from_secs(3), |h| {
        h.installer.installed.load(Ordering::Acquire) && h.shell.services().updater.quit_requested()
    });
    h.step_ms(16.0);
    let cmds = h.shell.drain_host_commands();
    assert!(cmds.contains(&ShellHostCommand::CloseWindow));
    h.shell.updater_dialog_mut().close();
    h.step_ms(16.0);
    assert!(!h.shell.updater_dialog().is_open());

    let updated_at = UnixMillis::new(1_784_125_800_000).expect("ts");
    let _ = h.market_ws_tx.send(Arc::from(vec![
        WsConnectionMetrics {
            id: SmolStr::new_static("binance:spot"),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BIN"),
            scope: SmolStr::new_static("spot"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(24),
            updated_at,
        },
        WsConnectionMetrics {
            id: SmolStr::new_static("okx:swap"),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
            scope: SmolStr::new_static("swap"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(92),
            updated_at,
        },
        WsConnectionMetrics {
            id: SmolStr::new_static("longbridge"),
            label: SmolStr::new_static("Longbridge"),
            short_label: SmolStr::new_static("LB"),
            scope: SmolStr::new_static("quote"),
            state: WsConnectionState::Reconnecting,
            rtt_ms: Some(185),
            updated_at,
        },
    ]));
    let _ = h.kytrix_ws_tx.send(Some(WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:cloud"),
        label: SmolStr::new_static("Kytrix"),
        short_label: SmolStr::new_static("KX"),
        scope: SmolStr::new_static("cloud"),
        state: WsConnectionState::Connected,
        rtt_ms: Some(18),
        updated_at,
    }));
    h.step_ms(16.0);

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());

    h.shell.statusbar_mut().toggle_ws_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().ws_popover_open());
    assert!(!h.shell.statusbar().sessions_popover_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.statusbar().ws_popover_open());
}

#[test]
fn shell_overlays_animate_enter_and_deferred_exit_cleanly() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.step_ms(16.0);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Opening Settings modal must launch GPU enter animations"
    );
    h.step_ms(160.0);

    h.shell.settings_modal_mut().close();
    h.step_ms(30.0);
    assert!(!h.shell.settings_modal().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Closing Settings modal must run 110ms exit animation before removal"
    );
    h.step_ms(140.0);

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations()
    );
    h.step_ms(160.0);

    h.shell.statusbar_mut().close_popovers();
    h.step_ms(30.0);
    assert!(!h.shell.statusbar().sessions_popover_open());
    h.step_ms(140.0);
}

#[test]
fn settings_modal_retained_shell_and_about_spinner() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 2, 0),
        notes: BTreeMap::new(),
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);
    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);

    let scrim0 = h.shell.settings_modal().active_scrim_node().expect("scrim");
    let modal0 = h.shell.settings_modal().active_modal_node().expect("modal");
    let search0 = h
        .shell
        .settings_modal()
        .search_input_node()
        .expect("search");

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.reduce_motion = true;
            Ok(())
        })
        .expect("toggle reduce motion");
    h.sync_config();
    h.step_ms(16.0);

    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.reduce_motion = false;
            Ok(())
        })
        .expect("restore motion");
    h.sync_config();
    h.step_ms(16.0);

    h.shell
        .settings_modal_mut()
        .set_search_query(SmolStr::new_static("about"));
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::About
    );

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 200_000, 1_000_000, 10.0);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(20),
                ..
            }
        )
    });
    h.step_ms(100.0);
    let spin0 = h
        .shell
        .settings_modal()
        .about_spinner_node()
        .expect("about spinner");
    let ang0 = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_motion(spin0)
        .rotate_rad;

    h.downloads.set_progress(task_id, 600_000, 1_000_000, 15.0);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(60),
                ..
            }
        )
    });
    h.step_ms(50.0);

    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));
    assert_eq!(h.shell.settings_modal().about_spinner_node(), Some(spin0));
    let ang1 = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_motion(spin0)
        .rotate_rad;
    assert_ne!(ang0, ang1);
}

#[test]
fn circadian_backdrop_schedule_transparent_chrome_and_floating_workspace() {
    let tz = TimeZone::UTC;
    let theme = ui::theme::Theme::from_config(ui::theme::ThemeConfig::default());
    let ts_at = |iso: &str| iso.parse::<Timestamp>().expect("timestamp");

    let night = evaluate_circadian_backdrop(ts_at("2026-06-15T03:00:00Z"), &tz, &theme);
    let pre_day = evaluate_circadian_backdrop(ts_at("2026-06-15T08:45:00Z"), &tz, &theme);
    let mid_day = evaluate_circadian_backdrop(ts_at("2026-06-15T09:00:00Z"), &tz, &theme);
    let post_day = evaluate_circadian_backdrop(ts_at("2026-06-15T09:15:00Z"), &tz, &theme);
    let day_a = evaluate_circadian_backdrop(ts_at("2026-06-15T13:00:00Z"), &tz, &theme);
    let day_b = evaluate_circadian_backdrop(ts_at("2026-06-15T15:00:00Z"), &tz, &theme);
    let pre_eve = evaluate_circadian_backdrop(ts_at("2026-06-15T17:45:00Z"), &tz, &theme);
    let mid_eve = evaluate_circadian_backdrop(ts_at("2026-06-15T18:00:00Z"), &tz, &theme);
    let eve = evaluate_circadian_backdrop(ts_at("2026-06-15T21:00:00Z"), &tz, &theme);
    let pre_mid = evaluate_circadian_backdrop(ts_at("2026-06-15T23:45:00Z"), &tz, &theme);
    let at_mid = evaluate_circadian_backdrop(ts_at("2026-06-16T00:00:00Z"), &tz, &theme);
    let post_mid = evaluate_circadian_backdrop(ts_at("2026-06-16T00:15:00Z"), &tz, &theme);

    assert_eq!(day_a, day_b);
    assert_eq!(day_a, post_day);
    assert_eq!(day_a, pre_eve);
    assert_eq!(night, pre_day);
    assert_eq!(night, post_mid);
    assert_eq!(eve, pre_mid);
    assert_eq!(day_a.frost.top_height, px(FROST_EDGE_HEIGHT_PX));
    assert_eq!(day_a.frost.bottom_height, px(FROST_EDGE_HEIGHT_PX));
    assert!(night.spotlight.core_intensity < day_a.spotlight.core_intensity);
    assert!(
        mid_day.spotlight.core_intensity > pre_day.spotlight.core_intensity
            && mid_day.spotlight.core_intensity < post_day.spotlight.core_intensity
    );
    assert!(
        at_mid.spotlight.core_intensity < pre_mid.spotlight.core_intensity
            && at_mid.spotlight.core_intensity > post_mid.spotlight.core_intensity
    );
    let day_rgb = day_a.spotlight.color.to_srgb_u8();
    let eve_rgb = eve.spotlight.color.to_srgb_u8();
    let mid_eve_rgb = mid_eve.spotlight.color.to_srgb_u8();
    assert!(day_rgb[2] > day_rgb[0] + 100);
    assert!(eve_rgb[0] > eve_rgb[2] + 100);
    assert!(mid_eve_rgb[0] > day_rgb[0] && mid_eve_rgb[0] < eve_rgb[0]);

    let shared_clock = Arc::new(Mutex::new(ts_at("2026-06-15T13:00:00Z")));
    let clock_reader = Arc::clone(&shared_clock);
    let tmp = TempDir::new().expect("tempdir");
    let cfg_path = tmp.path().join("config.json");
    let ws_path = tmp.path().join("workspaces.json");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let handle = rt.handle().clone();
    let secrets = Arc::new(InMemorySecretStore::new());
    let (config_hub, config_recovery) =
        ConfigHub::open_at(cfg_path, Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .expect("config hub");
    let market = Arc::new(FakeMarketHub::new());
    let kytrix = Arc::new(FakeKytrixHub::new());
    let downloads = Arc::new(FakeDownloadManager::new());
    let fetcher: Arc<dyn ReleaseFetcher> = Arc::new(FakeReleaseFetcher::with_manifest(None));
    let installer = Arc::new(FakeInstallerBackend::new());
    let updater = UpdaterController::new(
        handle.clone(),
        Version::new(0, 0, 3),
        fetcher,
        Arc::clone(&downloads) as Arc<dyn DownloadManager>,
        Arc::clone(&installer) as Arc<dyn InstallerBackend>,
    );
    let ai_translator = SwappableLocalTranslator::new(handle.clone());
    let (_m_tx, market_ws_metrics) = watch::channel(Arc::from(Vec::<WsConnectionMetrics>::new()));
    let (_k_tx, kytrix_ws_metrics) = watch::channel(None);
    let services = ShellServices {
        runtime: handle,
        clock: Arc::new(move || *clock_reader.lock()),
        local_time_zone: TimeZone::UTC,
        config: Arc::new(config_hub),
        config_recovery,
        workspaces_path: ws_path,
        secrets: Arc::clone(&secrets) as Arc<dyn SecretStore>,
        transport: None,
        venue_directory: Arc::clone(&market) as Arc<dyn VenueDirectory>,
        catalog: Arc::clone(&market) as Arc<dyn CatalogReader>,
        market_data: Arc::clone(&market) as Arc<dyn MarketDataSource>,
        hl_wallet: Arc::clone(&market) as Arc<dyn HyperliquidWalletSource>,
        auth: Arc::clone(&kytrix) as Arc<dyn KytrixAuthService>,
        kytrix_data: Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>,
        media_store: Arc::clone(&kytrix) as Arc<dyn MediaStore>,
        downloads: Arc::clone(&downloads) as Arc<dyn DownloadManager>,
        updater,
        ai_translator,
        market_ws_metrics,
        kytrix_ws_metrics,
    };

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "Kytrix Circadian",
            LogicalSize::new(px(1024.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut shell = {
        let (win, reactive) = headless
            .window_and_reactive_mut(win_id)
            .expect("win + reactive");
        ShellApp::mount(win, reactive, services, Dispatcher::new(), false)
    };
    headless.step_window(win_id, 16.0).expect("day frame");

    {
        let shell_theme = shell.host().current_theme(headless.reactive());
        let expected_shell_bar = ui::style::VisualStyle::default();
        let win = headless.window(win_id).expect("win");
        let tb_root = shell.titlebar().root_node();
        let sb_root = shell.statusbar().root_node();
        assert_eq!(
            win.visual_style(tb_root).expect("tb vis"),
            expected_shell_bar
        );
        assert_eq!(
            win.visual_style(sb_root).expect("sb vis"),
            expected_shell_bar
        );
        assert_eq!(win.children(tb_root).len(), 1);
        assert_eq!(win.children(sb_root).len(), 1);

        let ws_slot = shell.workspace_slot_node();
        let canvas = win.parent(ws_slot).expect("canvas");
        let stage_node = win.children(ws_slot)[0];
        let layout_root = win.children(stage_node)[0];
        for node in [canvas, ws_slot, stage_node, layout_root] {
            assert_eq!(
                win.layout_style(node).expect("layout").clip,
                Clip::None,
                "workspace ancestors must not clip overlay outer shadows"
            );
        }
        let pane_node = win.children(layout_root)[0];
        let pane_vis = win.visual_style(pane_node).expect("pane vis");
        assert!(pane_vis.shadow.is_none());
        assert!(pane_vis.gradient.is_none());
        assert_eq!(pane_vis.border.width, px(0.0));
        assert_eq!(WORKSPACE_INSET_X_PX, 4.0);
        assert_eq!(STATUSBAR_INSET_X_PX, 4.0);
        assert_eq!(TITLEBAR_HEIGHT, 40.0);
        assert_eq!(TITLEBAR_INSET_X_PX, 4.0);
        assert_eq!(TITLEBAR_TRIGGER_HEIGHT, 32.0);
        let stage_rect = win
            .node_geometry(stage_node)
            .expect("stage geom")
            .world_rect;
        assert!((stage_rect.origin.x.0 - WORKSPACE_INSET_X_PX).abs() < 1.0);
        assert!((stage_rect.origin.y.0 - TITLEBAR_HEIGHT).abs() < 1.0);
        let tb_ws_node = shell
            .titlebar()
            .workspace_trigger_node()
            .expect("workspace trigger");
        let tb_ws_rect = win
            .node_geometry(tb_ws_node)
            .expect("tb ws geom")
            .world_rect;
        assert_eq!(
            win.visual_style(tb_ws_node).expect("tb ws vis"),
            shell_theme.surface_visual(ui::theme::SurfaceRole::Control)
        );
        assert!((tb_ws_rect.origin.x.0 - TITLEBAR_INSET_X_PX).abs() < 1.0);
        assert!((tb_ws_rect.size.height.0 - TITLEBAR_TRIGGER_HEIGHT).abs() < 1.0);
        assert!((tb_ws_rect.origin.y.0 - tb_ws_rect.origin.x.0).abs() < 1.0);
        let ws_to_stage_gap =
            stage_rect.origin.y.0 - (tb_ws_rect.origin.y.0 + tb_ws_rect.size.height.0);
        assert!((ws_to_stage_gap - tb_ws_rect.origin.x.0).abs() < 1.0);
        let tb_venues_node = shell
            .titlebar()
            .venues_trigger_node()
            .expect("venues trigger");
        let tb_venues_rect = win
            .node_geometry(tb_venues_node)
            .expect("tb venues geom")
            .world_rect;
        assert_eq!(
            win.visual_style(tb_venues_node).expect("tb venues vis"),
            shell_theme.surface_visual(ui::theme::SurfaceRole::Control)
        );
        assert!((tb_venues_rect.size.height.0 - tb_ws_rect.size.height.0).abs() < 1.0);
        assert!((tb_venues_rect.origin.y.0 - tb_ws_rect.origin.y.0).abs() < 1.0);
        let expected_w = 1024.0 - WORKSPACE_INSET_X_PX * 2.0;
        let expected_h = 640.0 - TITLEBAR_HEIGHT - STATUSBAR_HEIGHT;
        assert!((stage_rect.size.width.0 - expected_w).abs() < 1.0);
        assert!((stage_rect.size.height.0 - expected_h).abs() < 1.0);
        let sb_left_rect = win
            .node_geometry(shell.statusbar().left_slot_node())
            .expect("sb left geom")
            .world_rect;
        assert!((sb_left_rect.origin.x.0 - STATUSBAR_INSET_X_PX).abs() < 1.0);
    }

    let img_day = headless.readback(win_id).expect("day readback");
    let p_day = img_day.pixel_at(512, 2);
    assert!(
        p_day[2] > p_day[0] + 15,
        "transparent titlebar should expose glacier blue glow at 13:00: {p_day:?}"
    );
    let b_day = img_day.pixel_at(512, 636);
    assert!(
        b_day[2] > b_day[0] + 15,
        "transparent statusbar should expose glacier blue bounce at 13:00: {b_day:?}"
    );

    *shared_clock.lock() = ts_at("2026-06-15T21:00:00Z");
    {
        let (win, reactive) = headless
            .window_and_reactive_mut(win_id)
            .expect("win + reactive");
        shell.tick_frame(win, reactive, 0.016);
    }
    headless.step_window(win_id, 16.0).expect("evening frame");
    let img_eve = headless.readback(win_id).expect("evening readback");
    let p_eve = img_eve.pixel_at(512, 2);
    assert!(
        p_eve[0] > p_eve[2] + 15,
        "transparent titlebar should shift to warm amber glow at 21:00: {p_eve:?}"
    );
    let b_eve = img_eve.pixel_at(512, 636);
    assert!(
        b_eve[0] > b_eve[2] + 15,
        "transparent statusbar should shift to warm amber bounce at 21:00: {b_eve:?}"
    );

    {
        let (win, reactive) = headless
            .window_and_reactive_mut(win_id)
            .expect("win + reactive");
        shell.sync_theme_and_locale(win, reactive);
    }
    headless
        .step_window(win_id, 16.0)
        .expect("post theme sync frame");
    let ws_slot_vis = headless
        .window(win_id)
        .expect("win")
        .visual_style(shell.workspace_slot_node())
        .expect("slot vis");
    assert!(ws_slot_vis.background.is_transparent());
}

fn assert_color_close(actual: ui::color::Color, expected: ui::color::Color) {
    let a = actual.to_srgb_u8();
    let e = expected.to_srgb_u8();
    for i in 0..4 {
        assert!(
            a[i].abs_diff(e[i]) <= 4,
            "color mismatch channel {i}: actual={a:?}, expected={e:?}"
        );
    }
}

#[test]
fn titlebar_and_popovers_survive_clock_ticks_ws_updates_and_cross_second_clicks() {
    let t0: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, t0);

    let ws_trigger0 = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    let venues_trigger0 = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    let settings_btn0 = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    let min_btn0 = h
        .shell
        .titlebar()
        .minimize_button_node()
        .expect("minimize button");
    let max_btn0 = h
        .shell
        .titlebar()
        .maximize_button_node()
        .expect("maximize button");
    let close_btn0 = h
        .shell
        .titlebar()
        .close_button_node()
        .expect("close button");
    let sb_left_children0: Vec<NodeId> = h
        .headless
        .window(h.win_id)
        .expect("win")
        .children(h.shell.statusbar().left_slot_node())
        .to_vec();
    assert_eq!(sb_left_children0.len(), 3);

    let send_ws = |h: &TestHarness, rtt_ms: u32| {
        let updated_at = UnixMillis::new(1_784_125_800_000 + i64::from(rtt_ms) * 1000).expect("ts");
        let _ = h.market_ws_tx.send(Arc::from(vec![WsConnectionMetrics {
            id: SmolStr::new_static("binance:spot"),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BIN"),
            scope: SmolStr::new_static("spot"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(rtt_ms),
            updated_at,
        }]));
        let _ = h.kytrix_ws_tx.send(Some(WsConnectionMetrics {
            id: SmolStr::new_static("kytrix:ws"),
            label: SmolStr::new_static("Kytrix"),
            short_label: SmolStr::new_static("KYX"),
            scope: SmolStr::new_static("api"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(rtt_ms + 5),
            updated_at,
        }));
    };

    for (sec, rtt) in [(1, 18), (2, 24), (3, 30)] {
        let ts: Timestamp = format!("2026-07-15T14:30:0{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, rtt);
        h.step_ms(16.0);
        assert_eq!(
            h.shell.titlebar().workspace_trigger_node(),
            Some(ws_trigger0)
        );
        assert_eq!(
            h.shell.titlebar().venues_trigger_node(),
            Some(venues_trigger0)
        );
        assert_eq!(
            h.shell.titlebar().settings_button_node(),
            Some(settings_btn0)
        );
        assert_eq!(h.shell.titlebar().minimize_button_node(), Some(min_btn0));
        assert_eq!(h.shell.titlebar().maximize_button_node(), Some(max_btn0));
        assert_eq!(h.shell.titlebar().close_button_node(), Some(close_btn0));
        assert_eq!(
            h.headless
                .window(h.win_id)
                .expect("win")
                .children(h.shell.statusbar().left_slot_node()),
            sb_left_children0.as_slice()
        );
    }

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    let sb_card0 = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("sessions card");
    let utc_node0 = h
        .shell
        .statusbar()
        .sessions_utc_node()
        .expect("sessions utc");
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .text_content(utc_node0)
            .expect("utc text")
            .text
            .as_str(),
        "UTC 14:30:03"
    );

    h.set_clock("2026-07-15T14:30:04Z".parse().expect("ts"));
    send_ws(&h, 33);
    h.step_ms(16.0);
    h.set_clock("2026-07-15T14:30:05Z".parse().expect("ts"));
    h.step_ms(16.0);
    assert_eq!(h.shell.statusbar().active_card_node(), Some(sb_card0));
    assert_eq!(h.shell.statusbar().sessions_utc_node(), Some(utc_node0));
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .text_content(utc_node0)
            .expect("utc text")
            .text
            .as_str(),
        "UTC 14:30:05"
    );
    h.shell.statusbar_mut().close_popovers();
    h.step_ms(180.0);

    let ws_pt = h.node_center(ws_trigger0);
    h.move_pointer(ws_pt);
    h.pointer_down(ws_pt);
    h.set_clock("2026-07-15T14:30:06Z".parse().expect("ts"));
    send_ws(&h, 40);
    h.step_ms(16.0);
    h.pointer_up(ws_pt);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.workspace_popover().is_open());

    let venues_trigger = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    let venues_pt = h.node_center(venues_trigger);
    h.move_pointer(venues_pt);
    h.pointer_down(venues_pt);
    h.set_clock("2026-07-15T14:30:07Z".parse().expect("ts"));
    send_ws(&h, 45);
    h.step_ms(16.0);
    h.pointer_up(venues_pt);
    h.step_ms(16.0);
    assert!(h.shell.venues_popover().is_open());

    let v_card0 = h
        .shell
        .venues_popover()
        .active_card_node()
        .expect("venues card");
    for sec in [8, 9] {
        let ts: Timestamp = format!("2026-07-15T14:30:0{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, 50 + sec);
        h.step_ms(16.0);
        assert_eq!(h.shell.venues_popover().active_card_node(), Some(v_card0));
    }
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.venues_popover().is_open());

    let settings_btn = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    let settings_pt = h.node_center(settings_btn);
    h.move_pointer(settings_pt);
    h.step_ms(16.0);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(settings_btn)
    );
    for sec in 10..15 {
        let ts: Timestamp = format!("2026-07-15T14:30:{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, 60 + sec);
        h.step_ms(16.0);
        assert_eq!(
            h.shell.titlebar().settings_button_node(),
            Some(settings_btn)
        );
        assert!(
            h.headless
                .window(h.win_id)
                .expect("win")
                .is_hovered(settings_btn)
        );
    }
}

#[test]
fn window_controls_icon_tint_only_and_overlay_titlebar_dismiss() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let settings_btn = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    let min_btn = h
        .shell
        .titlebar()
        .minimize_button_node()
        .expect("minimize button");
    let max_btn = h
        .shell
        .titlebar()
        .maximize_button_node()
        .expect("maximize button");
    let close_btn = h
        .shell
        .titlebar()
        .close_button_node()
        .expect("close button");

    {
        let win = h.headless.window(h.win_id).expect("win");
        let rects: Vec<_> = [settings_btn, min_btn, max_btn, close_btn]
            .into_iter()
            .map(|b| {
                assert!(
                    win.visual_style(b)
                        .expect("cluster btn vis")
                        .background
                        .is_transparent()
                );
                let r = win.node_screen_rect(b);
                assert!((r.size.width.0 - 38.0).abs() <= 0.5);
                assert!((r.size.height.0 - 40.0).abs() <= 0.5);
                assert!((r.size.height.0 - TITLEBAR_HEIGHT).abs() <= 0.5);
                r
            })
            .collect();
        for pair in rects.windows(2) {
            let gap = pair[1].origin.x.0 - (pair[0].origin.x.0 + pair[0].size.width.0);
            assert!(gap.abs() <= 0.5);
            let center_dx = (pair[1].origin.x.0 + pair[1].size.width.0 * 0.5)
                - (pair[0].origin.x.0 + pair[0].size.width.0 * 0.5);
            assert!((center_dx - 38.0).abs() <= 0.5);
        }
        let s_children = win.children(settings_btn);
        assert_eq!(s_children.len(), 2);
        let s_icon = win.image_content(s_children[0]).expect("settings icon");
        assert_eq!(
            s_icon.resource_id,
            ui::kit::icon::IconName::Settings.resource_id()
        );
        let s_icon_r = win.node_screen_rect(s_children[0]);
        assert!((s_icon_r.size.width.0 - 12.0).abs() <= 0.5);
        assert!((s_icon_r.size.height.0 - 12.0).abs() <= 0.5);
    }

    let palette = {
        let (_, reactive) = h
            .headless
            .window_and_reactive_mut(h.win_id)
            .expect("window");
        h.shell.host().current_theme(reactive).palette
    };

    for btn in [min_btn, max_btn, close_btn] {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            win.visual_style(btn)
                .expect("btn vis")
                .background
                .is_transparent()
        );
        assert_eq!(win.children(btn).len(), 1);
    }
    let min_icon = h.headless.window(h.win_id).expect("win").children(min_btn)[0];
    let max_icon = h.headless.window(h.win_id).expect("win").children(max_btn)[0];
    let close_icon = h
        .headless
        .window(h.win_id)
        .expect("win")
        .children(close_btn)[0];

    for (btn, icon, expected) in [
        (min_btn, min_icon, palette.text_primary),
        (max_btn, max_icon, palette.text_primary),
        (close_btn, close_icon, palette.danger),
    ] {
        let pt = h.node_center(btn);
        h.move_pointer(pt);
        h.step_ms(16.0);
        h.step_ms(260.0);
        let win = h.headless.window(h.win_id).expect("win");
        assert!(win.is_hovered(btn));
        assert!(
            win.visual_style(btn)
                .expect("btn vis")
                .background
                .is_transparent()
        );
        assert_color_close(win.node_motion(icon).fill.expect("icon fill"), expected);
    }

    h.move_pointer(LogicalPoint::new(px(512.0), px(300.0)));
    h.step_ms(16.0);
    h.step_ms(260.0);
    assert_color_close(
        h.headless
            .window(h.win_id)
            .expect("win")
            .node_motion(close_icon)
            .fill
            .expect("close rest fill"),
        palette.text_secondary,
    );

    assert!(!h.shell.has_blocking_overlay());
    let drag_nodes = h.shell.titlebar().drag_nodes();
    assert!(!drag_nodes.is_empty());
    let titlebar_blank = h.node_center(drag_nodes[0]);
    assert!(titlebar_blank.y.0 < TITLEBAR_HEIGHT);

    let ws_trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    h.click_node(ws_trigger);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    let venues_trigger = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    h.click_node(venues_trigger);
    h.step_ms(16.0);
    assert!(h.shell.venues_popover().is_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.venues_popover().is_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.has_blocking_overlay());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.has_blocking_overlay());

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    assert!(h.shell.has_blocking_overlay());
    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.statusbar().sessions_popover_open());
    assert!(!h.shell.has_blocking_overlay());
}

fn find_node_by_a11y_label(win: &ui::app::Window, root: NodeId, label: &str) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if win.a11y_label(node) == Some(label) {
            return Some(node);
        }
        stack.extend(win.children(node));
    }
    None
}

#[test]
fn shell_sash_drag_keeps_resize_cursor_across_leave_and_key_events() {
    let mut h = TestHarness::build(false, None, "2026-06-15T12:00:00Z".parse().expect("ts"));
    h.step_ms(16.0);

    assert_eq!(WORKSPACE_INSET_X_PX, 4.0);
    assert_eq!(STATUSBAR_INSET_X_PX, 4.0);

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop1 = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu 1");
    let horiz_item = h.headless.window(h.win_id).expect("win").children(pop1)[0];
    h.click_node(horiz_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }

    let split_btn_2 = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome 2")
        .split_button;
    h.click_node(split_btn_2);
    h.step_ms(16.0);
    let pop2 = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu 2");
    let vert_item = h.headless.window(h.win_id).expect("win").children(pop2)[2];
    h.click_node(vert_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }

    let splits = h.shell.manager().stage().tree().split_ids();
    assert_eq!(splits.len(), 2);

    for split_id in splits {
        let orientation = h
            .shell
            .manager()
            .stage()
            .tree()
            .orientation(split_id)
            .expect("orientation");
        let expected_cursor = match orientation {
            widget::persistence::SplitOrientation::Horizontal => Cursor::ResizeEw,
            widget::persistence::SplitOrientation::Vertical => Cursor::ResizeNs,
        };
        let sash = h
            .shell
            .manager()
            .stage()
            .sash_node(split_id)
            .expect("sash node");
        let center = h.node_center(sash);
        let before_ratio = h
            .shell
            .manager()
            .stage()
            .tree()
            .ratio(split_id)
            .expect("ratio");

        h.move_pointer(center);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.pointer_down(center);
        assert_eq!(h.shell.current_cursor(), expected_cursor);
        assert_eq!(
            h.headless.window(h.win_id).expect("win").pointer_capture(),
            Some(sash)
        );
        h.step_ms(16.0);

        let drag_pt = match orientation {
            widget::persistence::SplitOrientation::Horizontal => {
                LogicalPoint::new(px(center.x.0 - 110.0), px(center.y.0 + 35.0))
            }
            widget::persistence::SplitOrientation::Vertical => {
                LogicalPoint::new(px(center.x.0 + 35.0), px(center.y.0 - 110.0))
            }
        };
        h.move_pointer(drag_pt);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            let _ = h
                .shell
                .handle_input(win, reactive, &InputKind::PointerLeave);
        }
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.key_down(KeyCode::ShiftLeft, Modifiers::SHIFT);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.step_ms(16.0);
        let after_ratio = h
            .shell
            .manager()
            .stage()
            .tree()
            .ratio(split_id)
            .expect("ratio");
        assert_ne!(after_ratio, before_ratio);

        let release_pt = h.node_center(h.shell.titlebar().drag_nodes()[0]);
        h.pointer_up(release_pt);
        assert_eq!(h.shell.current_cursor(), Cursor::Default);
        assert_eq!(
            h.headless.window(h.win_id).expect("win").pointer_capture(),
            None
        );
        h.step_ms(16.0);
    }
}

#[test]
fn overlays_first_open_multiframe_hitboxes_align_without_prior_click() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let settings_btn = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    h.click_node(settings_btn);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());

    let (close_btn, close_rect) = {
        let modal = h
            .shell
            .settings_modal()
            .active_modal_node()
            .expect("settings modal");
        let win = h.headless.window(h.win_id).expect("win");
        let btn = find_node_by_a11y_label(win, modal, "Close modal").expect("settings close btn");
        let rect = win.node_rect(btn).expect("close rect");
        (btn, rect)
    };
    let close_upper_right = LogicalPoint::new(
        px(close_rect.origin.x.0 + close_rect.size.width.0 - 2.0),
        px(close_rect.origin.y.0 + 2.0),
    );
    h.move_pointer(close_upper_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(close_btn),
        "settings close button upper-right must hover immediately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.click_point(close_upper_right);
    h.step_ms(180.0);
    assert!(!h.shell.settings_modal().is_open());

    let ws_trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    h.click_node(ws_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.workspace_popover().is_open());

    let (add_btn, add_rect) = {
        let card = h
            .shell
            .workspace_popover()
            .active_card_node()
            .expect("workspace card");
        let add_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.workspace.add");
        let win = h.headless.window(h.win_id).expect("win");
        let btn =
            find_node_by_a11y_label(win, card, add_label.as_str()).expect("workspace add btn");
        let rect = win.node_rect(btn).expect("add rect");
        (btn, rect)
    };
    let add_bottom_right = LogicalPoint::new(
        px(add_rect.origin.x.0 + add_rect.size.width.0 - 2.0),
        px(add_rect.origin.y.0 + add_rect.size.height.0 - 2.0),
    );
    h.move_pointer(add_bottom_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(add_btn),
        "workspace popover add button must hover accurately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.click_point(add_bottom_right);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().has_active_form());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(16.0);
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.workspace_popover().is_open());

    let venues_trigger = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    h.click_node(venues_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.venues_popover().is_open());

    let (load_btn, load_rect) = {
        let card = h
            .shell
            .venues_popover()
            .active_card_node()
            .expect("venues card");
        let load_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.venues.load");
        let win = h.headless.window(h.win_id).expect("win");
        let active_venues_trigger = h
            .shell
            .titlebar()
            .venues_trigger_node()
            .expect("venues trigger");
        let trigger_rect = win
            .node_geometry(active_venues_trigger)
            .expect("venues trigger geom")
            .world_rect;
        let card_rect = win
            .node_geometry(card)
            .expect("venues card geom")
            .world_rect;
        let win_cx = win.viewport().width.0 * 0.5;
        let trigger_cx = trigger_rect.origin.x.0 + trigger_rect.size.width.0 * 0.5;
        let card_cx = card_rect.origin.x.0 + card_rect.size.width.0 * 0.5;
        assert!(
            (trigger_cx - win_cx).abs() <= 0.5 && (trigger_cx - card_cx).abs() <= 0.5,
            "venues trigger must align horizontally with window and popover center: trigger={trigger_cx}, card={card_cx}, win={win_cx}"
        );
        let btn = find_node_by_a11y_label(win, card, load_label.as_str()).expect("venue load btn");
        let rect = win.node_rect(btn).expect("load rect");
        (btn, rect)
    };
    let load_bottom_right = LogicalPoint::new(
        px(load_rect.origin.x.0 + load_rect.size.width.0 - 2.0),
        px(load_rect.origin.y.0 + load_rect.size.height.0 - 2.0),
    );
    h.move_pointer(load_bottom_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(load_btn),
        "venues popover load button must hover accurately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.venues_popover().is_open());

    h.shell.statusbar_mut().toggle_ws_popover();
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().ws_popover_open());
    let (ws_card, ws_rect) = {
        let card = h
            .shell
            .statusbar()
            .active_card_node()
            .expect("ws popover card");
        let win = h.headless.window(h.win_id).expect("win");
        let rect = win.node_rect(card).expect("ws card rect");
        (card, rect)
    };
    let ws_top_left = LogicalPoint::new(px(ws_rect.origin.x.0 + 4.0), px(ws_rect.origin.y.0 + 4.0));
    let ws_hit = h
        .headless
        .window(h.win_id)
        .expect("win")
        .hit_test(ws_top_left)
        .expect("ws top-left hit");
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_same_or_ancestor(ws_card, ws_hit),
        "status bar ws popover top-left edge must hit card accurately after enter animation settles"
    );
}

#[test]
fn shell_pane_drag_overhangs_titlebar_statusbar_and_handles_global_escape_and_blur() {
    let mut h = TestHarness::build(false, None, Timestamp::from_second(1_760_000_000).unwrap());
    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("first pane chrome")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split dropdown");
    let keep_left_item = h.headless.window(h.win_id).expect("win").children(pop)[0];
    h.click_node(keep_left_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }
    let panes = h.shell.manager().stage().pane_ids();
    assert_eq!(panes.len(), 2);

    let left_pane = panes[0].clone();
    let left_nodes = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&left_pane)
        .expect("left pane chrome");
    let (grab, middle_header) = {
        let win = h.headless.window(h.win_id).expect("win");
        let handle_rect = win.node_rect(left_nodes.drag_handle).expect("handle rect");
        let slot_rect = win.node_rect(left_nodes.header_slot).expect("slot rect");
        if let Some(max_btn) = h.shell.titlebar().maximize_button_node() {
            let max_icon = win.children(max_btn)[0];
            assert_eq!(
                win.image_content(max_icon).expect("tb max").resource_id,
                ui::kit::icon::IconName::Maximize.resource_id()
            );
        }
        (handle_rect.center(), slot_rect.center())
    };
    let ws_slot = h.shell.workspace_slot_node();
    let ws_z = |h: &TestHarness| -> i32 {
        dump_dom_nodes(h.headless.window(h.win_id).expect("win"))
            .into_iter()
            .find(|n| n.id == ws_slot)
            .map_or(0, |n| n.z_index)
    };
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);

    h.move_pointer(middle_header);
    assert_ne!(h.shell.current_cursor(), Cursor::Grab);
    h.pointer_down(middle_header);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(
        px(middle_header.x.0 + 120.0),
        px(middle_header.y.0 + 60.0),
    ));
    h.step_ms(16.0);
    assert!(!h.shell.manager().is_drag_visual_active());
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win_id).expect("win");
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerUp {
                position: middle_header,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }
    h.step_ms(16.0);

    let titlebar_before = h.headless.readback(h.win_id).expect("before shot");

    h.move_pointer(grab);
    assert_eq!(h.shell.current_cursor(), Cursor::Grab);
    h.pointer_down(grab);
    assert_eq!(h.shell.current_cursor(), Cursor::Grabbing);
    h.step_ms(16.0);
    let over_titlebar = LogicalPoint::new(px(grab.x.0 + 180.0), px(10.0));
    h.move_pointer(over_titlebar);
    let anim_after_lift = h.step_ms(16.0);
    assert!(anim_after_lift);
    assert_eq!(ws_z(&h), LocalLayer::Overlay as i32);
    assert_eq!(h.shell.current_cursor(), Cursor::Grabbing);

    for _ in 0..20 {
        h.step_ms(16.6);
    }
    let titlebar_during = h.headless.readback(h.win_id).expect("during shot");
    let top_diff = titlebar_before
        .region_stats(
            (over_titlebar.x.0 as u32).saturating_sub(20),
            4,
            120,
            (TITLEBAR_HEIGHT as u32).saturating_sub(8),
            [0, 0, 0, 0],
            0,
        )
        .mean_rgba;
    let during_stats = titlebar_during
        .region_stats(
            (over_titlebar.x.0 as u32).saturating_sub(20),
            4,
            120,
            (TITLEBAR_HEIGHT as u32).saturating_sub(8),
            [0, 0, 0, 0],
            0,
        )
        .mean_rgba;
    let delta = (top_diff[0] - during_stats[0]).abs()
        + (top_diff[1] - during_stats[1]).abs()
        + (top_diff[2] - during_stats[2]).abs();
    assert!(
        delta > 3.0,
        "floating 1:1 pane dragged over titlebar must visibly paint above titlebar (delta={delta})"
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    let mut settled = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);
    assert!(!h.shell.manager().is_drag_visual_active());

    h.pointer_down(grab);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(px(grab.x.0 + 160.0), px(845.0)));
    h.step_ms(16.0);
    assert_eq!(ws_z(&h), LocalLayer::Overlay as i32);
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win_id).expect("win");
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowFocusChanged { focused: false },
        );
    }
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);
    assert!(!h.shell.manager().is_drag_visual_active());
}

#[test]
fn shell_tick_frame_drives_pane_add_and_close_lifecycle_animations() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.step_ms(16.0);

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome nodes")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu");
    let keep_left_item = h.headless.window(h.win_id).expect("win").children(pop)[0];
    h.click_node(keep_left_item);
    let animating_after_split = h.step_ms(16.0);
    assert!(animating_after_split);
    assert_eq!(h.shell.manager().stage().pane_count(), 2);

    let mut settled_split = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled_split = true;
            break;
        }
    }
    assert!(settled_split);
    assert!(!h.shell.manager().lifecycle_state().is_animating);

    let panes = h.shell.manager().stage().pane_ids();
    assert_eq!(panes.len(), 2);
    let second_pane = panes[1].clone();
    let close_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&second_pane)
        .expect("close btn")
        .close_button;
    h.click_node(close_btn);
    let animating_after_close = h.step_ms(16.0);
    assert!(animating_after_close);
    assert_eq!(h.shell.manager().stage().pane_count(), 1);
    assert_eq!(
        h.shell.manager().stage().pane_ids(),
        vec![first_pane.clone()]
    );

    let mut settled_close = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled_close = true;
            break;
        }
    }
    assert!(settled_close);
    assert!(!h.shell.manager().lifecycle_state().is_animating);
    assert_eq!(h.shell.manager().stage().pane_count(), 1);
    assert_eq!(h.shell.manager().stage().pane_ids(), vec![first_pane]);
}

#[test]
fn candlestick_add_tab_picker_stays_open_selects_symbol_and_drags_tab_out() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let ws_id = widget::persistence::WorkspaceId::generate();
    let pane_id = PaneId::generate();
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Chart Desk"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: pane_id.clone(),
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: None,
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };
    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let scopes = vec![ScopeDescriptor {
        route: binance_spot.clone(),
        capabilities: spot_caps(),
        has_catalog: true,
    }];
    let listings = vec![
        make_listing(binance_spot.clone(), "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(binance_spot.clone(), "ETHUSDT", "ETH", InstrumentKind::Spot),
    ];
    h.market.set_catalog(scopes, listings);
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market.state.write().timeframes.insert(
        binance_spot.clone(),
        vec![
            market_model::TimeFrame::Minute1,
            market_model::TimeFrame::Minute15,
            market_model::TimeFrame::Hour1,
            market_model::TimeFrame::Hour4,
        ],
    );
    h.market
        .state
        .write()
        .adjustments
        .insert(binance_spot, vec![market_model::Adjustment::None]);
    for _ in 0..5 {
        h.step_ms(16.0);
    }

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let add_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::test_support::assertions::find_node_by_a11y(
            win,
            accesskit::Role::Button,
            "Add instrument tab",
        )
        .expect("add tab btn")
        .id
    };
    h.click_node(add_btn);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());

    let sym_btn_pos = {
        let win = h.headless.window(h.win_id).expect("win");
        let node = widget::test_support::assertions::find_node_by_a11y(
            win,
            accesskit::Role::Button,
            "Select instrument",
        )
        .expect("candlestick symbol selector");
        LogicalPoint::new(
            px(node.x + node.width * 0.5),
            px(node.y + node.height * 0.5),
        )
    };
    h.pointer_down(sym_btn_pos);
    h.pointer_up(sym_btn_pos);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(h.shell.selector_modal().kind(), Some(SelectorKind::Trading));

    {
        let trading = h
            .shell
            .selector_modal_mut()
            .trading_mut()
            .expect("trading selector");
        trading.set_query(SmolStr::new_static("btc"));
        assert!(!trading.filtered_listings().is_empty());
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());

    let (tab2_center, drop_pt) = {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&first_pane)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let tabs: Vec<_> = widget::test_support::assertions::dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_desc(n.id, chrome.header_slot)
            })
            .collect();
        assert_eq!(tabs.len(), 2);
        let tab2_pill = tabs[1].id;
        let tab2_rect = win.node_geometry(tab2_pill).expect("tab2 rect").world_rect;
        let pane_node = h
            .shell
            .manager()
            .stage()
            .pane_container(&first_pane)
            .expect("pane container");
        let pane_rect = win.node_geometry(pane_node).expect("pane rect").world_rect;
        (
            tab2_rect.center(),
            LogicalPoint::new(
                px(pane_rect.origin.x.0 + pane_rect.size.width.0 * 0.9),
                px(pane_rect.origin.y.0 + pane_rect.size.height.0 * 0.5),
            ),
        )
    };
    h.pointer_down(tab2_center);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(
        px(tab2_center.x.0 + 40.0),
        px(tab2_center.y.0 + 30.0),
    ));
    h.step_ms(16.0);
    h.move_pointer(drop_pt);
    h.step_ms(16.0);
    h.pointer_up(drop_pt);
    for _ in 0..30 {
        h.step_ms(16.6);
    }
    assert_eq!(h.shell.manager().stage().pane_count(), 2);
}

#[test]
fn normalized_instrument_selector_and_tab_header_end_to_end_all_venues() {
    use market_model::{
        HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP,
    };
    use ui::kit::icon::IconName;
    use widget::test_support::assertions::{assert_no_visible_text_overlap, dom_nodes};

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let hl_out = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let okx_inverse_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
    };
    let okx_future_inst = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
    };
    let okx_option_inst = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
        strike: parse_decimal("100000.00").expect("dec"),
        option_kind: OptionKind::Call,
    };
    let hl_spot_inst = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let hl_perp_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let hl_out_inst = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let lb_us_inst = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };

    let listings = vec![
        make_listing(binance_spot.clone(), "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(
            binance_perp.clone(),
            "BTCUSDT",
            "BTC",
            InstrumentKind::Perpetual,
        ),
        make_listing(okx_spot.clone(), "ETH-USDT", "ETH", InstrumentKind::Spot),
        ListingInfo {
            key: okx_inverse_inst.listing_key(okx_swap.clone()),
            instrument: okx_inverse_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USD-SWAP"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("100").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_future_inst.listing_key(okx_swap.clone()),
            instrument: okx_future_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USDT-261225"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_option_inst.listing_key(okx_swap.clone()),
            instrument: okx_option_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USD-261225-100000-C"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_spot_inst.listing_key(hl_spot.clone()),
            instrument: hl_spot_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@107"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_perp_inst.listing_key(hl_perp.clone()),
            instrument: hl_perp_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("0.001").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: hl_out_inst.listing_key(hl_out.clone()),
            instrument: hl_out_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("#291030"),
            price_tick: parse_decimal("0.0001").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::OutcomeShares,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: lb_us_inst.listing_key(lb_us.clone()),
            instrument: lb_us_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc. - Common Stock")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
    ];
    for listing in &listings {
        assert_eq!(listing.key.symbol, listing.unified_symbol());
    }
    let scopes = vec![
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_out.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
    ];

    let fixed = "2026-07-15T14:30:00Z".parse::<Timestamp>().expect("ts");
    let pane_id = widget::identity::PaneId::new_static("pane-e2e");
    let tab_id = widget::identity::TabId::new_static("tab-e2e");
    let initial_sel =
        InstrumentSelection::new(ListingKey::new(binance_perp.clone(), "BTC/USDT:USDT"));
    let initial_tabs = widget::instrument_tabs::InstrumentTabsConfig::from_tabs(
        vec![widget::instrument_tabs::InstrumentTabEntry {
            id: tab_id,
            selection: Some(initial_sel),
            pinned: true,
            config: widget::instrument_tabs::DefaultTabConfig {},
        }],
        0,
    );
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(widget::identity::WorkspaceId::new_static("ws-e2e")),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: widget::identity::WorkspaceId::new_static("ws-e2e"),
            name: SmolStr::new_static("E2E"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: pane_id.clone(),
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: Some(
                            widget::persistence::VersionedWidgetConfig::encode(&initial_tabs)
                                .expect("initial tabs"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let first_tab_label = |h: &TestHarness| -> String {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_desc(n.id, chrome.header_slot)
            })
            .and_then(|n| n.a11y_label)
            .expect("tab label")
    };

    assert_eq!(first_tab_label(&h), "BTC/USDT:USDT · 1m");

    h.market.set_catalog(scopes, listings);
    for route in [&binance_perp, &okx_swap, &lb_us] {
        h.market.state.write().timeframes.insert(
            route.clone(),
            vec![
                market_model::TimeFrame::Minute1,
                market_model::TimeFrame::Minute15,
            ],
        );
        h.market
            .state
            .write()
            .adjustments
            .insert(route.clone(), vec![market_model::Adjustment::None]);
    }
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    assert_eq!(first_tab_label(&h), "BTC/USDT:USDT · 1m");

    let (coins_pt, header_slot) = {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let pick_btns: Vec<_> = dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some("Select instrument")
            })
            .collect();
        assert_eq!(pick_btns.len(), 1);
        assert!(is_desc(pick_btns[0].id, chrome.header_slot));
        let tab_pill = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_desc(n.id, chrome.header_slot)
            })
            .expect("tab pill")
            .id;
        let mut stack = vec![tab_pill];
        let mut saw_binance = false;
        let mut saw_coins = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node) {
                if img.resource_id == IconName::BrandBinance.resource_id() {
                    saw_binance = true;
                }
                if img.resource_id == IconName::Coins.resource_id() {
                    saw_coins = true;
                }
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(saw_binance);
        assert!(saw_coins);
        (
            LogicalPoint::new(
                px(pick_btns[0].x + pick_btns[0].width * 0.5),
                px(pick_btns[0].y + pick_btns[0].height * 0.5),
            ),
            chrome.header_slot,
        )
    };

    h.pointer_down(coins_pt);
    h.pointer_up(coins_pt);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(h.shell.selector_modal().kind(), Some(SelectorKind::Trading));
    let check_visible = |win: &ui::app::Window| -> Vec<String> {
        dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible)
            .filter_map(|n| n.text)
            .collect()
    };
    let visible_perp = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_perp.iter().any(|t| t == "BTC/USDT:USDT"));
    assert!(visible_perp.iter().any(|t| t == "PERP"));
    let expected_summary = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .selection_summary();
    assert!(expected_summary.starts_with("BTC/USDT:USDT · Binance / "));
    assert!(visible_perp.iter().any(|t| t == expected_summary.as_str()));
    assert!(!visible_perp.iter().any(|t| t.contains("BTCUSDT")));

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(binance_spot.clone());
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_spot = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_spot.iter().any(|t| t == "BTC/USDT"));
    assert!(visible_spot.iter().any(|t| t == "SPOT"));
    assert!(!visible_spot.iter().any(|t| t.contains("BTCUSDT")));

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(okx_swap.clone());
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_okx = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_okx.iter().any(|t| t == "BTC/USD:BTC"));
    assert!(visible_okx.iter().any(|t| t == "BTC/USDT:USDT-261225"));
    assert!(
        visible_okx
            .iter()
            .any(|t| t == "BTC/USD:BTC-261225-100000-C")
    );
    assert!(visible_okx.iter().any(|t| t == "PERP"));
    assert!(visible_okx.iter().any(|t| t == "FUT"));
    assert!(visible_okx.iter().any(|t| t == "OPT"));
    for forbidden in ["BTC-USD-SWAP", "BTC-USDT-261225", "BTC-USD-261225-100000-C"] {
        assert!(!visible_okx.iter().any(|t| t.contains(forbidden)));
    }

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(hl_out.clone());
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_hl = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_hl.iter().any(|t| t == "BTC > 100k? (Yes)"));
    assert!(visible_hl.iter().any(|t| t == "OUTCOME"));
    assert!(!visible_hl.iter().any(|t| t.contains("#291030")));

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(lb_us.clone());
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_lb = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_lb.iter().any(|t| t == "AAPL/USD"));
    assert!(visible_lb.iter().any(|t| t == "Apple Inc. - Common Stock"));
    assert!(visible_lb.iter().any(|t| t == "SPOT"));
    assert!(!visible_lb.iter().any(|t| t.contains("AAPL.US")));
    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.set_query(SmolStr::new_static("Apple Inc."));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "AAPL/USD"
        );
        trading.set_query(SmolStr::new_static("AAPL.US"));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "AAPL/USD"
        );
        trading.select_scope(okx_swap.clone());
        trading.set_query(SmolStr::new_static("BTC-USD-SWAP"));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "BTC/USD:BTC"
        );
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());

    assert_eq!(first_tab_label(&h), "BTC/USD:BTC · 1m");

    let coins_pt_2 = {
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let tab_pill = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible && n.a11y_role == Some(accesskit::Role::Tab) && is_desc(n.id, header_slot)
            })
            .expect("tab pill")
            .id;
        let mut stack = vec![tab_pill];
        let mut saw_okx = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node)
                && img.resource_id == IconName::BrandOkx.resource_id()
            {
                saw_okx = true;
                break;
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(saw_okx);
        let btn = widget::test_support::assertions::find_node_by_a11y(
            win,
            accesskit::Role::Button,
            "Select instrument",
        )
        .expect("tab coins btn");
        LogicalPoint::new(px(btn.x + btn.width * 0.5), px(btn.y + btn.height * 0.5))
    };

    h.pointer_down(coins_pt_2);
    h.pointer_up(coins_pt_2);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());
    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(lb_us.clone());
        trading.set_query(SmolStr::new_static("AAPL"));
        assert!(!trading.filtered_listings().is_empty());
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    assert_eq!(first_tab_label(&h), "AAPL/USD · 1m");

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("update locale");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            widget::test_support::assertions::find_node_by_a11y(
                win,
                accesskit::Role::Button,
                "选择标的",
            )
            .is_some(),
            "coins button a11y label must localize to ZhCn"
        );
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let tab_pill = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible && n.a11y_role == Some(accesskit::Role::Tab) && is_desc(n.id, header_slot)
            })
            .expect("tab pill")
            .id;
        let mut stack = vec![tab_pill];
        let mut saw_lb = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node)
                && img.resource_id == IconName::BrandLongbridge.resource_id()
            {
                saw_lb = true;
                break;
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(saw_lb);
        assert_no_visible_text_overlap(win);
    }
}

#[test]
fn updater_dialog_blocks_escape_during_downloading_and_ready_to_install() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.1.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        SmolStr::new_static("en"),
        "Release notes for escape guard verification.".to_owned(),
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 1, 0),
        notes,
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);

    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });

    h.shell.updater_dialog_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.updater_dialog().is_open());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.updater_dialog().is_open());
    h.step_ms(180.0);

    h.shell.updater_dialog_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.updater_dialog().is_open());

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 500_000, 1_000_000, 18.4);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(50),
                ..
            }
        )
    });
    h.step_ms(16.0);

    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(180.0);
    assert!(
        h.shell.updater_dialog().is_open(),
        "Esc must not close UpdaterDialog during Downloading"
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );

    h.downloads.complete(task_id);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::ReadyToInstall { .. }
        )
    });
    h.step_ms(16.0);

    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(180.0);
    assert!(
        h.shell.updater_dialog().is_open(),
        "Esc must not close UpdaterDialog during ReadyToInstall"
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
}

#[test]
fn trading_selector_search_all_fields_five_badges_long_description_and_preload_postload_consistency()
 {
    use market_model::{
        HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP,
    };
    use widget::test_support::assertions::{assert_no_visible_text_overlap, dom_nodes};

    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let hl_out = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let tab_symbols = [
        "BTC/USDT:USDT",
        "AAPL/USD",
        "HYPE/USDC#107",
        "BTC/USD:BTC-261225-100000-C",
        "BTC > 74456 (Yes)",
    ];
    let tab_routes = [
        binance_perp.clone(),
        lb_us.clone(),
        hl_spot.clone(),
        okx_swap.clone(),
        hl_out.clone(),
    ];

    let pane_id = widget::identity::PaneId::new_static("pane-ob-preload");
    let initial_tabs = widget::instrument_tabs::InstrumentTabsConfig::from_tabs(
        tab_symbols
            .iter()
            .zip(tab_routes.iter())
            .enumerate()
            .map(
                |(idx, (sym, route))| widget::instrument_tabs::InstrumentTabEntry {
                    id: widget::identity::TabId::new(format!("tab-pre-{idx}")),
                    selection: Some(InstrumentSelection::new(ListingKey::new(
                        route.clone(),
                        *sym,
                    ))),
                    pinned: true,
                    config: widget::instrument_tabs::DefaultTabConfig {},
                },
            )
            .collect(),
        0,
    );
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(widget::identity::WorkspaceId::new_static("ws-ob-preload")),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: widget::identity::WorkspaceId::new_static("ws-ob-preload"),
            name: SmolStr::new_static("PreloadConsistency"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: pane_id.clone(),
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        config: Some(
                            widget::persistence::VersionedWidgetConfig::encode(&initial_tabs)
                                .expect("initial tabs"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let fixed = "2026-07-15T14:30:00Z".parse::<Timestamp>().expect("ts");
    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let collect_tab_labels = |h: &TestHarness| -> Vec<String> {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_desc(n.id, chrome.header_slot)
            })
            .filter_map(|n| n.a11y_label)
            .collect()
    };

    let labels_before_load = collect_tab_labels(&h);
    assert_eq!(
        labels_before_load,
        tab_symbols
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    let binance_perp_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    let okx_spot_inst = Instrument::Spot {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let okx_fut_inst = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
    };
    let okx_opt_inst = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
        strike: parse_decimal("100000.00").expect("dec"),
        option_kind: OptionKind::Call,
    };
    let hl_spot_disambig_inst = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("107")),
    };
    let hl_perp_kpepe_inst = Instrument::Perpetual {
        base: SmolStr::new_static("kPEPE"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let hl_out_inst = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 74456"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let lb_aapl_inst = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let lb_brk_inst = Instrument::Spot {
        base: SmolStr::new_static("BRK.B"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };

    let long_company_desc = "Berkshire Hathaway Inc. - Class B Common Stock With Very Long Company Name That Must Ellipsize Before Primary Symbol";
    let forbidden_natives = [
        "BTCUSDT",
        "ETH-USDT",
        "BTC-USDT-261225",
        "BTC-USD-261225-100000-C",
        "AAPL.US",
        "BRK.B.US",
        "@107",
        "#291030",
    ];

    let listings = vec![
        ListingInfo {
            key: binance_perp_inst.listing_key(binance_perp.clone()),
            instrument: binance_perp_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("0.001").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_spot_inst.listing_key(okx_spot.clone()),
            instrument: okx_spot_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("ETH-USDT"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("0.001").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: okx_fut_inst.listing_key(okx_swap.clone()),
            instrument: okx_fut_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USDT-261225"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_opt_inst.listing_key(okx_swap.clone()),
            instrument: okx_opt_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USD-261225-100000-C"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_spot_disambig_inst.listing_key(hl_spot.clone()),
            instrument: hl_spot_disambig_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@107"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_perp_kpepe_inst.listing_key(hl_perp.clone()),
            instrument: hl_perp_kpepe_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("kPEPE"),
            price_tick: parse_decimal("0.00001").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: hl_out_inst.listing_key(hl_out.clone()),
            instrument: hl_out_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("#291030"),
            price_tick: parse_decimal("0.0001").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::OutcomeShares,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: lb_aapl_inst.listing_key(lb_us.clone()),
            instrument: lb_aapl_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc. - Common Stock")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: lb_brk_inst.listing_key(lb_us.clone()),
            instrument: lb_brk_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static(long_company_desc)),
            native_symbol: SmolStr::new_static("BRK.B.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
    ];
    let scopes = vec![
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_spot,
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_out.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
    ];

    h.market.set_catalog(scopes, listings);
    for venue in [
        VenueId::Binance,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Longbridge,
    ] {
        h.market.set_venue_state(venue, VenueLoadState::Loaded);
    }
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let labels_after_load = collect_tab_labels(&h);
    assert_eq!(labels_after_load, labels_before_load);

    let assert_no_native_leaks = |h: &TestHarness, active_query: Option<&str>| {
        let win = h.headless.window(h.win_id).expect("win");
        for node in dom_nodes(win).into_iter().filter(|n| n.visible) {
            let is_active_search_input = active_query.is_some_and(|q| {
                node.a11y_role == Some(accesskit::Role::TextInput)
                    && node.text.as_deref() == Some(q)
            });
            if !is_active_search_input {
                for txt in [&node.text, &node.a11y_label].into_iter().flatten() {
                    for native in forbidden_natives {
                        assert!(
                            !txt.contains(native),
                            "native_symbol `{native}` leaked into UI node text `{txt}`"
                        );
                    }
                }
            }
            if let Some(tip) = win.tooltip(node.id) {
                for native in forbidden_natives {
                    assert!(
                        !tip.contains(native),
                        "native_symbol `{native}` leaked into tooltip `{tip}`"
                    );
                }
            }
        }
    };
    assert_no_native_leaks(&h, None);

    let coins_pt = {
        let win = h.headless.window(h.win_id).expect("win");
        let btn = widget::test_support::assertions::find_node_by_a11y(
            win,
            accesskit::Role::Button,
            "Select instrument",
        )
        .expect("coins btn");
        LogicalPoint::new(px(btn.x + btn.width * 0.5), px(btn.y + btn.height * 0.5))
    };
    h.pointer_down(coins_pt);
    h.pointer_up(coins_pt);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());

    let mut seen_badges: Vec<String> = Vec::new();
    let collect_visible_texts = |h: &TestHarness| -> Vec<String> {
        let win = h.headless.window(h.win_id).expect("win");
        dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible)
            .filter_map(|n| n.text)
            .collect()
    };

    for (route, query, expected_sym, expected_badge) in [
        (&binance_perp, "BTCUSDT", "BTC/USDT:USDT", "PERP"),
        (&okx_swap, "BTC-USDT-261225", "BTC/USDT:USDT-261225", "FUT"),
        (
            &okx_swap,
            "BTC-USD-261225-100000-C",
            "BTC/USD:BTC-261225-100000-C",
            "OPT",
        ),
        (&hl_out, "#291030", "BTC > 74456 (Yes)", "OUTCOME"),
        (&hl_perp, "kPEPE", "kPEPE/USDC:USDC", "PERP"),
        (&hl_perp, "USDC", "kPEPE/USDC:USDC", "PERP"),
        (&lb_us, "AAPL.US", "AAPL/USD", "SPOT"),
        (&lb_us, "Berkshire Hathaway", "BRK.B/USD", "SPOT"),
        (&hl_spot, "@107", "HYPE/USDC#107", "SPOT"),
    ] {
        {
            let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
            trading.select_scope(route.clone());
            trading.set_query(SmolStr::new(query));
            assert_eq!(
                trading.filtered_listings().len(),
                1,
                "query `{query}` expected 1 match"
            );
            assert_eq!(
                trading.filtered_listings()[0].key.symbol.as_str(),
                expected_sym
            );
            assert!(trading.selection_summary().starts_with(expected_sym));
            for native in forbidden_natives {
                assert!(!trading.selection_summary().contains(native));
            }
        }
        for _ in 0..3 {
            h.step_ms(16.0);
        }
        let texts = collect_visible_texts(&h);
        assert!(texts.iter().any(|t| t == expected_sym));
        assert!(texts.iter().any(|t| t == expected_badge));
        if !seen_badges.iter().any(|b| b == expected_badge) {
            seen_badges.push(expected_badge.to_owned());
        }
        assert_no_native_leaks(&h, Some(query));
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
    }

    seen_badges.sort();
    assert_eq!(seen_badges, vec!["FUT", "OPT", "OUTCOME", "PERP", "SPOT"]);

    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(lb_us.clone());
        trading.set_query(SmolStr::new_static("BRK.B"));
    }
    for _ in 0..3 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let modal_node = h
            .shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal()
            .expect("modal node");
        let is_desc = |mut node: ui::tree::NodeId, anc: ui::tree::NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let modal_texts: Vec<_> = dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible && is_desc(n.id, modal_node) && n.text.is_some())
            .collect();
        let brk_nodes: Vec<_> = modal_texts
            .iter()
            .filter(|n| n.text.as_deref() == Some("BRK.B/USD"))
            .collect();
        assert_eq!(
            brk_nodes.len(),
            1,
            "BRK.B/USD must appear once in row without duplicating base/quote on the right"
        );
        assert!(
            brk_nodes[0].width > 40.0,
            "primary symbol BRK.B/USD must not be truncated by long description, width={}",
            brk_nodes[0].width
        );
        assert!(
            modal_texts
                .iter()
                .any(|n| n.text.as_deref() == Some(long_company_desc))
        );
        assert_no_visible_text_overlap(win);
    }

    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(lb_us);
        trading.set_query(SmolStr::new_static("BRK.B.US"));
    }
    for _ in 0..3 {
        h.step_ms(16.0);
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    h.step_ms(200.0);
    assert!(!h.shell.selector_modal().is_open());
    let labels_after_pick = collect_tab_labels(&h);
    assert_eq!(labels_after_pick[0], "BRK.B/USD");
    assert_no_native_leaks(&h, None);
}

#[test]
fn trading_selector_overlay_scrollbars_drag_and_zero_gutter() {
    use ui::controls::scrollbar::{
        EDGE_INSET_PX, THUMB_EXPANDED_THICKNESS_PX, THUMB_REST_THICKNESS_PX,
    };

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let mut scopes = Vec::new();
    let mut listings = Vec::new();
    let primary_route = VenueRoute::new(VenueId::Binance, "s00");
    let small_route = VenueRoute::new(VenueId::Okx, "small");

    for s in 0..20 {
        let route = if s == 0 {
            primary_route.clone()
        } else {
            VenueRoute::new(VenueId::Binance, format_smolstr!("s{s:02}"))
        };
        scopes.push(ScopeDescriptor {
            route: route.clone(),
            has_catalog: true,
            capabilities: spot_caps(),
        });
        if s == 0 {
            for i in 0..30 {
                let base = format_smolstr!("SYM{i:02}");
                listings.push(make_listing(
                    route.clone(),
                    format_smolstr!("SYM{i:02}USDT").as_str(),
                    base.as_str(),
                    InstrumentKind::Spot,
                ));
            }
        } else {
            listings.push(make_listing(
                route,
                format_smolstr!("ALT{s:02}USDT").as_str(),
                format_smolstr!("ALT{s:02}").as_str(),
                InstrumentKind::Spot,
            ));
        }
    }
    scopes.push(ScopeDescriptor {
        route: small_route.clone(),
        has_catalog: true,
        capabilities: spot_caps(),
    });
    for i in 0..3 {
        let base = format_smolstr!("MINI{i}");
        listings.push(make_listing(
            small_route.clone(),
            format_smolstr!("MINI{i}USDT").as_str(),
            base.as_str(),
            InstrumentKind::Spot,
        ));
    }

    h.market.set_catalog(scopes, listings);
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);

    let _picker = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::OrderBook,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: Some(InstrumentSelection::new(ListingKey::new(
                primary_route.clone(),
                "SYM00/USDT",
            ))),
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let (
        list_host,
        list_thumb,
        list_hit,
        list_host_rect,
        scope_vp,
        scope_thumb,
        scope_hit,
        scope_vp_rect,
    ) = {
        let win = h.headless.window(h.win_id).expect("win");
        let trading = h
            .shell
            .selector_modal()
            .trading()
            .expect("trading selector");
        let list_sb = trading.list_scrollbar().expect("list scrollbar");
        let scope_sb = trading.scope_scrollbar().expect("scope scrollbar");
        assert!(
            list_sb.is_visible(),
            "list scrollbar must be visible for 30 rows"
        );
        assert!(
            scope_sb.is_visible(),
            "scope scrollbar must be visible for 21 scopes"
        );

        let lh = trading.list_host().expect("list host");
        let lh_rect = win.node_screen_rect(lh);
        let l_rect = win
            .node_motion(list_sb.thumb())
            .rect_override()
            .expect("list thumb rect_override");
        assert!(
            (l_rect[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "list rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            l_rect[2]
        );
        assert!(
            ((l_rect[0] + l_rect[2]) - (lh_rect.origin.x.0 + lh_rect.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5,
            "list thumb must hug right edge with {EDGE_INSET_PX}px inset"
        );

        let list_children = win.children(lh);
        let rows_slot = list_children[0];
        let rows_rect = win.node_screen_rect(rows_slot);
        assert!(
            (rows_rect.origin.x.0 - lh_rect.origin.x.0).abs() < 0.5
                && (rows_rect.size.width.0 - lh_rect.size.width.0).abs() < 0.5,
            "list_rows_slot must have zero asymmetric right gutter: rows={rows_rect:?}, host={lh_rect:?}"
        );
        let first_row = win.children(rows_slot)[0];
        let row_rect = win.node_screen_rect(first_row);
        assert!(
            (row_rect.origin.x.0 - lh_rect.origin.x.0).abs() < 0.5
                && (row_rect.size.width.0 - lh_rect.size.width.0).abs() < 0.5,
            "listing row must fill full host width without scrollbar gutter: row={row_rect:?}, host={lh_rect:?}"
        );

        let svp = trading.scope_vp().expect("scope vp");
        let svp_rect = win.node_screen_rect(svp);
        let s_rect = win
            .node_motion(scope_sb.thumb())
            .rect_override()
            .expect("scope thumb rect_override");
        assert!(
            (s_rect[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "scope rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            s_rect[2]
        );
        assert!(
            ((s_rect[0] + s_rect[2])
                - (svp_rect.origin.x.0 + svp_rect.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5,
            "scope thumb must hug right edge with {EDGE_INSET_PX}px inset"
        );

        (
            lh,
            list_sb.thumb(),
            list_sb.hit_target(),
            lh_rect,
            svp,
            scope_sb.thumb(),
            scope_sb.hit_target(),
            svp_rect,
        )
    };
    let _ = (list_host, scope_vp);

    let list_hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(list_hit)
            .rect_override()
            .expect("list hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(list_hit_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let trading = h.shell.selector_modal().trading().expect("trading");
        let list_sb = trading.list_scrollbar().expect("list sb");
        assert!(list_sb.is_expanded());
        let exp_w = win
            .node_motion(list_thumb)
            .rect_override()
            .expect("expanded list thumb")[2];
        assert!(
            (exp_w - THUMB_EXPANDED_THICKNESS_PX).abs() < 0.2,
            "expanded list thumb width must reach {THUMB_EXPANDED_THICKNESS_PX}, got {exp_w}"
        );
    }

    h.pointer_down(list_hit_center);
    h.step_ms(16.0);
    let list_bottom = LogicalPoint::new(
        list_hit_center.x,
        px(list_host_rect.origin.y.0 + list_host_rect.size.height.0),
    );
    h.move_pointer(list_bottom);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let trading = h.shell.selector_modal().trading().expect("trading");
        let list_sb = trading.list_scrollbar().expect("list sb");
        assert!(
            list_sb.is_dragging(),
            "list scrollbar drag must remain active across rows_slot refreshes"
        );
        assert_eq!(
            trading.scroll_offset(),
            16,
            "100% thumb drag must reach last row offset (30 - 14 = 16)"
        );
        let texts = h.collect_subtree_texts(list_host);
        assert!(
            texts.iter().any(|(_, t)| t == "SYM29/USDT"),
            "last row SYM29/USDT must be rendered at max scroll offset"
        );
    }

    let list_mid = LogicalPoint::new(
        list_hit_center.x,
        px(list_hit_center.y.0 + list_host_rect.size.height.0 * 0.35),
    );
    h.move_pointer(list_mid);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let trading = h.shell.selector_modal().trading().expect("trading");
        assert!(trading.scroll_offset() > 0 && trading.scroll_offset() < 16);
    }
    h.pointer_up(list_mid);
    h.step_ms(16.0);
    assert!(
        !h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .list_scrollbar()
            .expect("list sb")
            .is_dragging()
    );

    let scope_hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(scope_hit)
            .rect_override()
            .expect("scope hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(scope_hit_center);
    h.pointer_down(scope_hit_center);
    h.step_ms(16.0);
    let scope_bottom = LogicalPoint::new(
        scope_hit_center.x,
        px(scope_vp_rect.origin.y.0 + scope_vp_rect.size.height.0),
    );
    h.move_pointer(scope_bottom);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let trading = h.shell.selector_modal().trading().expect("trading");
        let scope_sb = trading.scope_scrollbar().expect("scope sb");
        assert!(scope_sb.is_dragging());
        assert!(trading.scope_scroll_offset() > 0);
        let texts = h.collect_subtree_texts(scope_vp);
        assert!(
            texts.iter().any(|(_, t)| t == "SMALL"),
            "last scope SMALL must be reachable at 100% scope scrollbar drag"
        );
        let _ = scope_thumb;
    }
    h.pointer_up(scope_bottom);
    h.step_ms(16.0);

    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(small_route);
    }
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let trading = h.shell.selector_modal().trading().expect("trading");
        let list_sb = trading.list_scrollbar().expect("list sb");
        assert!(
            !list_sb.is_visible(),
            "list scrollbar must hide when filtered scope fits"
        );
        assert_eq!(
            win.node_motion(list_sb.thumb()).rect_override(),
            Some([0.0; 4])
        );
    }
}

#[test]
fn prediction_selector_overlay_scrollbar_and_symmetric_gutter() {
    use ui::controls::scrollbar::{EDGE_INSET_PX, THUMB_REST_THICKNESS_PX};
    use widget::test_support::assertions::dom_nodes;

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    h.market.set_catalog(
        vec![ScopeDescriptor {
            route: route.clone(),
            has_catalog: true,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
        }],
        Vec::new(),
    );
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);

    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let events: Vec<PredictionEventCard> = (0..16)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: route.clone(),
                event_id: format_smolstr!("ev-{i}"),
            },
            title: format_smolstr!("Prediction Event {i}"),
            category: cat_macro.clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: None,
            liquidity: None,
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Yes"),
                probability: Some(parse_decimal("0.55").expect("dec")),
            }],
        })
        .collect();

    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events,
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );

    let _picker = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.cards().len() == 16)
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let modal_node = h
        .shell
        .selector_modal()
        .prediction()
        .expect("prediction")
        .mounted_modal()
        .expect("prediction modal");

    let (vp_node, hit_node, outer_rect) = {
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: NodeId, anc: NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let sv = dom_nodes(win)
            .into_iter()
            .find(|n| is_desc(n.id, modal_node) && n.a11y_role == Some(accesskit::Role::ScrollView))
            .expect("prediction ScrollView")
            .id;
        let outer = win.parent(sv).expect("ScrollArea outer");
        let outer_children = win.children(outer);
        assert!(outer_children.len() >= 3);
        let thumb = outer_children[1];
        let hit = outer_children[2];

        let outer_r = win.node_screen_rect(outer);
        let vp_r = win.node_screen_rect(sv);
        let grid = win.children(sv)[0];
        let grid_r = win.node_screen_rect(grid);

        let left_pad = grid_r.origin.x.0 - vp_r.origin.x.0;
        let right_pad =
            (vp_r.origin.x.0 + vp_r.size.width.0) - (grid_r.origin.x.0 + grid_r.size.width.0);
        assert!(
            (left_pad - right_pad).abs() < 0.5 && left_pad.abs() < 0.5,
            "prediction grid must have symmetric zero horizontal gutter: left={left_pad}, right={right_pad}"
        );

        let thumb_r = win
            .node_motion(thumb)
            .rect_override()
            .expect("prediction scrollbar thumb rect");
        assert!(
            (thumb_r[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "prediction rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            thumb_r[2]
        );
        assert!(
            ((thumb_r[0] + thumb_r[2])
                - (outer_r.origin.x.0 + outer_r.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5
        );
        (sv, hit, outer_r)
    };

    let hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(hit_node)
            .rect_override()
            .expect("prediction hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(hit_center);
    h.pointer_down(hit_center);
    let drag_end = LogicalPoint::new(
        hit_center.x,
        px(outer_rect.origin.y.0 + outer_rect.size.height.0),
    );
    h.move_pointer(drag_end);
    h.pointer_up(drag_end);
    h.step_ms(16.0);
    let scroll_y = h
        .headless
        .window(h.win_id)
        .expect("win")
        .scroll_offset(vp_node)
        .y
        .0;
    assert!(
        scroll_y > 10.0,
        "prediction scrollbar thumb drag must scroll viewport, got y={scroll_y}"
    );
}

#[test]
fn updater_dialog_overlay_scrollbar_and_symmetric_gutter() {
    use ui::controls::scrollbar::{EDGE_INSET_PX, THUMB_REST_THICKNESS_PX};
    use widget::test_support::assertions::dom_nodes;

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut notes_text = String::from("# Release v9.9.9\n\n");
    for idx in 1..=60 {
        notes_text.push_str(&format!(
            "- Release note item #{idx} with detailed changelog text\n"
        ));
    }
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://example.com/kytrix-installer.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(SmolStr::new_static("en"), notes_text.clone());
    notes.insert(SmolStr::new_static("zh-CN"), notes_text);
    let manifest = ReleaseManifest {
        version: Version::new(9, 9, 9),
        notes,
        pub_date: None,
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest), fixed);
    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(2), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });
    h.shell.updater_dialog_mut().open();
    for _ in 0..14 {
        h.step_ms(16.0);
    }

    let modal_node = h
        .shell
        .updater_dialog()
        .mounted_modal()
        .expect("updater modal");

    let (vp_node, hit_node, outer_rect) = {
        let win = h.headless.window(h.win_id).expect("win");
        let is_desc = |mut node: NodeId, anc: NodeId| -> bool {
            loop {
                if node == anc {
                    return true;
                }
                let Some(p) = win.parent(node) else {
                    return false;
                };
                node = p;
            }
        };
        let sv = dom_nodes(win)
            .into_iter()
            .find(|n| is_desc(n.id, modal_node) && n.a11y_role == Some(accesskit::Role::ScrollView))
            .expect("updater ScrollView")
            .id;
        let outer = win.parent(sv).expect("ScrollArea outer");
        let outer_children = win.children(outer);
        assert!(outer_children.len() >= 3);
        let thumb = outer_children[1];
        let hit = outer_children[2];

        let outer_r = win.node_screen_rect(outer);
        let vp_r = win.node_screen_rect(sv);
        let notes_content = win.children(sv)[0];
        let notes_r = win.node_screen_rect(notes_content);

        let left_pad = notes_r.origin.x.0 - vp_r.origin.x.0;
        let right_pad =
            (vp_r.origin.x.0 + vp_r.size.width.0) - (notes_r.origin.x.0 + notes_r.size.width.0);
        assert!(
            (left_pad - right_pad).abs() < 0.5 && left_pad.abs() < 0.5,
            "updater notes_content must have zero asymmetric right gutter: left={left_pad}, right={right_pad}"
        );

        let thumb_r = win
            .node_motion(thumb)
            .rect_override()
            .expect("updater scrollbar thumb rect");
        assert!(
            (thumb_r[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "updater rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            thumb_r[2]
        );
        assert!(
            ((thumb_r[0] + thumb_r[2])
                - (outer_r.origin.x.0 + outer_r.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5
        );
        (sv, hit, outer_r)
    };

    let hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(hit_node)
            .rect_override()
            .expect("updater hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(hit_center);
    h.pointer_down(hit_center);
    let drag_end = LogicalPoint::new(
        hit_center.x,
        px(outer_rect.origin.y.0 + outer_rect.size.height.0),
    );
    h.move_pointer(drag_end);
    h.pointer_up(drag_end);
    h.step_ms(16.0);
    let scroll_y = h
        .headless
        .window(h.win_id)
        .expect("win")
        .scroll_offset(vp_node)
        .y
        .0;
    assert!(
        scroll_y > 10.0,
        "updater scrollbar thumb drag must scroll release notes viewport, got y={scroll_y}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_shell_renders_with_metal_backend_and_readback() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    let cur = h.headless.window(h.win_id).expect("win").viewport();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(cur.width.0 + 1.0), cur.height),
        ScaleFactor::ONE,
    );
    let out = h
        .headless
        .step_window(h.win_id, 16.0)
        .expect("macos shell step");
    assert!(out.did_render);
    assert!(
        out.render_stats.backend_name.starts_with("Metal("),
        "expected Metal backend, got `{}`",
        out.render_stats.backend_name
    );
    let img = h.headless.readback(h.win_id).expect("shell readback");
    assert!(img.width > 0 && img.height > 0);
    let bg = ui::theme::Theme::dark().palette.canvas.to_srgb_u8();
    let stats = img.region_stats(0, 0, img.width, img.height, bg, 6);
    assert!(
        stats.non_bg_ratio() > 0.01,
        "expected non-blank Metal shell readback, got {stats:?}"
    );
    h.headless
        .trim_idle_resources(h.win_id)
        .expect("trim shell idle");
}
