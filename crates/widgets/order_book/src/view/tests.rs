use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use app_config::widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};
use i18n::{language::codes::LanguageCode, translate::Translate};
use market_participants_connector::{
    catalog::{
        batch::CatalogEntry,
        display::catalog::DisplaySnapshot,
        error::{CatalogError, SourceError},
        store::Catalog,
        test_support,
    },
    market::{domain::DisconnectReason, error::MarketError},
};
use market_participants_model::{
    asset::AssetId,
    decimal::{Price, Quantity, Tick},
    listing::{
        listing_impl::ListingStatus,
        route::{VenueListingKey, VenueRoute},
        rules::ListingPrecision,
        venue::PriceBasis,
    },
    market::{
        book::{ListingOrderBookLevel, MarketSequence},
        price::MarketPrice,
        units::{MarketQuantity, QuantityUnit},
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    event::{Action, ActionSource},
    math::{LogicalPx, LogicalRect, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeKind},
    paint::{
        canvas::Canvas,
        primitive::{Primitive, Quad, QuadPaint},
        style::Clip,
    },
};
use widget::{
    category::WidgetCategory,
    config::WidgetConfigChange,
    cx::WidgetCx,
    protocol::RequestId,
    rpc::RpcCallError,
    status::{WidgetAction, WidgetState, WidgetStatus},
    test_support::WidgetTestApp,
    view::{HeaderGroup, WidgetView},
};

use super::*;
use crate::service::{OrderBookEventSubscription, OrderBookSource};

const PAGE: (LogicalPx, LogicalPx) = (px(640.0), px(360.0));

const FIXTURE_DEPTH: u16 = 5_000;

fn product_translate(language: LanguageCode) -> Translate {
    Translate::new(
        Rc::new(i18n::embedded::load().expect("the embedded locales load")),
        language,
    )
}

fn route() -> VenueRoute {
    test_support::spot_route()
}

fn listing(base: &str) -> VenueListingKey {
    test_support::listing_key(&route(), &format!("{base}USDT"))
}

fn selection(base: &str) -> InstrumentSelection {
    InstrumentSelection {
        listing: listing(base),
    }
}

fn quote_asset() -> AssetId {
    test_support::token(test_support::VENUE, "USDT")
}

fn base_asset() -> AssetId {
    test_support::token(test_support::VENUE, "BTC")
}

fn tick(value: &str) -> Tick {
    value.parse().expect("a tick should parse")
}

fn price(value: &str) -> Price {
    value.parse().expect("a price should parse")
}

fn quantity(value: &str) -> Quantity {
    value.parse().expect("a quantity should parse")
}

fn metadata() -> OrderBookMetadata {
    OrderBookMetadata {
        precision: ListingPrecision {
            price_tick: tick("1"),
            quantity_tick: tick("1"),
        },
        quote_asset: quote_asset(),
        quantity_unit: QuantityUnit::AssetUnits {
            asset: base_asset(),
        },
        depth: FIXTURE_DEPTH,
    }
}

fn level(price_value: &str, quantity_value: &str) -> ListingOrderBookLevel {
    ListingOrderBookLevel {
        price: MarketPrice {
            value: price(price_value),
            quote_asset: quote_asset(),
            basis: PriceBasis::PerAssetUnit,
        },
        quantity: MarketQuantity {
            value: quantity(quantity_value),
            unit: QuantityUnit::AssetUnits {
                asset: base_asset(),
            },
        },
    }
}

fn levels(entries: &[(&str, &str)]) -> Vec<ListingOrderBookLevel> {
    entries
        .iter()
        .map(|(price, quantity)| level(price, quantity))
        .collect()
}

fn snapshot(sequence: u64, asks: &[(&str, &str)], bids: &[(&str, &str)]) -> OrderBookSnapshot {
    snapshot_with_metadata(sequence, asks, bids, metadata())
}

fn snapshot_with_metadata(
    sequence: u64,
    asks: &[(&str, &str)],
    bids: &[(&str, &str)],
    metadata: OrderBookMetadata,
) -> OrderBookSnapshot {
    OrderBookSnapshot {
        asks: levels(asks).into(),
        bids: levels(bids).into(),
        sequence: MarketSequence::Numeric(sequence),
        metadata,
    }
}

fn config(selected: Option<&str>) -> OrderBookConfig {
    OrderBookConfig {
        selection: selected.map(selection),
        ..OrderBookConfig::default()
    }
}

fn default_entry() -> CatalogEntry {
    test_support::entry(
        &route(),
        test_support::spot_token(test_support::VENUE, "BTC", "USDT"),
        "BTCUSDT",
    )
}

fn eth_entry() -> CatalogEntry {
    test_support::entry(
        &route(),
        test_support::spot_token(test_support::VENUE, "ETH", "USDT"),
        "ETHUSDT",
    )
}

fn disconnect() -> MarketError {
    MarketError::Disconnected(DisconnectReason::Normal)
}

fn no_answer() -> CatalogError {
    CatalogError::Source(Box::new(SourceError::Network {
        reason: SmolStr::new_static("the test venue did not answer"),
    }))
}

fn recovery() -> WidgetAction {
    WidgetAction::new("common.retry", |_| {})
}

#[derive(Clone, Copy)]
struct PendingSource;

struct PendingSubscription;

impl OrderBookSource for PendingSource {
    type Subscription = PendingSubscription;

    fn subscribe_order_book(
        &self,
        _listing: VenueListingKey,
        _depth: u16,
    ) -> impl Future<Output = Result<Self::Subscription, MarketError>> + Send {
        std::future::pending()
    }
}

impl OrderBookEventSubscription for PendingSubscription {
    fn metadata(&self) -> OrderBookMetadata {
        metadata()
    }

    fn snapshot(&self) -> Option<OrderBookSnapshot> {
        None
    }

    fn synchronize(&mut self) -> impl Future<Output = Result<(), OrderBookStreamError>> + Send {
        std::future::pending()
    }

    fn recv(&mut self) -> impl Future<Output = Option<Result<(), OrderBookStreamError>>> + Send {
        std::future::pending()
    }
}

#[derive(Clone)]
struct FixtureDirectory {
    catalog: Arc<Catalog>,
    loaded: Rc<RefCell<Vec<VenueRoute>>>,
    depth: Option<u16>,
}

impl FixtureDirectory {
    fn new(catalog: Arc<Catalog>, loaded: bool, depth: Option<u16>) -> Self {
        let loaded = if loaded { vec![route()] } else { Vec::new() };
        Self {
            catalog,
            loaded: Rc::new(RefCell::new(loaded)),
            depth,
        }
    }

    fn load(&self, route: VenueRoute) {
        let mut loaded = self.loaded.borrow_mut();
        if !loaded.contains(&route) {
            loaded.push(route);
        }
    }

    fn unload(&self, route: &VenueRoute) {
        self.loaded.borrow_mut().retain(|held| held != route);
    }
}

impl MarketDirectory for FixtureDirectory {
    fn loaded_scopes(&self) -> Arc<[LoadedScope]> {
        self.loaded
            .borrow()
            .iter()
            .map(|route| LoadedScope {
                route: route.clone(),
                capabilities: vec![CapabilityId::OrderBook],
                provides_catalog: true,
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn any_market_loaded(&self) -> bool {
        self.loaded
            .borrow()
            .iter()
            .any(|route| market_venues().contains(&route.venue))
    }

    fn is_loaded(&self, route: &VenueRoute) -> bool {
        self.loaded.borrow().iter().any(|held| held == route)
    }

    fn contains(&self, listing: &VenueListingKey) -> Result<bool, CatalogError> {
        self.catalog.contains(listing)
    }

    fn listing(&self, listing: &VenueListingKey) -> Option<Arc<CatalogEntry>> {
        self.catalog.cached_listing(listing)
    }

    fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(&self.catalog)
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Option<u16> {
        self.depth
    }

    fn display(&self) -> DisplaySnapshot {
        self.catalog.cached_display()
    }
}

struct Fixture {
    harness: WidgetTestApp,
    widget: OrderBookWidget,
    directory: FixtureDirectory,
    status: WidgetStatus,
    page: NodeId,
    left: NodeId,
    right: NodeId,
    publishes: Rc<Cell<usize>>,
}

impl Fixture {
    fn new(config: OrderBookConfig, entries: Vec<CatalogEntry>, loaded: bool) -> Self {
        Self::with_depth(config, entries, loaded, Some(FIXTURE_DEPTH))
    }

    fn with_depth(
        config: OrderBookConfig,
        entries: Vec<CatalogEntry>,
        loaded: bool,
        depth: Option<u16>,
    ) -> Self {
        let mut harness = WidgetTestApp::with_translate(product_translate(LanguageCode::En));
        let fixture = test_support::Fixture::new(entries.clone());
        if !entries.is_empty() {
            test_support::publish_fixture_route(fixture.catalog(), &route(), entries)
                .expect("the fixture route should publish its catalogue");
        }
        let catalog = Arc::clone(fixture.catalog_arc());
        let directory = FixtureDirectory::new(Arc::clone(&catalog), loaded, depth);
        let scope = harness.scope();
        let status = WidgetStatus::new(harness.app_mut(), scope);
        let page = leaf(&mut harness, "TEST_ORDER_BOOK_PAGE", PAGE);
        let left = leaf(
            &mut harness,
            "TEST_ORDER_BOOK_HEADER_LEFT",
            (px(320.0), px(32.0)),
        );
        let right = leaf(
            &mut harness,
            "TEST_ORDER_BOOK_HEADER_RIGHT",
            (px(320.0), px(32.0)),
        );
        let publishes: Rc<Cell<usize>> = Rc::new(Cell::new(0));
        let counted = Rc::clone(&publishes);
        let change = WidgetConfigChange::new(move |_| {
            counted.set(counted.get() + 1);
        });
        let directory_handle: Rc<dyn MarketDirectory> = Rc::new(directory.clone());
        let widget = harness.with_cx(|cx| {
            OrderBookWidget::with_source(
                config,
                PendingSource,
                directory_handle,
                status,
                change,
                recovery(),
                cx,
            )
        });
        let mut fixture = Self {
            harness,
            widget,
            directory,
            status,
            page,
            left,
            right,
            publishes,
        };
        fixture.load();
        fixture
    }

    fn with_cx<R>(&mut self, body: impl FnOnce(&mut OrderBookWidget, &mut WidgetCx<'_>) -> R) -> R {
        let widget = &mut self.widget;
        self.harness.with_cx(|cx| body(widget, cx))
    }

    fn load(&mut self) {
        self.with_cx(|widget, cx| widget.load(cx));
    }

    fn sync(&mut self) {
        self.with_cx(|widget, cx| {
            widget.sync(cx).expect("the widget syncs");
        });
    }

    fn body(&mut self) {
        let parent = self.page;
        self.with_cx(|widget, cx| {
            widget.body(parent, cx).expect("the body builds");
        });
    }

    fn headers(&mut self) {
        let (left, right) = (self.left, self.right);
        self.with_cx(|widget, cx| {
            widget
                .header(HeaderGroup::Left, left, cx)
                .expect("the left group builds");
            widget
                .header(HeaderGroup::Right, right, cx)
                .expect("the right group builds");
        });
    }

    fn drain(&mut self) {
        self.harness.drain();
    }

    fn status(&self) -> WidgetState {
        self.status.state(self.harness.app())
    }

    fn app(&self) -> &App {
        self.harness.app()
    }

    fn tree(&self) -> &ui_core::node::tree::NodeTree {
        self.harness.tree()
    }

    fn key(&self) -> OrderBookStreamKey {
        OrderBookStreamKey::new(
            listing("BTC"),
            self.widget.config.price_multiplier,
            self.widget.config.window_size,
        )
    }

    fn apply_latest(&mut self, snapshot: OrderBookSnapshot) {
        let key = self.key();
        self.apply_latest_for(key, snapshot);
    }

    fn apply_latest_for(&mut self, key: OrderBookStreamKey, snapshot: OrderBookSnapshot) {
        let message = OrderBookStreamMessage::Snapshot(snapshot);
        self.with_cx(|widget, cx| widget.apply_latest(key, &message, cx));
    }

    fn apply_reliable(&mut self, status: OrderBookStatus) {
        let key = self.key();
        let message = OrderBookStreamMessage::Status(status);
        self.with_cx(|widget, cx| widget.apply_reliable(key, &message, cx));
    }

    fn apply_rpc(&mut self, request_id: RequestId, result: WidgetRpcResult<OrderBookProtocol>) {
        self.with_cx(|widget, cx| widget.apply_rpc(request_id, result, cx));
    }

    fn accept(&mut self, snapshot: OrderBookSnapshot) {
        let sequence = snapshot.sequence.clone();
        self.apply_latest(snapshot);
        self.apply_reliable(OrderBookStatus::Ready { revision: sequence });
    }

    fn frame(&mut self) {
        self.sync();
        self.drain();
    }

    fn draw(&mut self) {
        self.body();
        self.drain();
        self.frame();
        self.frame();
    }

    fn row_text(&self, side: RowSide, row: usize, column: usize) -> String {
        let list = match side {
            RowSide::Ask => self.widget.ask_list.as_ref(),
            RowSide::Bid => self.widget.bid_list.as_ref(),
        }
        .expect("the ladder list is built");
        let content = list
            .row_content_node(self.app(), row)
            .expect("the row is mounted");
        let container = self
            .tree()
            .child_at(content, 0)
            .expect("the row builds a container");
        let cell = self
            .tree()
            .child_at(container, column)
            .expect("the row has its three cells");
        self.harness.text_of(cell)
    }

    fn node(&self, id: &str) -> Option<NodeId> {
        self.harness.find_by_debug_prefix(self.page, id)
    }

    fn text(&self, id: &str) -> String {
        self.harness
            .text_of(self.node(id).unwrap_or_else(|| panic!("`{id}` is built")))
    }

    fn write_header_request(&mut self, request: HeaderRequest) {
        let signal = self.widget.header_requests;
        self.harness.with_cx(|cx| cx.write(&signal, Some(request)));
    }

    fn write_selection(&mut self, selection: InstrumentSelection) {
        let signal = self.widget.selection_requests;
        self.harness
            .with_cx(|cx| cx.write(&signal, Some(selection)));
    }
}

fn pane(loaded: bool) -> Fixture {
    Fixture::new(config(Some("BTC")), vec![default_entry()], loaded)
}

fn leaf(harness: &mut WidgetTestApp, id: &'static str, size: (LogicalPx, LogicalPx)) -> NodeId {
    harness.with_cx(|cx| {
        let root = cx.tree().root();
        NodeBuilder::boxed()
            .id(id)
            .style(
                StyleBuilder::new()
                    .width(size.0)
                    .height(size.1)
                    .flex_col()
                    .build(),
            )
            .build(cx.tree_mut(), root)
            .expect("the fixture box builds")
    })
}

fn canvas_node(harness: &WidgetTestApp, parent: NodeId, selector: &str) -> NodeId {
    let tree = harness.tree();
    let mut stack = vec![parent];
    let mut seen = Vec::new();
    while let Some(current) = stack.pop() {
        if let Some(id) = tree.debug_id(current) {
            if id == selector {
                return current;
            }
            seen.push(id.to_owned());
        }
        stack.extend(tree.children_ids(current).rev());
    }
    panic!("`{selector}` is not drawn; debug ids: {seen:?}");
}

fn canvas_of(harness: &WidgetTestApp, node: NodeId) -> &Canvas {
    match harness
        .tree()
        .get(node)
        .expect("the canvas node is alive")
        .kind()
    {
        NodeKind::Canvas(canvas) => canvas,
        _ => panic!("`{node:?}` is not a canvas node"),
    }
}

struct CanvasClip {
    clip: Clip,
    container: LogicalRect,
    canvas: LogicalRect,
}

impl CanvasClip {
    fn holds_the_canvas(&self) -> bool {
        (self.container.origin.x - self.canvas.origin.x).abs() <= px(0.01)
            && (self.container.origin.y - self.canvas.origin.y).abs() <= px(0.01)
            && (self.container.size.width - self.canvas.size.width).abs() <= px(0.01)
            && (self.container.size.height - self.canvas.size.height).abs() <= px(0.01)
    }
}

fn canvas_clip(harness: &WidgetTestApp, canvas: NodeId) -> CanvasClip {
    let tree = harness.tree();
    let container = tree
        .parent(canvas)
        .expect("the canvas is wrapped in its clip container");
    let container = tree.get(container).expect("the clip container is alive");
    CanvasClip {
        clip: container.clip(),
        container: container.layout().bounds,
        canvas: tree
            .get(canvas)
            .expect("the canvas node is alive")
            .layout()
            .bounds,
    }
}

fn canvas_arc(harness: &WidgetTestApp, parent: NodeId, selector: &str) -> Arc<Canvas> {
    let node = canvas_node(harness, parent, selector);
    match harness
        .tree()
        .get(node)
        .expect("the canvas node is alive")
        .kind()
    {
        NodeKind::Canvas(canvas) => Arc::clone(canvas),
        _ => panic!("`{selector}` is not a canvas node"),
    }
}

fn canvas_quads(canvas: &Canvas) -> Vec<Quad> {
    canvas
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Quad(quad) => Some(quad.clone()),
            _ => None,
        })
        .collect()
}

fn canvas_bar_widths(harness: &WidgetTestApp, parent: NodeId, selector: &str) -> Vec<LogicalPx> {
    canvas_quads(canvas_of(harness, canvas_node(harness, parent, selector)))
        .into_iter()
        .map(|quad| quad.bounds.size.width)
        .collect()
}

fn depth_is_animating(fixture: &Fixture) -> bool {
    fixture
        .harness
        .app()
        .animations_running(fixture.harness.window())
}

#[test]
fn a_widget_without_a_book_should_report_connecting_and_have_no_content() {
    let fixture = pane(true);

    assert_eq!(fixture.status(), WidgetState::Connecting);
    assert!(!fixture.widget.has_content());
    assert_eq!(
        fixture.widget.config(),
        Some(&config(Some("BTC"))),
        "the pane persists the scope and the drawing choices"
    );
}

#[test]
fn an_unloaded_market_should_leave_the_pane_waiting() {
    let fixture = pane(false);

    assert_eq!(
        fixture.status(),
        WidgetState::waiting(Notice::MarketNotLoaded {
            venues: vec![route().venue],
            supported: market_venues(),
        }),
        "the notice names the market the book is waiting for and every market it can read"
    );
    assert!(
        !fixture.status().is_failed(),
        "an unloaded market is a wait, not a failure"
    );
    assert_eq!(
        fixture.widget.config.selection,
        Some(selection("BTC")),
        "the choice the user stored is left alone while the pane waits"
    );
    assert!(!fixture.widget.has_content());
}

#[test]
fn loading_the_venue_should_let_the_waiting_pane_start() {
    let mut fixture = pane(false);
    let generation = fixture.harness.services().catalog_generation;
    fixture.directory.load(route());
    let next = *fixture.app().read(&generation) + 1;
    assert!(fixture.harness.app_mut().write(&generation, next));

    fixture.sync();

    assert!(
        !matches!(fixture.status(), WidgetState::Waiting(_)),
        "the pane stops waiting once its market is in memory"
    );
    assert_eq!(fixture.status(), WidgetState::Connecting);
}

#[test]
fn a_widget_without_a_selection_should_ask_for_one() {
    let fixture = Fixture::new(config(None), vec![default_entry()], true);

    assert_eq!(
        fixture.status(),
        WidgetState::waiting(Notice::message(
            "widget.order_book.select_instrument_prompt"
        ))
    );
    assert!(
        fixture.widget.current_key().is_none(),
        "a book that follows nothing has nothing to stream"
    );
    assert!(!fixture.widget.has_content());
}

#[test]
fn a_selection_missing_from_the_catalog_should_be_cleared() {
    let mut fixture = Fixture::new(config(Some("BTC")), vec![eth_entry()], true);

    fixture.load();

    assert_eq!(
        fixture
            .widget
            .config()
            .and_then(|config| config.selection.clone()),
        None
    );
    assert_eq!(fixture.publishes.get(), 1, "the reset is written back");
    assert_eq!(
        fixture.status(),
        WidgetState::waiting(Notice::message(
            "widget.order_book.select_instrument_prompt"
        ))
    );
}

#[test]
fn a_catalog_lookup_failure_should_preserve_the_selection() {
    let mut fixture = pane(true);
    let failing = FailingDirectory::new(no_answer());
    fixture
        .harness
        .with_cx(|_cx| fixture.widget.directory = Some(Rc::new(failing)));
    fixture.load();

    assert_eq!(
        fixture
            .widget
            .config()
            .and_then(|config| config.selection.clone()),
        Some(selection("BTC")),
        "a question that could not be put proves nothing about the listing"
    );
    assert_eq!(fixture.publishes.get(), 0);
}

struct FailingDirectory {
    failure: CatalogError,
    catalog: Arc<Catalog>,
}

impl FailingDirectory {
    fn new(failure: CatalogError) -> Self {
        let fixture = test_support::Fixture::new(vec![default_entry()]);
        Self {
            failure,
            catalog: Arc::clone(fixture.catalog_arc()),
        }
    }
}

impl MarketDirectory for FailingDirectory {
    fn loaded_scopes(&self) -> Arc<[LoadedScope]> {
        vec![LoadedScope {
            route: route(),
            capabilities: vec![CapabilityId::OrderBook],
            provides_catalog: true,
        }]
        .into()
    }

    fn any_market_loaded(&self) -> bool {
        true
    }

    fn is_loaded(&self, _route: &VenueRoute) -> bool {
        true
    }

    fn contains(&self, _listing: &VenueListingKey) -> Result<bool, CatalogError> {
        Err(self.failure.clone())
    }

    fn listing(&self, _listing: &VenueListingKey) -> Option<Arc<CatalogEntry>> {
        None
    }

    fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(&self.catalog)
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Option<u16> {
        Some(FIXTURE_DEPTH)
    }

    fn display(&self) -> DisplaySnapshot {
        self.catalog.cached_display()
    }
}

#[test]
fn an_accepted_book_should_become_content_and_report_ready() {
    let mut fixture = pane(true);
    assert!(!fixture.widget.has_content());

    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));

    assert!(fixture.widget.has_content());
    assert_eq!(fixture.status(), WidgetState::Ready);
}

#[test]
fn an_empty_book_should_be_content_and_report_nothing() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[], &[]));

    assert!(
        fixture.widget.has_content(),
        "a venue that published nothing is still a published book"
    );
    assert_eq!(fixture.status(), WidgetState::Ready);
}

