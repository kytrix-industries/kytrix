use std::{sync::Arc, time::Duration};

use data_core::{download::BoxFuture, stream::DataStream};
use market_model::{
    error::MarketError,
    market::{Adjustment, TimeFrame},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        CapabilityId, POLYMARKET_PREDICT, ScopeDescriptor, VenueId, VenueRoute, venue_descriptor,
    },
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
    },
    ws_pool::KeepaliveSpec,
};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;
use url::Url;

use crate::{
    clob::{fetch_prediction_order_book, fetch_prediction_series},
    gamma::{fetch_event_detail, fetch_events_page},
    http_client::POLYMARKET_ROUTE_KEY,
    ws::{AssetRefTracker, WS_HEARTBEAT_INTERVAL, subscribe_order_book, subscribe_series},
};

pub const DEFAULT_GAMMA_HTTP_ORIGIN: &str = "https://gamma-api.polymarket.com";
pub const DEFAULT_CLOB_HTTP_ORIGIN: &str = "https://clob.polymarket.com";
pub const DEFAULT_CLOB_WS_URL: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/market";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolymarketEndpoints {
    pub gamma_http: SmolStr,
    pub clob_http: SmolStr,
    pub clob_ws: SmolStr,
}

impl Default for PolymarketEndpoints {
    fn default() -> Self {
        Self {
            gamma_http: SmolStr::new_static(DEFAULT_GAMMA_HTTP_ORIGIN),
            clob_http: SmolStr::new_static(DEFAULT_CLOB_HTTP_ORIGIN),
            clob_ws: SmolStr::new_static(DEFAULT_CLOB_WS_URL),
        }
    }
}

pub struct PolymarketAdapter {
    endpoints: PolymarketEndpoints,
    heartbeat_interval: Duration,
    ws_assets: Arc<AssetRefTracker>,
}

impl Default for PolymarketAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl PolymarketAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(PolymarketEndpoints::default())
    }

    pub fn with_endpoints(endpoints: PolymarketEndpoints) -> Self {
        Self {
            endpoints,
            heartbeat_interval: WS_HEARTBEAT_INTERVAL,
            ws_assets: Arc::new(AssetRefTracker::default()),
        }
    }

    pub fn endpoints(&self) -> &PolymarketEndpoints {
        &self.endpoints
    }

    pub fn keepalive_spec(&self) -> KeepaliveSpec {
        KeepaliveSpec {
            interval: self.heartbeat_interval,
            send_while_active: true,
            payload: WsMessage::Text(SmolStr::new_static("PING")),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = interval;
        self
    }
}

pub(crate) fn validate_predict_route(route: &VenueRoute) -> Result<(), MarketError> {
    if route.venue == VenueId::Polymarket && route.scope.as_str() == POLYMARKET_PREDICT {
        Ok(())
    } else {
        Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported polymarket route"),
        })
    }
}

impl VenueAdapter for PolymarketAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Polymarket
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = Url::parse(self.endpoints.clob_ws.as_str()).ok()?;
        Some(VenueProbeTarget {
            route_key: POLYMARKET_ROUTE_KEY,
            url,
            label: SmolStr::new_static("Polymarket"),
            short_label: SmolStr::new_static("PM"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(MarketError::Cancelled);
            }
            let descriptor = venue_descriptor(VenueId::Polymarket);
            let scopes = descriptor
                .scopes
                .iter()
                .map(|spec| ScopeDescriptor {
                    route: VenueRoute::new_static(VenueId::Polymarket, spec.scope),
                    capabilities: spec.capabilities,
                    has_catalog: spec.has_catalog,
                })
                .collect();
            Ok(LoadedCatalog {
                scopes,
                listings: Vec::new(),
            })
        })
    }

    fn disconnect(&self) {
        self.ws_assets.clear();
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability: CapabilityId::Candlesticks,
        })
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability: CapabilityId::Candlesticks,
        })
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability: CapabilityId::OrderBook,
        })
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        None
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        Some(self)
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

impl PredictionAdapter for PolymarketAdapter {
    fn prediction_events<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>> {
        Box::pin(
            async move { fetch_events_page(ctx, self.endpoints.gamma_http.as_str(), query).await },
        )
    }

    fn prediction_event<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
    ) -> BoxFuture<'a, Result<PredictionEventDetail, MarketError>> {
        Box::pin(
            async move { fetch_event_detail(ctx, self.endpoints.gamma_http.as_str(), event).await },
        )
    }

    fn prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'a, Result<Vec<PredictionSeries>, MarketError>> {
        Box::pin(async move {
            fetch_prediction_series(ctx, self.endpoints.clob_http.as_str(), event, legs, range)
                .await
        })
    }

    fn subscribe_prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async move {
            subscribe_series(
                ctx,
                self.endpoints.clob_ws.clone(),
                self.keepalive_spec(),
                Arc::clone(&self.ws_assets),
                event,
                legs,
            )
            .await
        })
    }

    fn prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>> {
        Box::pin(async move {
            fetch_prediction_order_book(ctx, self.endpoints.clob_http.as_str(), event, leg).await
        })
    }

    fn subscribe_prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        Box::pin(async move {
            subscribe_order_book(
                ctx,
                self.endpoints.clob_ws.clone(),
                self.keepalive_spec(),
                Arc::clone(&self.ws_assets),
                event,
                leg,
            )
            .await
        })
    }
}