#[test]
fn a_failure_with_content_should_keep_the_ladder() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));

    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::MarketParticipant(disconnect()),
    ));

    assert!(
        fixture.widget.has_content(),
        "the book the user is reading stays"
    );
    assert!(fixture.status().is_failed());
}

#[test]
fn a_failure_without_content_should_be_reported_as_a_failure() {
    let mut fixture = pane(true);
    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::SubscriptionClosed,
    ));

    assert!(!fixture.widget.has_content());
    assert!(fixture.status().is_failed());
    assert!(!fixture.status().is_busy(), "the failure is terminal");
}

#[test]
fn a_late_book_after_the_market_went_away_should_not_repaint_over_the_notice() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.directory.unload(&route());
    fixture.load();
    assert!(
        !fixture.widget.has_content(),
        "the notice is what is on screen"
    );

    fixture.accept(snapshot(2, &[("102", "1")], &[("99", "1")]));

    assert!(
        !fixture.widget.has_content(),
        "a book for the market that went away is not the notice's to show"
    );
    assert!(matches!(fixture.status(), WidgetState::Waiting(_)));
}

#[test]
fn a_book_the_stream_has_overtaken_should_not_roll_the_ladder_back() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(9, &[("101", "1")], &[("100", "1")]));

    fixture.apply_latest(snapshot(3, &[], &[]));

    assert_eq!(
        fixture
            .widget
            .snapshot
            .as_ref()
            .map(|book| book.sequence.clone()),
        Some(MarketSequence::Numeric(9)),
        "an older book was overtaken by the one on screen"
    );
}

#[test]
fn a_ready_status_that_overtakes_its_book_should_wait_for_it() {
    let mut fixture = pane(true);
    fixture.apply_reliable(OrderBookStatus::Ready {
        revision: MarketSequence::Numeric(3),
    });

    assert_eq!(fixture.status(), WidgetState::Loading);
    assert!(!fixture.widget.has_content());

    fixture.apply_latest(snapshot(2, &[("101", "1")], &[("100", "1")]));
    assert_eq!(
        fixture.status(),
        WidgetState::Loading,
        "a book older than the status named is not the book that was promised"
    );
    assert_eq!(
        fixture
            .widget
            .snapshot
            .as_ref()
            .map(|book| book.sequence.clone()),
        Some(MarketSequence::Numeric(2))
    );

    fixture.apply_latest(snapshot(3, &[("102", "1")], &[("99", "1")]));
    assert_eq!(
        fixture.status(),
        WidgetState::Ready,
        "the book that reaches the ready revision is the one that was promised"
    );
}

#[test]
fn a_book_after_a_failure_should_not_change_the_status_or_the_ladder() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::SubscriptionClosed,
    ));
    let failed = fixture.status();
    let sequence = fixture
        .widget
        .snapshot
        .as_ref()
        .map(|book| book.sequence.clone());

    fixture.accept(snapshot(2, &[("102", "1")], &[("99", "1")]));

    assert_eq!(fixture.status(), failed, "the failure is terminal");
    assert_eq!(
        fixture
            .widget
            .snapshot
            .as_ref()
            .map(|book| book.sequence.clone()),
        sequence,
        "a book that arrives after the failure is not drawn"
    );
}

#[test]
fn a_book_for_another_scope_should_be_ignored() {
    let mut fixture = pane(true);
    let other = OrderBookStreamKey::new(
        listing("ETH"),
        fixture.widget.config.price_multiplier,
        fixture.widget.config.window_size,
    );

    fixture.apply_latest_for(other, snapshot(1, &[("101", "1")], &[("100", "1")]));

    assert!(!fixture.widget.has_content());
    assert!(
        fixture
            .harness
            .app()
            .read(&fixture.widget.book)
            .book
            .is_none(),
        "a message for another scope publishes no book"
    );
}

#[test]
fn an_explicit_reload_should_start_over_from_connecting() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));

    fixture.load();

    assert_eq!(fixture.status(), WidgetState::Connecting);
    assert!(
        !fixture.widget.has_content(),
        "an explicit load cannot vouch for what it was showing"
    );
}

#[test]
fn a_retry_after_a_failure_should_keep_the_ladder() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::SubscriptionClosed,
    ));

    fixture.load();

    assert_eq!(fixture.status(), WidgetState::Connecting);
    assert!(
        fixture.widget.has_content(),
        "the book the user is still reading survives the retry"
    );
    assert_eq!(
        fixture.widget.pending.dropped(),
        0,
        "the retry is the command in flight"
    );
}

#[test]
fn same_index_quantity_updates_refresh_bound_cells_without_remounting_rows() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(
        1,
        &[("101", "1"), ("102", "2"), ("103", "3")],
        &[("100", "1")],
    ));
    fixture.draw();
    let before: Vec<NodeId> = {
        let list = fixture.widget.ask_list.as_ref().expect("ask list");
        list.mounted_rows(fixture.app())
            .into_iter()
            .map(|(_, row)| row)
            .collect()
    };
    fixture.accept(snapshot(
        2,
        &[("101", "4"), ("102", "6"), ("103", "7")],
        &[("100", "1")],
    ));
    fixture.sync();
    fixture.drain();
    let list = fixture.widget.ask_list.as_ref().expect("ask list");
    let after: Vec<NodeId> = list
        .mounted_rows(fixture.app())
        .into_iter()
        .map(|(_, row)| row)
        .collect();
    assert_eq!(after, before, "同 index 数据更新不得重建行");
    assert_eq!(fixture.row_text(RowSide::Ask, 0, 1), "4");
    assert_eq!(fixture.row_text(RowSide::Ask, 1, 1), "6");
    assert_eq!(fixture.row_text(RowSide::Ask, 2, 1), "7");
}

#[test]
fn the_keyed_ladder_keeps_rows_for_surviving_prices_and_refreshes_content() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(
        1,
        &[("101", "1"), ("102", "2"), ("103", "3")],
        &[("100", "1")],
    ));
    fixture.draw();
    let before: Vec<(String, NodeId)> = fixture
        .widget
        .ask_list
        .as_ref()
        .expect("ask list")
        .mounted_rows(fixture.app())
        .into_iter()
        .map(|(index, row)| (fixture.row_text(RowSide::Ask, index, 0), row))
        .collect();
    assert_eq!(
        before
            .iter()
            .map(|(price, _)| price.as_str())
            .collect::<Vec<_>>(),
        vec!["101", "102", "103"]
    );
    let surviving: Vec<(String, NodeId)> = before
        .iter()
        .filter(|(price, _)| price != "101")
        .cloned()
        .collect();
    fixture.accept(snapshot(2, &[("102", "5"), ("103", "3")], &[("100", "1")]));
    fixture.sync();
    fixture.drain();
    let list = fixture.widget.ask_list.as_ref().expect("ask list");
    let after = list.mounted_rows(fixture.app());
    for (price, old_row) in surviving {
        let index = after
            .iter()
            .find(|(index, row)| {
                fixture.row_text(RowSide::Ask, *index, 0) == price || {
                    let _ = row;
                    false
                }
            })
            .map(|(index, _)| *index)
            .unwrap_or_else(|| panic!("price {price} must stay mounted"));
        assert_eq!(
            after
                .iter()
                .find(|(candidate, _)| *candidate == index)
                .map(|(_, row)| *row),
            Some(old_row),
            "surviving price {price} must keep its row NodeId"
        );
    }
    assert_eq!(
        fixture.row_text(RowSide::Ask, 0, 0),
        "102",
        "the ladder starts at the new best ask"
    );
    assert_eq!(
        fixture.row_text(RowSide::Ask, 0, 1),
        "5",
        "moved row content must be rebuilt for its new index"
    );
}

#[test]
fn a_directory_generation_change_should_reload_the_book() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.draw();
    let sequence = fixture
        .widget
        .snapshot
        .as_ref()
        .map(|book| book.sequence.clone());
    let generation = fixture.harness.services().catalog_generation;
    let next = *fixture.app().read(&generation) + 1;
    assert!(fixture.harness.app_mut().write(&generation, next));

    fixture.sync();

    assert_eq!(
        fixture.status(),
        WidgetState::Connecting,
        "the changed generation replaces the subscription the book was reading through"
    );
    assert!(
        fixture.widget.has_content(),
        "a directory refresh keeps the ladder the user is reading (AGENTS §8.3)"
    );
    assert_eq!(
        fixture
            .widget
            .snapshot
            .as_ref()
            .map(|book| book.sequence.clone()),
        sequence,
        "the book on screen is only replaced by the generation that supersedes it"
    );
    assert_eq!(
        fixture.row_text(RowSide::Ask, 0, 0),
        "101",
        "the rows stay drawn while the new stream opens"
    );
    assert_eq!(fixture.widget.seen_generation, next);
    assert_eq!(fixture.widget.config.price_multiplier, 1);
    assert!(
        !fixture.widget.pending.is_empty(),
        "the load that reopens the stream is in flight"
    );
}

#[test]
fn an_unchanged_directory_generation_should_not_reload_the_book() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));

    fixture.sync();

    assert!(!fixture.widget.market_reloaded);
}

#[test]
fn a_venue_that_is_not_loaded_should_not_ask_for_the_book() {
    let mut fixture = pane(true);
    fixture.directory.unload(&route());
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.load();

    assert!(!fixture.widget.has_content());
    assert!(matches!(fixture.status(), WidgetState::Waiting(_)));
}

#[test]
fn a_stream_that_reports_its_catalog_as_not_loaded_should_leave_the_pane_waiting() {
    let mut fixture = pane(true);
    let not_loaded =
        MarketError::Catalog(Box::new(CatalogError::CatalogNotLoaded { route: route() }));

    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::MarketParticipant(not_loaded),
    ));

    assert!(
        matches!(fixture.status(), WidgetState::Waiting(_)),
        "a catalog that is not in memory is a wait, not a failure"
    );
    assert!(!fixture.status().is_failed());
}

#[test]
fn a_stream_that_reports_its_venue_as_not_loaded_should_leave_the_pane_waiting() {
    let mut fixture = pane(true);
    let unloaded = MarketError::from(
        market_participants_connector::error::MarketParticipantError::VenueNotLoaded {
            venue: route().venue,
            scope: route().scope,
        },
    );
    assert!(unloaded.is_venue_not_loaded());

    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::MarketParticipant(unloaded),
    ));

    assert!(matches!(fixture.status(), WidgetState::Waiting(_)));
    assert!(!fixture.status().is_failed());
}

#[test]
fn a_directory_generation_should_not_revive_a_failed_pane() {
    let mut fixture = pane(true);
    fixture.apply_reliable(OrderBookStatus::Error(
        OrderBookStreamError::SubscriptionClosed,
    ));
    assert!(fixture.status().is_failed());
    let generation = fixture.harness.services().catalog_generation;
    let next = *fixture.app().read(&generation) + 1;
    assert!(fixture.harness.app_mut().write(&generation, next));

    fixture.sync();

    assert!(
        fixture.status().is_failed(),
        "only the user's recovery leaves the terminal state"
    );
}

#[test]
fn a_listing_its_route_still_publishes_should_be_offered() {
    let fixture = test_support::Fixture::new(vec![default_entry()]);
    test_support::publish_fixture_route(fixture.catalog(), &route(), vec![default_entry()])
        .expect("the fixture route publishes its catalogue");
    let directory = FixtureDirectory::new(Arc::clone(fixture.catalog_arc()), true, None);
    let routes = directory.loaded_scopes();

    assert_eq!(
        listing_support(&listing("BTC"), Ok(true), &routes, &directory),
        ListingSupport::Offered
    );
}

#[test]
fn a_listing_the_catalog_does_not_hold_should_be_withdrawn() {
    let fixture = test_support::Fixture::new(vec![default_entry()]);
    test_support::publish_fixture_route(fixture.catalog(), &route(), vec![default_entry()])
        .expect("the fixture route publishes its catalogue");
    let directory = FixtureDirectory::new(Arc::clone(fixture.catalog_arc()), true, None);
    let routes = directory.loaded_scopes();

    assert_eq!(
        listing_support(&listing("ETH"), Ok(false), &routes, &directory),
        ListingSupport::Withdrawn
    );
}

#[test]
fn a_listing_in_a_terminal_state_should_be_withdrawn() {
    let delisted = test_support::with_status(default_entry(), ListingStatus::Delisted);
    let fixture = test_support::Fixture::new(vec![delisted.clone()]);
    test_support::publish_fixture_route(fixture.catalog(), &route(), vec![delisted])
        .expect("the fixture route publishes its catalogue");
    let directory = FixtureDirectory::new(Arc::clone(fixture.catalog_arc()), true, None);
    let routes = directory.loaded_scopes();

    assert_eq!(
        listing_support(&listing("BTC"), Ok(true), &routes, &directory),
        ListingSupport::Withdrawn
    );
}

#[test]
fn a_route_that_left_the_loaded_venues_should_withdraw_the_stored_listing() {
    let fixture = test_support::Fixture::new(vec![default_entry()]);
    let directory = FixtureDirectory::new(Arc::clone(fixture.catalog_arc()), false, None);

    assert_eq!(
        listing_support(&listing("BTC"), Ok(true), &[], &directory),
        ListingSupport::Withdrawn
    );
}

#[test]
fn a_catalog_that_did_not_answer_should_leave_the_stored_listing_alone() {
    let fixture = test_support::Fixture::new(vec![default_entry()]);
    let directory = FixtureDirectory::new(Arc::clone(fixture.catalog_arc()), true, None);
    let routes = directory.loaded_scopes();

    assert_eq!(
        listing_support(&listing("BTC"), Err(no_answer()), &routes, &directory),
        ListingSupport::Unknown,
        "a question that could not be put proves nothing about the listing"
    );
}
#[test]
fn the_answer_to_a_replaced_command_should_be_dropped() {
    let mut fixture = Fixture::new(
        config(Some("BTC")),
        vec![default_entry(), eth_entry()],
        true,
    );
    let replaced = RequestId::new(1);
    fixture.write_selection(selection("ETH"));
    fixture.sync();
    assert_eq!(fixture.widget.pending.dropped(), 0);

    fixture.apply_rpc(
        replaced,
        Err(RpcCallError::ServiceClosed {
            request_id: replaced,
        }),
    );

    assert!(
        !fixture.status().is_failed(),
        "the old answer is not the new command's"
    );
    assert_eq!(fixture.widget.pending.dropped(), 1);
}

#[test]
fn the_answer_to_the_command_in_flight_should_be_reported() {
    let mut fixture = pane(true);
    let in_flight = RequestId::new(1);
    fixture.apply_rpc(
        in_flight,
        Err(RpcCallError::ServiceClosed {
            request_id: in_flight,
        }),
    );

    assert!(fixture.status().is_failed());
    assert_eq!(fixture.widget.pending.dropped(), 0);
}

#[test]
fn a_confirmed_selection_should_reach_the_next_sync() {
    let mut fixture = Fixture::new(
        config(Some("BTC")),
        vec![default_entry(), eth_entry()],
        true,
    );
    let signal = fixture.widget.selection_requests;
    let window = fixture.harness.window();
    let confirmed = selection("ETH");

    hand_over_selection(signal, confirmed.clone(), fixture.harness.app_mut(), window);

    assert_eq!(
        *fixture.harness.app().read(&signal),
        Some(confirmed.clone()),
        "the control's handler hands the choice over through the signal"
    );
    fixture.sync();
    assert_eq!(fixture.widget.config.selection, Some(confirmed));
    assert_eq!(
        fixture.publishes.get(),
        1,
        "the confirmed choice is written back"
    );
}

#[test]
fn selecting_the_scope_that_is_already_shown_should_not_restart_the_book() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    let sequence = fixture
        .widget
        .snapshot
        .as_ref()
        .map(|book| book.sequence.clone());

    fixture.write_selection(selection("BTC"));
    fixture.sync();

    assert_eq!(
        fixture.publishes.get(),
        0,
        "nothing was configured differently"
    );
    assert_eq!(
        fixture
            .widget
            .snapshot
            .as_ref()
            .map(|book| book.sequence.clone()),
        sequence,
        "the book on screen is still being read"
    );
    assert_eq!(
        fixture.widget.config.selection.as_ref(),
        Some(&selection("BTC"))
    );
}

#[test]
fn changing_the_grouping_should_regroup_the_book_without_dropping_it() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(
        1,
        &[("101", "1"), ("109", "2"), ("110", "4")],
        &[("100", "1")],
    ));
    let before = fixture
        .widget
        .grouped
        .as_ref()
        .expect("the book is grouped")
        .asks
        .len();

    fixture.write_header_request(HeaderRequest::PriceStep(10));
    fixture.sync();

    let book = fixture.widget.grouped.as_ref().expect("the book stays");
    assert_eq!(book.price_tick, tick("1"));
    assert!(
        book.asks.len() < before,
        "the same levels grouped to a wider step are fewer rows"
    );
    assert!(
        fixture.widget.snapshot.is_some(),
        "nothing on screen was dropped"
    );
    assert_eq!(fixture.widget.config.price_multiplier, 10);
    assert_eq!(fixture.publishes.get(), 1, "the choice is written back");
}

#[test]
fn changing_the_row_limit_should_regroup_the_book() {
    let mut fixture = pane(true);
    let asks = (1..=30)
        .map(|value| (value.to_string(), "1".to_owned()))
        .collect::<Vec<_>>();
    let asks = asks
        .iter()
        .map(|(price, quantity)| (price.as_str(), quantity.as_str()))
        .collect::<Vec<_>>();
    fixture.accept(snapshot(1, &asks, &[]));

    fixture.write_header_request(HeaderRequest::WindowSize(50));
    fixture.sync();

    assert_eq!(fixture.widget.config.window_size, 50);
    assert_eq!(
        fixture
            .widget
            .grouped
            .as_ref()
            .map_or(0, |book| book.asks.len()),
        30,
        "the wider window keeps every level the venue published"
    );
}

#[test]
fn the_laid_out_height_should_limit_the_grouped_rows() {
    let mut fixture = Fixture::new(config(Some("BTC")), vec![default_entry()], true);
    let asks = (1..=60)
        .map(|value| (value.to_string(), "1".to_owned()))
        .collect::<Vec<_>>();
    let asks = asks
        .iter()
        .map(|(price, quantity)| (price.as_str(), quantity.as_str()))
        .collect::<Vec<_>>();
    fixture.accept(snapshot(1, &asks, &[]));
    fixture.body();
    fixture.drain();

    fixture.frame();
    fixture.frame();

    let drawable = fixture.widget.drawable_rows;
    assert!(
        drawable > 0 && drawable < 25,
        "a 360 px page fits {} rows",
        drawable
    );
    assert_eq!(
        fixture
            .widget
            .grouped
            .as_ref()
            .map_or(0, |book| book.asks.len()),
        drawable,
        "the grouping keeps the rows the pane can draw"
    );
}

#[test]
fn a_row_limit_the_route_cannot_fill_should_be_settled_before_the_stream_opens() {
    let shallow = Fixture::with_depth(
        OrderBookConfig {
            window_size: WINDOW_SIZES[2],
            ..config(Some("BTC"))
        },
        vec![default_entry()],
        true,
        Some(20),
    );

    assert_eq!(
        shallow.widget.config.window_size,
        crate::model::SHALLOW_WINDOW_SIZES[2],
        "a shallow route offers the shallow ladder's default"
    );
    assert_eq!(shallow.publishes.get(), 1);
}

#[test]
fn a_supported_choice_should_survive_settling() {
    let mut config = OrderBookConfig {
        price_multiplier: PRICE_MULTIPLIERS[4],
        window_size: WINDOW_SIZES[2],
        ..OrderBookConfig::default()
    };

    assert!(!config.settle(Some(FIXTURE_DEPTH)));
    assert_eq!(config.price_multiplier, PRICE_MULTIPLIERS[4]);
    assert_eq!(config.window_size, WINDOW_SIZES[2]);
}

#[test]
fn reduce_motion_should_put_the_bars_where_they_belong() {
    let mut fixture = pane(true);
    fixture.body();
    fixture.drain();
    let signal = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&signal, true);

    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.accept(snapshot(2, &[("101", "3")], &[("100", "3")]));

    assert_eq!(fixture.widget.depth_motion.borrow().last_progress(), 1.0);
    assert!(!depth_is_animating(&fixture), "nothing is left to animate");
}

#[test]
fn an_imperceptible_movement_should_not_start_an_animation() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));

    fixture.accept(snapshot(2, &[("101", "1")], &[("100", "1")]));

    assert!(fixture.widget.depth_animation.is_none());
    assert_eq!(fixture.widget.depth_motion.borrow().last_progress(), 1.0);
}

#[test]
fn the_depth_animation_should_ease_the_bars_on_engine_frames() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1"), ("102", "3")], &[("100", "2")]));
    fixture.draw();
    let settled = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    assert_eq!(settled.len(), 2, "one bar per visible ask level");
    let row_width = settled[1];
    assert!(
        (settled[0] / row_width - 0.25).abs() < 0.01,
        "the best ask carries a quarter of the visible depth: {settled:?}"
    );
    fixture.harness.app_mut().write(&reduce_motion, false);

    fixture.accept(snapshot(2, &[("101", "3"), ("102", "1")], &[("100", "2")]));
    fixture.sync();
    fixture.drain();
    assert!(
        depth_is_animating(&fixture),
        "the movement started an engine animation"
    );
    assert_eq!(
        fixture.widget.depth_motion.borrow().last_progress(),
        0.0,
        "the animation starts where the previous frame drew the bars"
    );
    assert_eq!(
        canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR),
        settled,
        "the bars start from where the frame before painted them"
    );

    fixture.harness.advance(Duration::from_millis(15));
    assert!(
        depth_is_animating(&fixture),
        "the engine keeps the animation alive between frames"
    );
    let eased = fixture.widget.depth_motion.borrow().last_progress();
    assert!(
        eased > 0.0 && eased < 1.0,
        "the frame-time easing has moved: {eased}"
    );
    let moved = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    assert!(
        moved[0] > settled[0] && moved[0] < row_width * 0.75,
        "the canvas follows the engine-eased progress: {moved:?}"
    );

    let mut frames = 1;
    while depth_is_animating(&fixture) && frames < 200 {
        fixture.harness.advance(Duration::from_millis(16));
        frames += 1;
    }
    fixture.sync();
    fixture.drain();
    assert!(
        frames > 1 && frames < 200,
        "the engine animation settled after {frames} frames"
    );
    assert_eq!(fixture.widget.depth_motion.borrow().last_progress(), 1.0);
    let arrived = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    assert!(
        (arrived[0] / row_width - 0.75).abs() < 0.01,
        "the bars arrive where the new book puts them: {arrived:?}"
    );

    let settled_requests = fixture.harness.frame_requests();
    fixture.harness.advance(Duration::from_millis(100));
    assert_eq!(
        fixture.harness.frame_requests(),
        settled_requests,
        "a settled ladder leaves no wakeup behind (I3)"
    );
}

#[test]
fn a_failed_depth_animation_should_land_on_the_final_bars() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1"), ("102", "3")], &[("100", "2")]));
    fixture.draw();
    fixture.harness.app_mut().write(&reduce_motion, false);
    fixture.accept(snapshot(2, &[("101", "3"), ("102", "1")], &[("100", "2")]));
    fixture.sync();
    fixture.drain();
    assert!(depth_is_animating(&fixture));

    fixture.with_cx(|widget, cx| widget.fail_depth_animation_for_test(cx));
    fixture.sync();
    fixture.drain();

    assert_eq!(
        fixture.widget.depth_motion.borrow().last_progress(),
        1.0,
        "a failed animation settles at its final progress"
    );
    assert!(
        fixture.widget.depth_animation.is_none(),
        "a failed animation leaves no slot behind"
    );
    let arrived = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    assert_eq!(arrived.len(), 2);
    let row_width = arrived[1];
    assert!(
        (arrived[0] / row_width - 0.75).abs() < 0.01,
        "a failed animation still paints the target bars: {arrived:?}"
    );
}

#[test]
fn retargeting_the_depth_animation_mid_flight_should_continue_from_the_painted_bars() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1"), ("102", "3")], &[("100", "2")]));
    fixture.draw();
    fixture.harness.app_mut().write(&reduce_motion, false);
    fixture.accept(snapshot(2, &[("101", "3"), ("102", "1")], &[("100", "2")]));
    fixture.sync();
    fixture.drain();
    assert!(depth_is_animating(&fixture));

    fixture.harness.advance(Duration::from_millis(150));
    let painted = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    let painted_progress = fixture.widget.depth_motion.borrow().last_progress();
    assert!(
        painted_progress > 0.0 && painted_progress < 1.0,
        "the movement is mid-flight: {painted_progress}"
    );

    fixture.accept(snapshot(3, &[("101", "1"), ("102", "2")], &[("100", "2")]));
    fixture.sync();
    fixture.drain();

    assert_eq!(
        fixture.widget.depth_motion.borrow().last_progress(),
        0.0,
        "the retargeted movement starts a fresh progress from the painted ratios"
    );
    let continued = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    assert!(
        continued
            .iter()
            .zip(&painted)
            .all(|(after, before)| (*after - *before).abs() < px(0.01)),
        "retarget bookkeeping keeps the painted bars continuous: {continued:?} vs {painted:?}"
    );
}

#[test]
fn an_already_running_depth_animation_should_not_restart_from_ensure() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1"), ("102", "3")], &[("100", "2")]));
    fixture.draw();
    fixture.harness.app_mut().write(&reduce_motion, false);
    fixture.accept(snapshot(2, &[("101", "3"), ("102", "1")], &[("100", "2")]));
    fixture.sync();
    fixture.drain();
    fixture.harness.advance(Duration::from_millis(100));
    let eased = fixture.widget.depth_motion.borrow().last_progress();
    assert!(eased > 0.0 && eased < 1.0);

    fixture.with_cx(|widget, cx| widget.ensure_depth_animation(cx));
    fixture.sync();
    fixture.drain();

    assert!(
        depth_is_animating(&fixture),
        "ensure leaves the running animation in place"
    );
    assert!(
        fixture.widget.depth_motion.borrow().last_progress() >= eased,
        "ensure does not rewind a running animation"
    );
}

#[test]
fn a_resize_should_resize_the_depth_canvas_without_an_extra_sync() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1")], &[]));
    fixture.draw();
    let canvas = canvas_node(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    let before = fixture
        .tree()
        .get(canvas)
        .expect("the ask bars canvas")
        .layout()
        .bounds
        .size
        .width;
    let page = fixture.page;
    let height = fixture
        .tree()
        .get(page)
        .expect("the page")
        .layout()
        .bounds
        .size
        .height;
    fixture.harness.with_cx(|cx| {
        let style = ui_core::paint::style_builder::StyleBuilder::new()
            .width(PAGE.0 - px(80.0))
            .height(height)
            .flex_col()
            .build();
        cx.tree_mut()
            .set_style(page, style)
            .expect("the page narrows");
    });

    fixture.harness.advance(Duration::from_millis(1));

    let after = fixture
        .tree()
        .get(canvas)
        .expect("the ask bars canvas")
        .layout()
        .bounds
        .size
        .width;
    assert!(
        after < before,
        "the canvas followed the layout without a widget sync: {after} vs {before}"
    );
    let bars = canvas_bar_widths(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    assert_eq!(bars.len(), 1, "the one visible level still draws a bar");
    assert!(
        (bars[0] - after).abs() < px(0.01),
        "the single level fills the resized canvas: {} vs {after}",
        bars[0]
    );
}

#[test]
fn the_mid_price_should_take_the_direction_it_moved_in() {
    assert_eq!(
        mid_direction_of(Some(price("101")), Some(price("100"))),
        MidDirection::Up
    );
    assert_eq!(
        mid_direction_of(Some(price("100")), Some(price("101"))),
        MidDirection::Down
    );
    assert_eq!(
        mid_direction_of(Some(price("100")), Some(price("100"))),
        MidDirection::Flat
    );
    assert_eq!(
        mid_direction_of(Some(price("100")), None),
        MidDirection::Flat
    );
    assert_eq!(
        mid_direction_of(None, Some(price("100"))),
        MidDirection::Flat
    );
}

#[test]
fn a_steady_book_should_not_ask_for_a_frame() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.draw();
    let requests = fixture.harness.frame_requests();
    let selectors = [
        ASK_BARS_SELECTOR,
        BID_BARS_SELECTOR,
        crate::paint::IMBALANCE_SELECTOR,
    ];
    let canvases = selectors.map(|selector| canvas_arc(&fixture.harness, fixture.page, selector));

    fixture.frame();
    fixture.frame();

    assert_eq!(
        fixture.harness.frame_requests(),
        requests,
        "a steady ladder writes nothing and schedules no frame"
    );
    for (selector, before) in selectors.into_iter().zip(&canvases) {
        let after = canvas_arc(&fixture.harness, fixture.page, selector);
        assert!(
            Arc::ptr_eq(before, &after),
            "a steady frame writes no canvas: `{selector}` keeps the frame it drew"
        );
    }
}

#[test]
fn the_body_should_draw_the_ladder_it_was_given() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "7"), ("102", "3")], &[("100", "2")]));
    fixture.draw();

    assert!(fixture.node("TEST_ORDER_BOOK_LADDER").is_some());
    assert_eq!(fixture.row_text(RowSide::Ask, 0, 0), "101");
    assert_eq!(fixture.row_text(RowSide::Ask, 0, 1), "7");
    assert_eq!(fixture.row_text(RowSide::Ask, 0, 2), "7");
    assert_eq!(fixture.row_text(RowSide::Ask, 1, 0), "102");
    assert_eq!(fixture.row_text(RowSide::Ask, 1, 2), "10");
    assert_eq!(fixture.row_text(RowSide::Bid, 0, 0), "100");
    assert_eq!(
        fixture.text("TEST_ORDER_BOOK_MID_PRICE"),
        "101",
        "the mid price is rounded to the venue's own tick"
    );
    assert_eq!(fixture.text("TEST_ORDER_BOOK_SPREAD"), "Spread 1");
    assert_eq!(fixture.text("TEST_ORDER_BOOK_ASK_IMBALANCE"), "0.83");
    assert_eq!(fixture.text("TEST_ORDER_BOOK_BID_IMBALANCE"), "0.17");

    for selector in [
        ASK_BARS_SELECTOR,
        BID_BARS_SELECTOR,
        crate::paint::IMBALANCE_SELECTOR,
    ] {
        let node = fixture
            .harness
            .find_by_debug_prefix(fixture.page, selector)
            .unwrap_or_else(|| panic!("`{selector}` is drawn"));
        assert!(fixture.harness.has_canvas(node), "`{selector}` is a canvas");
    }
    assert!(fixture.widget.ask_list.is_some());
    assert!(fixture.widget.bid_list.is_some());
}

#[test]
fn the_depth_bars_should_be_drawn_on_the_canvases_it_owns() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(1, &[("101", "1"), ("102", "3")], &[("100", "2")]));
    fixture.draw();

    let theme = fixture.widget.theme.clone();
    let appearance = theme.current(fixture.harness.app());
    let resolved = theme.theme_for(appearance);
    let ask_color = resolved.role(RowSide::Ask.depth_role());
    let bid_color = resolved.role(RowSide::Bid.depth_role());

    let ask_node = canvas_node(&fixture.harness, fixture.page, ASK_BARS_SELECTOR);
    let ask_canvas = canvas_of(&fixture.harness, ask_node);
    let ask_clip = canvas_clip(&fixture.harness, ask_node);
    assert_eq!(
        ask_clip.clip,
        Clip::Bounds,
        "the bars are clipped to the ladder area"
    );
    assert!(
        ask_clip.holds_the_canvas(),
        "the canvas is ladder-local, so its clip container holds exactly its own box"
    );
    let asks_area = fixture
        .node("TEST_ORDER_BOOK_ASKS")
        .expect("the asks area is built");
    let asks_area = fixture
        .tree()
        .get(asks_area)
        .expect("the asks area is alive")
        .layout()
        .bounds;
    assert!(
        (ask_clip.container.origin.x - asks_area.origin.x).abs() <= px(0.01)
            && (ask_clip.container.origin.y - asks_area.origin.y).abs() <= px(0.01)
            && (ask_clip.container.size.width - asks_area.size.width).abs() <= px(0.01)
            && (ask_clip.container.size.height - asks_area.size.height).abs() <= px(0.01),
        "the clip is the ladder area the bars used to be clipped to on the canvas"
    );
    let ask_bounds = ask_canvas.bounds();
    let ask_right = ask_bounds.origin.x + ask_bounds.size.width;
    let ask_quads = canvas_quads(ask_canvas);
    assert_eq!(ask_quads.len(), 2, "one quad per visible ask level");
    for (index, quad) in ask_quads.iter().enumerate() {
        assert_eq!(
            quad.paint,
            QuadPaint::Solid {
                fill: ask_color,
                border: None
            },
            "ask bar {index} is painted in the ask depth colour"
        );
        assert_eq!(quad.corner_radius, [px(0.0); 4]);
        assert!(
            (quad.bounds.origin.x + quad.bounds.size.width - ask_right).abs() < px(0.01),
            "ask bar {index} hangs off the row's right edge"
        );
        assert!(
            quad.bounds.origin.y >= ask_bounds.origin.y
                && quad.bounds.max().y <= ask_bounds.max().y,
            "ask bar {index} stays inside the clipped ladder area"
        );
    }
    let ask_ratios = ask_quads
        .iter()
        .map(|quad| quad.bounds.size.width / ask_bounds.size.width)
        .collect::<Vec<_>>();
    assert!(
        (ask_ratios[0] - 0.25).abs() < 0.01 && (ask_ratios[1] - 1.0).abs() < 0.01,
        "each bar is its level's share of the visible ask depth: {ask_ratios:?}"
    );

    let bid_node = canvas_node(&fixture.harness, fixture.page, BID_BARS_SELECTOR);
    let bid_canvas = canvas_of(&fixture.harness, bid_node);
    let bid_clip = canvas_clip(&fixture.harness, bid_node);
    assert_eq!(bid_clip.clip, Clip::Bounds);
    assert!(bid_clip.holds_the_canvas());
    let bid_quads = canvas_quads(bid_canvas);
    assert_eq!(bid_quads.len(), 1, "one quad per visible bid level");
    assert_eq!(
        bid_quads[0].paint,
        QuadPaint::Solid {
            fill: bid_color,
            border: None
        }
    );
    assert!((bid_quads[0].bounds.size.width / bid_canvas.bounds().size.width - 1.0).abs() < 0.01);

    let imbalance_node = canvas_node(
        &fixture.harness,
        fixture.page,
        crate::paint::IMBALANCE_SELECTOR,
    );
    let imbalance_canvas = canvas_of(&fixture.harness, imbalance_node);
    let imbalance_clip = canvas_clip(&fixture.harness, imbalance_node);
    assert_eq!(imbalance_clip.clip, Clip::Bounds);
    assert!(imbalance_clip.holds_the_canvas());
    let imbalance_quads = canvas_quads(imbalance_canvas);
    assert_eq!(imbalance_quads.len(), 2);
    assert_eq!(
        imbalance_quads[0].paint,
        QuadPaint::Solid {
            fill: ask_color,
            border: None
        }
    );
    assert_eq!(
        imbalance_quads[1].paint,
        QuadPaint::Solid {
            fill: bid_color,
            border: None
        }
    );
    let imbalance_width = imbalance_canvas.bounds().size.width;
    assert!(
        (imbalance_quads[0].bounds.size.width / imbalance_width - 2.0 / 3.0).abs() < 0.01,
        "the ask share of four asks and two bids is two thirds"
    );
    assert!(
        (imbalance_quads[0].bounds.size.width + imbalance_quads[1].bounds.size.width
            - imbalance_width)
            .abs()
            < px(0.01),
        "the two shares fill the bar"
    );
}

#[test]
fn an_empty_book_should_say_so_inside_the_ladder() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[], &[]));
    fixture.draw();

    let overlay = fixture
        .node("TEST_ORDER_BOOK_EMPTY_OVERLAY")
        .expect("the empty state is built");
    assert!(
        fixture.harness.visible(overlay),
        "an empty book says it is empty"
    );
    assert!(
        fixture
            .text("TEST_ORDER_BOOK_EMPTY_OVERLAY")
            .contains("No data")
    );
}

#[test]
fn a_book_with_levels_should_hide_the_empty_state() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.draw();

    let overlay = fixture
        .node("TEST_ORDER_BOOK_EMPTY_OVERLAY")
        .expect("the empty state is built");
    assert!(!fixture.harness.visible(overlay));
}

#[test]
fn the_ladder_should_name_the_published_codes() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.draw();

    assert_eq!(
        fixture.text("TEST_ORDER_BOOK_COLUMN_PRICE"),
        "Price (USDT)",
        "the price column is named by the code the generation published"
    );
    assert_eq!(
        fixture.text("TEST_ORDER_BOOK_COLUMN_AMOUNT"),
        "Amount (BTC)"
    );
    assert_eq!(fixture.text("TEST_ORDER_BOOK_COLUMN_TOTAL"), "Total (BTC)");
}

#[test]
fn an_unpublished_asset_should_be_named_as_unknown() {
    let mut fixture = pane(true);
    let unpublished = test_support::token(test_support::VENUE, "NOWHERE");
    let metadata = OrderBookMetadata {
        quote_asset: unpublished.clone(),
        quantity_unit: QuantityUnit::AssetUnits {
            asset: unpublished.clone(),
        },
        ..metadata()
    };
    fixture.accept(snapshot_with_metadata(
        1,
        &[("101", "1")],
        &[("100", "1")],
        metadata,
    ));
    fixture.draw();

    assert_eq!(
        fixture.text("TEST_ORDER_BOOK_COLUMN_PRICE"),
        "Price (Unknown asset)",
        "an asset the generation does not name is the localized unknown"
    );
    let identity = unpublished.to_string();
    assert!(
        !fixture
            .text("TEST_ORDER_BOOK_COLUMN_PRICE")
            .contains(&identity),
        "a canonical identity is not a name"
    );
}

#[test]
fn a_language_change_should_relabel_the_panes_own_copy() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.draw();

    fixture.harness.switch_language(LanguageCode::ZhCn);
    fixture.frame();
    fixture.frame();

    assert!(
        fixture
            .text("TEST_ORDER_BOOK_COLUMN_PRICE")
            .contains("USDT"),
        "the unit stays the published code"
    );
    assert_ne!(
        fixture.text("TEST_ORDER_BOOK_COLUMN_PRICE"),
        "Price (USDT)",
        "the sentence itself is read in the language showing now"
    );
    assert_eq!(
        *fixture.harness.app().read(&fixture.widget.empty_text),
        "暂无数据"
    );
}

#[test]
fn the_header_should_offer_the_instrument_control_and_the_drawing_controls() {
    let mut fixture = pane(true);
    fixture.headers();

    let keys = [
        INSTRUMENT_KEY_SUFFIX,
        PRICE_STEP_KEY_SUFFIX,
        WINDOW_SIZE_KEY_SUFFIX,
    ];
    for suffix in keys {
        let key = fixture.harness.with_cx(|cx| cx.unique_key(suffix));
        let action = if suffix == INSTRUMENT_KEY_SUFFIX {
            Action::Custom(format_smolstr!("{key}.click"))
        } else {
            Action::Custom(format_smolstr!("{key}.trigger"))
        };
        assert!(
            fixture.harness.app().node_handler_registered(&action),
            "the header control registers its handler: {suffix}"
        );
    }
}

#[test]
fn a_drawing_choice_should_reach_the_next_sync() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.headers();
    fixture.frame();

    let multiplier = PRICE_MULTIPLIERS[2];
    let rows = window_sizes(Some(FIXTURE_DEPTH))
        .iter()
        .copied()
        .find(|rows| *rows != fixture.widget.config.window_size)
        .expect("the ladder offers more than one row limit");
    let price_step = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are built")
        .price_step
        .clone();

    price_step.set_chosen(
        fixture.harness.app_mut(),
        [format_smolstr!("{multiplier}").as_str()],
        true,
    );
    assert_eq!(
        *fixture.harness.app().read(&fixture.widget.header_requests),
        Some(HeaderRequest::PriceStep(multiplier)),
        "the picker hands its choice over through the same signal the control path uses"
    );
    fixture.sync();
    assert_eq!(
        fixture.widget.config.price_multiplier, multiplier,
        "the next sync applies the choice"
    );
    assert_eq!(fixture.publishes.get(), 1, "the choice is written back");
    assert_eq!(
        fixture
            .widget
            .header_right
            .as_ref()
            .expect("the pickers are rebuilt")
            .price_step
            .chosen(fixture.harness.app()),
        vec![format_smolstr!("{multiplier}")],
        "the rebuilt picker shows the choice"
    );

    let window_size = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are rebuilt")
        .window_size
        .clone();
    window_size.set_chosen(
        fixture.harness.app_mut(),
        [format_smolstr!("{rows}").as_str()],
        true,
    );
    assert_eq!(
        *fixture.harness.app().read(&fixture.widget.header_requests),
        Some(HeaderRequest::WindowSize(rows))
    );
    fixture.sync();
    assert_eq!(fixture.widget.config.window_size, rows);
    assert_eq!(fixture.publishes.get(), 2);
}

#[test]
fn the_drawing_pickers_should_be_disabled_until_a_book_is_shown() {
    let mut fixture = pane(true);
    fixture.headers();
    let window = fixture.harness.window();
    assert!(
        fixture
            .widget
            .header_right
            .as_ref()
            .expect("the pickers are built")
            .built
            .disabled,
        "a pane without a book has nothing to regroup"
    );
    let header = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are built");
    let action = Action::Custom(format_smolstr!("{}.trigger", header.price_step.key()));
    let trigger = header
        .price_step
        .trigger_node()
        .expect("the picker trigger is built");
    assert!(fixture.harness.app_mut().dispatch_action(
        window,
        trigger,
        action.clone(),
        ActionSource::Programmatic
    ));
    assert!(
        !fixture
            .widget
            .header_right
            .as_ref()
            .expect("the pickers are built")
            .price_step
            .is_open(fixture.harness.app()),
        "a disabled picker does not open its panel"
    );

    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.frame();
    let header = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are rebuilt");
    assert!(!header.built.disabled);
    let trigger = header
        .price_step
        .trigger_node()
        .expect("the rebuilt trigger is built");
    assert!(fixture.harness.app_mut().dispatch_action(
        window,
        trigger,
        action,
        ActionSource::Programmatic
    ));
    assert!(
        fixture
            .widget
            .header_right
            .as_ref()
            .expect("the pickers are rebuilt")
            .price_step
            .is_open(fixture.harness.app()),
        "an enabled picker opens its panel"
    );
}

#[test]
fn the_drawing_pickers_should_be_rebuilt_in_the_language_showing_now() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.headers();
    fixture.frame();
    let price_key = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are built")
        .price_step
        .key()
        .to_owned();
    let english_rows = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are built")
        .window_size
        .items()[0]
        .label
        .clone();

    fixture.harness.switch_language(LanguageCode::ZhCn);
    fixture.frame();

    let rebuilt = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the pickers are rebuilt");
    assert_eq!(
        rebuilt.price_step.key(),
        price_key,
        "the same suffix in the same instance mints the same key after a rebuild"
    );
    assert_ne!(
        rebuilt.window_size.items()[0].label,
        english_rows,
        "the picker's copy follows the language showing now"
    );
    assert!(
        fixture
            .harness
            .app()
            .node_handler_registered(&Action::Custom(format_smolstr!("{price_key}.trigger"))),
        "the rebuilt picker registers its handler again"
    );
}

#[test]
fn two_panes_should_not_share_a_single_component_key() {
    let mut fixture = pane(true);
    fixture.headers();
    let peer_right = leaf(
        &mut fixture.harness,
        "TEST_ORDER_BOOK_PEER_HEADER_RIGHT",
        (px(320.0), px(32.0)),
    );
    let first_keys = fixture.harness.with_cx(|cx| {
        [
            cx.unique_key(INSTRUMENT_KEY_SUFFIX),
            cx.unique_key(PRICE_STEP_KEY_SUFFIX),
            cx.unique_key(WINDOW_SIZE_KEY_SUFFIX),
        ]
    });
    let first_actions = [
        Action::Custom(format_smolstr!("{}.click", first_keys[0])),
        Action::Custom(format_smolstr!("{}.trigger", first_keys[1])),
        Action::Custom(format_smolstr!("{}.trigger", first_keys[2])),
    ];
    for action in &first_actions {
        assert!(
            fixture.harness.app().node_handler_registered(action),
            "the first pane registers every header control: {action:?}"
        );
    }
    let header_right = fixture
        .widget
        .header_right
        .as_ref()
        .expect("the first pane built its pickers");
    assert_eq!(
        header_right.price_step.key(),
        first_keys[1].as_str(),
        "the picker records the key the pane's own suffix mints"
    );
    assert_eq!(header_right.window_size.key(), first_keys[2].as_str());
    let first_node = fixture
        .widget
        .header_left
        .as_ref()
        .expect("the first pane built its picker")
        .control
        .node();

    let right = fixture.right;
    let (peer, peer_keys) = {
        let services = Rc::clone(fixture.harness.services_rc());
        let window = fixture.harness.window();
        let scope = fixture.harness.app_mut().signal_scope();
        let directory: Rc<dyn MarketDirectory> = Rc::new(fixture.directory.clone());
        let status = WidgetStatus::new(fixture.harness.app_mut(), scope);
        let mut cx = WidgetCx::new(fixture.harness.app_mut(), window, &services, scope);
        let keys = [
            cx.unique_key(INSTRUMENT_KEY_SUFFIX),
            cx.unique_key(PRICE_STEP_KEY_SUFFIX),
            cx.unique_key(WINDOW_SIZE_KEY_SUFFIX),
        ];
        let mut peer = OrderBookWidget::with_source(
            config(Some("ETH")),
            PendingSource,
            directory,
            status,
            WidgetConfigChange::new(|_| {}),
            WidgetAction::new("common.retry", |_| {}),
            &mut cx,
        );
        peer.header(HeaderGroup::Left, right, &mut cx)
            .expect("the second pane's picker builds");
        peer.header(HeaderGroup::Right, peer_right, &mut cx)
            .expect("the second pane's pickers build");
        (peer, keys)
    };
    let peer_actions = [
        Action::Custom(format_smolstr!("{}.click", peer_keys[0])),
        Action::Custom(format_smolstr!("{}.trigger", peer_keys[1])),
        Action::Custom(format_smolstr!("{}.trigger", peer_keys[2])),
    ];
    let peer_node = peer
        .header_left
        .as_ref()
        .expect("the second pane built its picker")
        .control
        .node();

    for (suffix, (first, peer)) in [
        INSTRUMENT_KEY_SUFFIX,
        PRICE_STEP_KEY_SUFFIX,
        WINDOW_SIZE_KEY_SUFFIX,
    ]
    .into_iter()
    .zip(first_keys.into_iter().zip(peer_keys))
    {
        assert_ne!(
            first, peer,
            "each pane mints its own identity for `{suffix}`"
        );
    }
    let peer_header = peer
        .header_right
        .as_ref()
        .expect("the second pane built its pickers");
    assert_ne!(
        peer_header.price_step.trigger_node(),
        fixture
            .widget
            .header_right
            .as_ref()
            .expect("the first pane built its pickers")
            .price_step
            .trigger_node(),
        "each pane builds its own trigger"
    );
    assert_ne!(first_node, peer_node, "and builds its own control");
    for action in &peer_actions {
        assert!(
            fixture.harness.app().node_handler_registered(action),
            "the second pane's control is live beside the first: {action:?}"
        );
    }

    fixture.with_cx(|widget, cx| widget.release(cx));
    for action in &first_actions {
        assert!(
            !fixture.harness.app().node_handler_registered(action),
            "the released pane takes its own component down: {action:?}"
        );
    }
    for action in &peer_actions {
        assert!(
            fixture.harness.app().node_handler_registered(action),
            "and leaves the other pane's component alone: {action:?}"
        );
    }
    assert!(
        fixture.harness.tree().get(peer_node).is_ok(),
        "the other pane's node is untouched"
    );
    let _ = peer;
}

#[test]
fn a_rebuilt_header_control_should_not_leak_its_component_scope() {
    let mut fixture = pane(true);
    fixture.headers();
    fixture.frame();
    let before = fixture.harness.signal_slot_stats().live;

    for language in [LanguageCode::ZhCn, LanguageCode::En] {
        fixture.harness.switch_language(language);
        fixture.frame();
        fixture.frame();
    }

    let after = fixture.harness.signal_slot_stats().live;
    assert_eq!(
        after, before,
        "a rebuilt header hands every value slot back: {before} -> {after}"
    );
}

#[test]
fn mounting_and_releasing_the_pane_should_reuse_its_value_slots() {
    let mut harness = WidgetTestApp::with_translate(product_translate(LanguageCode::En));
    let baseline = harness.signal_slot_stats();
    let mut after_first = baseline;
    for round in 0..8 {
        let pane = harness.mount::<OrderBookWidget>(config(None));
        let mounted = harness.signal_slot_stats();
        pane.release(harness.app_mut());
        let released = harness.signal_slot_stats();
        assert!(
            mounted.live > baseline.live,
            "round {round}: the mounted pane minted its own values"
        );
        assert_eq!(
            released.live, baseline.live,
            "round {round}: the released pane handed every value slot back"
        );
        if round == 0 {
            after_first = released;
        } else {
            assert_eq!(
                released.slots, after_first.slots,
                "round {round}: a later pane reuses the slots the first one allocated"
            );
        }
    }
}

#[test]
fn releasing_the_pane_should_reclaim_its_value_slots_and_canvases() {
    let mut fixture = pane(true);
    fixture.accept(snapshot(1, &[("101", "1")], &[("100", "1")]));
    fixture.draw();
    fixture.headers();
    let mounted = fixture.harness.signal_slot_stats().live;
    let nodes = fixture.harness.node_count();
    assert!(mounted > 0);

    let page = fixture.page;
    fixture.with_cx(|widget, cx| widget.release(cx));

    assert!(
        fixture.harness.signal_slot_stats().live < mounted,
        "the pane hands its value slots back"
    );
    assert_eq!(
        fixture.harness.node_count(),
        nodes,
        "the widget's own release does not remove the surface's nodes"
    );
    assert!(fixture.widget.ask_list.is_none());
    assert!(fixture.widget.bid_list.is_none());
    assert!(fixture.widget.depth_animation.is_none());
    let _ = page;
}

#[test]
fn a_config_should_round_trip_through_its_persisted_form() {
    let config = OrderBookConfig {
        price_multiplier: PRICE_MULTIPLIERS[3],
        window_size: WINDOW_SIZES[1],
        ..config(Some("BTC"))
    };
    let envelope = VersionedWidgetConfig::encode(&config).expect("config should encode");
    let decoded = envelope.decode::<OrderBookConfig>();

    assert_eq!(decoded, config);
}

#[test]
fn an_unselected_config_should_round_trip_through_its_persisted_form() {
    let config = OrderBookConfig::default();
    let envelope = VersionedWidgetConfig::encode(&config).expect("config should encode");
    let decoded = envelope.decode::<OrderBookConfig>();

    assert_eq!(decoded.selection, None);
    assert_eq!(decoded, config);
}

#[test]
fn an_old_payload_should_decode_to_the_defaults() {
    let stored = r#"{"schema_version":1,"payload":"{\"selection\":{\"route\":{\"venue\":\"binance\",\"market\":\"spot\"},\"instrument\":{\"kind\":\"spot\"}},\"price_multiplier\":10,\"window_size\":50}"}"#;
    let envelope: VersionedWidgetConfig =
        serde_json::from_str(stored).expect("the stored envelope should parse");

    let decoded = envelope.decode::<OrderBookConfig>();

    assert_eq!(decoded, OrderBookConfig::default());
}

#[test]
fn an_unsupported_grouping_should_reset_to_the_default() {
    let mut config = OrderBookConfig {
        price_multiplier: 7,
        ..OrderBookConfig::default()
    };

    assert!(
        config.settle(None),
        "a replaced choice is reported as a change"
    );
    assert_eq!(
        config.price_multiplier,
        OrderBookConfig::default().price_multiplier
    );
}

#[test]
fn a_row_limit_should_survive_settling_without_a_route() {
    let mut config = OrderBookConfig {
        window_size: crate::model::SHALLOW_WINDOW_SIZES[0],
        ..OrderBookConfig::default()
    };

    assert!(!config.settle(None));
    assert_eq!(config.window_size, crate::model::SHALLOW_WINDOW_SIZES[0]);
}

#[test]
fn a_host_without_a_directory_should_wait_for_its_market() {
    let mut harness = WidgetTestApp::with_translate(product_translate(LanguageCode::En));
    let pane = harness.mount::<OrderBookWidget>(config(Some("BTC")));

    assert!(matches!(
        pane.status().state(harness.app()),
        WidgetState::Waiting(_)
    ));
    assert_eq!(pane.widget_id(), OrderBookWidget::ID);
    let _ = harness.tree();
}

#[test]
fn a_widget_should_keep_its_identity_and_persisted_options() {
    assert_eq!(OrderBookWidget::ID.as_str(), "kytrix.order_book");
    assert_eq!(OrderBookWidget::CATEGORY, WidgetCategory::Market);
    assert_eq!(
        <OrderBookConfig as WidgetConfig>::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    assert!(
        OrderBookWidget::DESCRIPTION.is_some_and(|key| key.starts_with("widget.descriptions."))
    );
}

fn golden_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(ui_core::test_support::snapshot::device_dir())
        .join(name)
}

fn golden_pixels(harness: &WidgetTestApp, size: (u32, u32), name: &str) {
    use ui_core::math::DevicePixelRatio;

    let window = harness.window();
    let target = harness.app().window(window).expect("the harness window");
    let image = ui_core::test_support::pixels::render_offscreen(
        harness.app(),
        target,
        size,
        DevicePixelRatio::ONE,
        &[],
    )
    .expect("the ladder renders offscreen");
    let path = golden_path(name);
    if std::env::var("KYTRIX_CAPTURE_GOLDEN").is_ok() {
        std::fs::create_dir_all(path.parent().expect("the golden directory")).expect("golden dir");
        std::fs::write(&path, &image.rgba8).expect("golden write");
    }
    let reference = std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{name}: no golden for device `{}` at {}: {error} (capture it with KYTRIX_CAPTURE_GOLDEN=1 on that device)",
            ui_core::test_support::snapshot::device_dir(),
            path.display()
        )
    });
    assert_eq!(
        image.rgba8.len(),
        reference.len(),
        "{name}: the golden size"
    );
    let differing = image
        .rgba8
        .iter()
        .zip(reference.iter())
        .filter(|(drawn, reference)| drawn != reference)
        .count();
    assert_eq!(
        differing, 0,
        "{name} differs from the reference in {differing} bytes"
    );
}

#[test]
fn the_ladder_pixels_match_the_reference() {
    let mut fixture = pane(true);
    let reduce_motion = fixture.harness.services().reduce_motion;
    fixture.harness.app_mut().write(&reduce_motion, true);
    fixture.accept(snapshot(
        1,
        &[("101", "1"), ("102", "3"), ("103", "2")],
        &[("100", "2"), ("99", "1")],
    ));
    fixture.draw();
    golden_pixels(&fixture.harness, (640, 360), "ladder_640x360_dpr1.rgba");
}
