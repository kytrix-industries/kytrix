use std::{cell::RefCell, cmp::Ordering, rc::Rc};

use data_core::decimal::Decimal;
use market_model::{
    instrument::{ListingInfo, QuantityKind},
    market::Ticker,
    venue::{CapabilityId, CapabilitySet, LONGBRIDGE_US, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    finance::metric::FeedStatus,
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
        icon::{Icon, IconName},
        surface::StatusBeacon,
    },
    math::px,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextSpan, TextStyle, TextWrap},
    theme::{TerminalPalette, TextRole, Theme},
    tooltip::TooltipContent,
    tree::NodeId,
};
use widget::services::LanguageState;

const TICKER_ICON_PX: f32 = 12.0;
const TICKER_ITEM_HEIGHT_PX: f32 = 22.0;
const TICKER_ITEM_GAP_PX: f32 = 10.0;
const TICKER_ICON_VALUE_GAP_PX: f32 = 3.0;
const FULL_VOLUME_MAX_DECIMALS: u32 = 8;

pub const fn supports_toolbar_ticker(capabilities: CapabilitySet) -> bool {
    capabilities.contains(CapabilityId::Tickers)
}

pub fn is_us_session_route(route: &VenueRoute) -> bool {
    route.venue == VenueId::Longbridge && route.scope.as_str() == LONGBRIDGE_US
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TickerDirection {
    Up,
    Down,
    #[default]
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickerSlot {
    Price,
    High,
    Low,
    BaseVolume,
    QuoteVolume,
}

pub fn accept_monotonic(current: &mut Option<i64>, incoming: Option<i64>) -> bool {
    match (*current, incoming) {
        (Some(cur), Some(inc)) if inc < cur => false,
        (_, Some(inc)) => {
            *current = Some(inc);
            true
        }
        (_, None) => true,
    }
}

pub fn resolve_base_volume_unit(info: &ListingInfo, lang: &LanguageState) -> SmolStr {
    match info.quantity_kind {
        QuantityKind::BaseUnits => SmolStr::new(info.base()),
        QuantityKind::QuoteNotional => SmolStr::new(info.quote()),
        QuantityKind::Contracts => lang.text("widget.candlestick.contracts"),
        QuantityKind::OutcomeShares => lang.text("widget.candlestick.outcome_tokens"),
    }
}

fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

pub fn format_price_decimal(value: Decimal, tick_decimals: usize) -> SmolStr {
    let places = tick_decimals
        .max(value.normalize().scale() as usize)
        .clamp(0, 8);
    format_price(decimal_to_f64(value), places)
}

pub fn format_change_and_percent(
    last: Decimal,
    open: Decimal,
    tick_decimals: usize,
) -> (TickerDirection, SmolStr, SmolStr) {
    let diff = last - open;
    let (direction, delta_f64, diff_places) = match last.cmp(&open) {
        Ordering::Greater => (
            TickerDirection::Up,
            decimal_to_f64(diff),
            diff.normalize().scale() as usize,
        ),
        Ordering::Less => (
            TickerDirection::Down,
            decimal_to_f64(diff),
            diff.normalize().scale() as usize,
        ),
        Ordering::Equal => (TickerDirection::Flat, 0.0, 0),
    };
    let change_decimals = tick_decimals.max(diff_places).clamp(0, 8);
    let change = format_signed_delta(delta_f64, change_decimals);
    let percent = if open.is_zero() {
        SmolStr::new_static("--")
    } else {
        let open_f64 = decimal_to_f64(open);
        format_percent((delta_f64 / open_f64) * 100.0, 2, true)
    };
    (direction, change, percent)
}

pub fn format_compact_quantity(value: Decimal) -> SmolStr {
    let val = decimal_to_f64(value);
    if val > 0.0 && val < 1.0 {
        let places = (value.normalize().scale() as usize).clamp(2, 6);
        format_price(val, places)
    } else {
        format_compact_volume(val)
    }
}

pub fn format_full_decimal_grouped(value: Decimal, max_decimals: u32) -> SmolStr {
    let rounded = value.round_dp(max_decimals).normalize();
    let negative = rounded.is_sign_negative() && !rounded.is_zero();
    let scale = rounded.scale() as usize;
    let mut mantissa = rounded.mantissa().unsigned_abs();
    let mut buf = [0u8; 64];
    let mut pos = buf.len();

    if scale > 0 {
        for _ in 0..scale {
            pos -= 1;
            buf[pos] = b'0' + (mantissa % 10) as u8;
            mantissa /= 10;
        }
        pos -= 1;
        buf[pos] = b'.';
    }

    let mut int_digits = 0usize;
    loop {
        if int_digits > 0 && int_digits.is_multiple_of(3) {
            pos -= 1;
            buf[pos] = b',';
        }
        pos -= 1;
        buf[pos] = b'0' + (mantissa % 10) as u8;
        mantissa /= 10;
        int_digits += 1;
        if mantissa == 0 {
            break;
        }
    }

    if negative {
        pos -= 1;
        buf[pos] = b'-';
    }

    SmolStr::new(std::str::from_utf8(&buf[pos..]).expect("ascii decimal"))
}

pub fn direction_color(
    direction: TickerDirection,
    flat_color: Color,
    palette: TerminalPalette,
) -> Color {
    match direction {
        TickerDirection::Up => palette.market_up,
        TickerDirection::Down => palette.market_down,
        TickerDirection::Flat => flat_color,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickerMeta {
    pub is_us_session: bool,
    pub price_decimals: usize,
    pub base_unit: SmolStr,
    pub quote_unit: SmolStr,
}

impl TickerMeta {
    pub fn from_listing(info: &ListingInfo, lang: &LanguageState) -> Self {
        Self {
            is_us_session: is_us_session_route(&info.key.route),
            price_decimals: (info.price_decimals() as usize).min(8),
            base_unit: resolve_base_volume_unit(info, lang),
            quote_unit: SmolStr::new(info.quote()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickerLabels {
    pub last_price_prefix: SmolStr,
    pub change_prefix: SmolStr,
    pub change_percent_prefix: SmolStr,
    pub high_prefix: SmolStr,
    pub low_prefix: SmolStr,
    pub base_volume_prefix: SmolStr,
    pub quote_volume_prefix: SmolStr,
}

impl TickerLabels {
    pub fn resolve(meta: &TickerMeta, lang: &LanguageState) -> Self {
        let tr = lang.translate();
        let last_price_prefix = lang.text("widget.candlestick.ticker.last_price_prefix");
        let (change_prefix, change_percent_prefix, high_prefix, low_prefix, vol_key, vol_plain_key) =
            if meta.is_us_session {
                (
                    lang.text("widget.candlestick.ticker.us.change_prefix"),
                    lang.text("widget.candlestick.ticker.us.change_percent_prefix"),
                    lang.text("widget.candlestick.ticker.us.high_prefix"),
                    lang.text("widget.candlestick.ticker.us.low_prefix"),
                    "widget.candlestick.ticker.us.volume_prefix",
                    "widget.candlestick.ticker.us.volume_no_unit_prefix",
                )
            } else {
                (
                    lang.text("widget.candlestick.ticker.change_24h_prefix"),
                    lang.text("widget.candlestick.ticker.change_percent_24h_prefix"),
                    lang.text("widget.candlestick.ticker.high_24h_prefix"),
                    lang.text("widget.candlestick.ticker.low_24h_prefix"),
                    "widget.candlestick.ticker.volume_24h_prefix",
                    "widget.candlestick.ticker.volume_24h_no_unit_prefix",
                )
            };
        let base_volume_prefix = if meta.base_unit.is_empty() {
            lang.text(vol_plain_key)
        } else {
            tr.format(vol_key, &[("unit", &meta.base_unit)])
        };
        let quote_volume_prefix = if meta.quote_unit.is_empty() {
            lang.text(vol_plain_key)
        } else {
            tr.format(vol_key, &[("unit", &meta.quote_unit)])
        };
        Self {
            last_price_prefix,
            change_prefix,
            change_percent_prefix,
            high_prefix,
            low_prefix,
            base_volume_prefix,
            quote_volume_prefix,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TickerState {
    last_ticker: Option<Ticker>,
    last_monotonic_id: Option<i64>,
    price_direction: TickerDirection,
}

impl TickerState {
    pub fn apply_ticker(&mut self, ticker: Ticker) -> bool {
        if !accept_monotonic(&mut self.last_monotonic_id, ticker.monotonic_id) {
            return false;
        }
        self.price_direction = match self.last_ticker.as_ref() {
            Some(prev) => match ticker.last.cmp(&prev.last) {
                Ordering::Greater => TickerDirection::Up,
                Ordering::Less => TickerDirection::Down,
                Ordering::Equal => TickerDirection::Flat,
            },
            None => TickerDirection::Flat,
        };
        self.last_ticker = Some(ticker);
        true
    }

    pub fn restore_warm(&mut self, ticker: Ticker) {
        self.last_monotonic_id = ticker.monotonic_id;
        self.price_direction = TickerDirection::Flat;
        self.last_ticker = Some(ticker);
    }

    pub fn clear(&mut self) {
        self.last_ticker = None;
        self.last_monotonic_id = None;
        self.price_direction = TickerDirection::Flat;
    }

    pub fn last_ticker(&self) -> Option<&Ticker> {
        self.last_ticker.as_ref()
    }

    pub const fn price_direction(&self) -> TickerDirection {
        self.price_direction
    }
}

pub fn build_item_tooltip(
    slot: TickerSlot,
    state: &TickerState,
    meta: &TickerMeta,
    labels: &TickerLabels,
    palette: TerminalPalette,
) -> Option<TooltipContent> {
    let ticker = state.last_ticker()?;
    match slot {
        TickerSlot::Price => {
            let price_str = format_price_decimal(ticker.last, meta.price_decimals);
            let (change_dir, change_str, pct_str) =
                format_change_and_percent(ticker.last, ticker.open, meta.price_decimals);
            let price_color =
                direction_color(state.price_direction(), palette.text_primary, palette);
            let change_color = direction_color(change_dir, palette.text_secondary, palette);
            let pct_color = if ticker.open.is_zero() {
                palette.text_secondary
            } else {
                change_color
            };

            let cap = labels.last_price_prefix.len()
                + price_str.len()
                + 1
                + labels.change_prefix.len()
                + change_str.len()
                + 1
                + labels.change_percent_prefix.len()
                + pct_str.len();
            let mut text = String::with_capacity(cap);
            let mut spans = Vec::with_capacity(3);

            text.push_str(&labels.last_price_prefix);
            let p_start = text.len();
            text.push_str(&price_str);
            spans.push(color_span(p_start, text.len(), price_color));
            text.push('\n');

            text.push_str(&labels.change_prefix);
            let c_start = text.len();
            text.push_str(&change_str);
            spans.push(color_span(c_start, text.len(), change_color));
            text.push('\n');

            text.push_str(&labels.change_percent_prefix);
            let r_start = text.len();
            text.push_str(&pct_str);
            spans.push(color_span(r_start, text.len(), pct_color));

            Some(TooltipContent::rich(text, spans).with_tabular_nums(true))
        }
        TickerSlot::High => {
            let high = ticker.high?;
            let formatted = format_price_decimal(high, meta.price_decimals);
            Some(
                TooltipContent::plain(format_smolstr!("{}{formatted}", labels.high_prefix))
                    .with_tabular_nums(true),
            )
        }
        TickerSlot::Low => {
            let low = ticker.low?;
            let formatted = format_price_decimal(low, meta.price_decimals);
            Some(
                TooltipContent::plain(format_smolstr!("{}{formatted}", labels.low_prefix))
                    .with_tabular_nums(true),
            )
        }
        TickerSlot::BaseVolume => {
            let formatted = format_full_decimal_grouped(ticker.volume, FULL_VOLUME_MAX_DECIMALS);
            Some(
                TooltipContent::plain(format_smolstr!("{}{formatted}", labels.base_volume_prefix))
                    .with_tabular_nums(true),
            )
        }
        TickerSlot::QuoteVolume => {
            let qvol = ticker.quote_volume?;
            let formatted = format_full_decimal_grouped(qvol, FULL_VOLUME_MAX_DECIMALS);
            Some(
                TooltipContent::plain(format_smolstr!("{}{formatted}", labels.quote_volume_prefix))
                    .with_tabular_nums(true),
            )
        }
    }
}

fn color_span(start: usize, end: usize, color: Color) -> TextSpan {
    TextSpan {
        start,
        end,
        color: Some(color),
        font_weight: None,
        font_slant: None,
        underline: None,
    }
}

struct TickerShared {
    state: TickerState,
    meta: TickerMeta,
    labels: TickerLabels,
    palette: TerminalPalette,
    surface_visible: bool,
    tooltip_builds: u64,
}

#[derive(Default)]
struct RenderedTickerCache {
    strip_visible: bool,
    high_visible: bool,
    low_visible: bool,
    quote_vol_visible: bool,
    last_price: Option<(Decimal, usize)>,
    last_change_inputs: Option<(Decimal, Decimal, usize)>,
    last_high: Option<(Decimal, usize)>,
    last_low: Option<(Decimal, usize)>,
    last_base_vol: Option<Decimal>,
    last_quote_vol: Option<Decimal>,
    price_color: Option<Color>,
    change_color: Option<Color>,
    pct_color: Option<Color>,
}

impl RenderedTickerCache {
    fn invalidate_values(&mut self) {
        self.last_price = None;
        self.last_change_inputs = None;
        self.last_high = None;
        self.last_low = None;
        self.last_base_vol = None;
        self.last_quote_vol = None;
        self.price_color = None;
        self.change_color = None;
        self.pct_color = None;
    }
}

pub struct TopToolbarDom {
    status_holder: NodeId,
    status_beacon: NodeId,
    ticker_strip: NodeId,
    price_item: NodeId,
    price_text: NodeId,
    open_paren_text: NodeId,
    change_text: NodeId,
    space_text: NodeId,
    pct_text: NodeId,
    close_paren_text: NodeId,
    high_item: NodeId,
    high_icon: NodeId,
    high_text: NodeId,
    low_item: NodeId,
    low_icon: NodeId,
    low_text: NodeId,
    base_vol_item: NodeId,
    base_vol_icon: NodeId,
    base_vol_text: NodeId,
    quote_vol_item: NodeId,
    quote_vol_icon: NodeId,
    quote_vol_text: NodeId,
    shared: Rc<RefCell<TickerShared>>,
    cache: RenderedTickerCache,
    last_status: Option<(FeedStatus, Color)>,
    surface_visible: bool,
}

impl TopToolbarDom {
    pub fn mount(ui: &mut UiContext<'_>, top_left: NodeId) -> Self {
        let palette = ui.theme.palette;
        let shared = Rc::new(RefCell::new(TickerShared {
            state: TickerState::default(),
            meta: TickerMeta::default(),
            labels: TickerLabels::default(),
            palette,
            surface_visible: false,
            tooltip_builds: 0,
        }));

        let status_holder = ui.mount_box(
            top_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let status_beacon = StatusBeacon::new(palette.text_dim)
            .diameter(px(10.0))
            .radius(3.5)
            .mount(ui, status_holder);

        let ticker_strip = ui.mount_box(
            top_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let price_item = ui.mount_box(
            ticker_strip,
            ticker_item_layout(0.0, true),
            VisualStyle::default(),
        );
        let primary_style = ticker_text_style(&ui.theme, palette.text_primary);
        let secondary_style = ticker_text_style(&ui.theme, palette.text_secondary);
        let price_text = ui.mount_text_styled(
            price_item,
            SmolStr::new_static(""),
            primary_style.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let open_paren_text = ui.mount_text_styled(
            price_item,
            SmolStr::new_static(" ("),
            secondary_style.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let change_text = ui.mount_text_styled(
            price_item,
            SmolStr::new_static(""),
            secondary_style.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let space_text = ui.mount_text_styled(
            price_item,
            SmolStr::new_static(" "),
            secondary_style.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let pct_text = ui.mount_text_styled(
            price_item,
            SmolStr::new_static(""),
            secondary_style.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let close_paren_text = ui.mount_text_styled(
            price_item,
            SmolStr::new_static(")"),
            secondary_style,
            LayoutStyle::default().flex_shrink(0.0),
        );

        let (high_item, high_icon, high_text) = mount_icon_metric_item(
            ui,
            ticker_strip,
            IconName::ArrowLineUp,
            palette.text_muted,
            &primary_style,
            false,
        );
        let (low_item, low_icon, low_text) = mount_icon_metric_item(
            ui,
            ticker_strip,
            IconName::ArrowLineDown,
            palette.text_muted,
            &primary_style,
            false,
        );
        let (base_vol_item, base_vol_icon, base_vol_text) = mount_icon_metric_item(
            ui,
            ticker_strip,
            IconName::Coin,
            palette.text_muted,
            &primary_style,
            true,
        );
        let (quote_vol_item, quote_vol_icon, quote_vol_text) = mount_icon_metric_item(
            ui,
            ticker_strip,
            IconName::Coins,
            palette.text_muted,
            &primary_style,
            false,
        );

        for (node, slot) in [
            (price_item, TickerSlot::Price),
            (high_item, TickerSlot::High),
            (low_item, TickerSlot::Low),
            (base_vol_item, TickerSlot::BaseVolume),
            (quote_vol_item, TickerSlot::QuoteVolume),
        ] {
            let sh = Rc::clone(&shared);
            ui.set_dynamic_tooltip(node, move || {
                let mut guard = sh.borrow_mut();
                if !guard.surface_visible {
                    return None;
                }
                guard.tooltip_builds = guard.tooltip_builds.wrapping_add(1);
                build_item_tooltip(
                    slot,
                    &guard.state,
                    &guard.meta,
                    &guard.labels,
                    guard.palette,
                )
            });
        }

        Self {
            status_holder,
            status_beacon,
            ticker_strip,
            price_item,
            price_text,
            open_paren_text,
            change_text,
            space_text,
            pct_text,
            close_paren_text,
            high_item,
            high_icon,
            high_text,
            low_item,
            low_icon,
            low_text,
            base_vol_item,
            base_vol_icon,
            base_vol_text,
            quote_vol_item,
            quote_vol_icon,
            quote_vol_text,
            shared,
            cache: RenderedTickerCache::default(),
            last_status: None,
            surface_visible: false,
        }
    }

    pub fn set_surface_visible(&mut self, window: &mut Window, visible: bool) {
        if self.surface_visible == visible {
            return;
        }
        self.surface_visible = visible;
        self.shared.borrow_mut().surface_visible = visible;
        let status_layout = if visible {
            status_holder_layout()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.status_holder, status_layout);
        if !visible {
            self.set_strip_visible(window, false);
            window.refresh_active_tooltip();
        }
    }

    pub fn configure_listing(&mut self, info: &ListingInfo, lang: &LanguageState, theme: &Theme) {
        let meta = TickerMeta::from_listing(info, lang);
        let labels = TickerLabels::resolve(&meta, lang);
        let mut sh = self.shared.borrow_mut();
        sh.meta = meta;
        sh.labels = labels;
        sh.palette = theme.palette;
        drop(sh);
        self.cache.invalidate_values();
    }

    pub fn clear_ticker(&mut self, window: &mut Window) {
        self.shared.borrow_mut().state.clear();
        self.cache.invalidate_values();
        self.set_strip_visible(window, false);
        window.refresh_active_tooltip();
    }

    pub fn restore_warm_ticker(&mut self, ticker: Ticker) {
        self.shared.borrow_mut().state.restore_warm(ticker);
        self.cache.invalidate_values();
    }

    pub fn last_ticker_cloned(&self) -> Option<Ticker> {
        self.shared.borrow().state.last_ticker().cloned()
    }

    pub fn apply_ticker(&mut self, ticker: Ticker) -> bool {
        self.shared.borrow_mut().state.apply_ticker(ticker)
    }

    pub fn tooltip_builds_total(&self) -> u64 {
        self.shared.borrow().tooltip_builds
    }

    pub fn ticker_item_nodes(&self) -> [NodeId; 5] {
        [
            self.price_item,
            self.high_item,
            self.low_item,
            self.base_vol_item,
            self.quote_vol_item,
        ]
    }

    pub fn ticker_strip_node(&self) -> NodeId {
        self.ticker_strip
    }

    pub fn status_holder_node(&self) -> NodeId {
        self.status_holder
    }

    pub fn sync_status(&mut self, window: &mut Window, theme: &Theme, feed_status: FeedStatus) {
        let p = theme.palette;
        let (color, tip) = match feed_status {
            FeedStatus::Connected { latency_ms, .. } => {
                (p.market_up, format_smolstr!("Live · {latency_ms}ms"))
            }
            FeedStatus::Reconnecting { attempt, .. } => {
                (p.warning, format_smolstr!("Reconnecting ({attempt})"))
            }
            FeedStatus::Disconnected => (p.text_dim, SmolStr::new_static("Disconnected")),
            FeedStatus::Stale => (p.warning, SmolStr::new_static("Stale")),
        };
        if self.last_status == Some((feed_status, color)) {
            return;
        }
        self.last_status = Some((feed_status, color));
        StatusBeacon::new(color)
            .diameter(px(10.0))
            .radius(3.5)
            .update_node(window, theme, self.status_beacon);
        window.set_tooltip(self.status_holder, Some(tip.clone()));
        window.set_a11y(self.status_holder, accesskit::Role::Status, tip, None);
    }

    pub fn sync_ticker(&mut self, window: &mut Window, theme: &Theme) {
        let palette = theme.palette;
        let (has_ticker, tick_decimals, price_dir, last, open, high, low, volume, quote_volume) = {
            let mut sh = self.shared.borrow_mut();
            sh.palette = palette;
            if !sh.surface_visible {
                (
                    false,
                    0,
                    TickerDirection::Flat,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    None,
                    None,
                    Decimal::ZERO,
                    None,
                )
            } else if let Some(t) = sh.state.last_ticker() {
                (
                    true,
                    sh.meta.price_decimals,
                    sh.state.price_direction(),
                    t.last,
                    t.open,
                    t.high,
                    t.low,
                    t.volume,
                    t.quote_volume,
                )
            } else {
                (
                    false,
                    0,
                    TickerDirection::Flat,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    None,
                    None,
                    Decimal::ZERO,
                    None,
                )
            }
        };

        if !has_ticker {
            self.set_strip_visible(window, false);
            window.refresh_active_tooltip();
            return;
        }

        self.set_strip_visible(window, true);

        let price_key = (last, tick_decimals);
        if self.cache.last_price != Some(price_key) {
            self.cache.last_price = Some(price_key);
            window.set_text(self.price_text, format_price_decimal(last, tick_decimals));
        }
        let price_col = direction_color(price_dir, palette.text_primary, palette);
        set_cached_text_color(
            window,
            self.price_text,
            &mut self.cache.price_color,
            price_col,
        );

        let change_key = (last, open, tick_decimals);
        let change_dir = match last.cmp(&open) {
            Ordering::Greater => TickerDirection::Up,
            Ordering::Less => TickerDirection::Down,
            Ordering::Equal => TickerDirection::Flat,
        };
        if self.cache.last_change_inputs != Some(change_key) {
            self.cache.last_change_inputs = Some(change_key);
            let (_, change_str, pct_str) = format_change_and_percent(last, open, tick_decimals);
            window.set_text(self.change_text, change_str);
            window.set_text(self.pct_text, pct_str);
        }
        let change_col = direction_color(change_dir, palette.text_secondary, palette);
        let pct_col = if open.is_zero() {
            palette.text_secondary
        } else {
            change_col
        };
        set_cached_text_color(
            window,
            self.change_text,
            &mut self.cache.change_color,
            change_col,
        );
        set_cached_text_color(window, self.pct_text, &mut self.cache.pct_color, pct_col);

        match high {
            Some(v) => {
                if !self.cache.high_visible {
                    self.cache.high_visible = true;
                    let _ = window.set_layout_style(
                        self.high_item,
                        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, true),
                    );
                }
                let key = (v, tick_decimals);
                if self.cache.last_high != Some(key) {
                    self.cache.last_high = Some(key);
                    window.set_text(self.high_text, format_price_decimal(v, tick_decimals));
                }
            }
            None => {
                if self.cache.high_visible {
                    self.cache.high_visible = false;
                    let _ = window.set_layout_style(
                        self.high_item,
                        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, false),
                    );
                }
                self.cache.last_high = None;
            }
        }

        match low {
            Some(v) => {
                if !self.cache.low_visible {
                    self.cache.low_visible = true;
                    let _ = window.set_layout_style(
                        self.low_item,
                        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, true),
                    );
                }
                let key = (v, tick_decimals);
                if self.cache.last_low != Some(key) {
                    self.cache.last_low = Some(key);
                    window.set_text(self.low_text, format_price_decimal(v, tick_decimals));
                }
            }
            None => {
                if self.cache.low_visible {
                    self.cache.low_visible = false;
                    let _ = window.set_layout_style(
                        self.low_item,
                        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, false),
                    );
                }
                self.cache.last_low = None;
            }
        }

        if self.cache.last_base_vol != Some(volume) {
            self.cache.last_base_vol = Some(volume);
            window.set_text(self.base_vol_text, format_compact_quantity(volume));
        }

        match quote_volume {
            Some(v) => {
                if !self.cache.quote_vol_visible {
                    self.cache.quote_vol_visible = true;
                    let _ = window.set_layout_style(
                        self.quote_vol_item,
                        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, true),
                    );
                }
                if self.cache.last_quote_vol != Some(v) {
                    self.cache.last_quote_vol = Some(v);
                    window.set_text(self.quote_vol_text, format_compact_quantity(v));
                }
            }
            None => {
                if self.cache.quote_vol_visible {
                    self.cache.quote_vol_visible = false;
                    let _ = window.set_layout_style(
                        self.quote_vol_item,
                        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, false),
                    );
                }
                self.cache.last_quote_vol = None;
            }
        }

        window.refresh_active_tooltip();
    }

    pub fn apply_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        active_listing: Option<&ListingInfo>,
        feed_status: FeedStatus,
    ) {
        let p = theme.palette;
        {
            let mut sh = self.shared.borrow_mut();
            sh.palette = p;
            if let Some(info) = active_listing {
                sh.meta = TickerMeta::from_listing(info, lang);
            }
            sh.labels = TickerLabels::resolve(&sh.meta, lang);
        }

        let primary_style = ticker_text_style(theme, p.text_primary);
        let secondary_style = ticker_text_style(theme, p.text_secondary);
        for node in [
            self.price_text,
            self.high_text,
            self.low_text,
            self.base_vol_text,
            self.quote_vol_text,
        ] {
            apply_text_style_preserve_text(window, node, primary_style.clone());
        }
        for node in [
            self.open_paren_text,
            self.change_text,
            self.space_text,
            self.pct_text,
            self.close_paren_text,
        ] {
            apply_text_style_preserve_text(window, node, secondary_style.clone());
        }
        for (icon_node, icon_name) in [
            (self.high_icon, IconName::ArrowLineUp),
            (self.low_icon, IconName::ArrowLineDown),
            (self.base_vol_icon, IconName::Coin),
            (self.quote_vol_icon, IconName::Coins),
        ] {
            Icon::new(icon_name)
                .size(px(TICKER_ICON_PX))
                .color(p.text_muted)
                .update_node(window, icon_node, p.text_muted);
        }

        self.last_status = None;
        self.cache.price_color = None;
        self.cache.change_color = None;
        self.cache.pct_color = None;
        self.sync_status(window, theme, feed_status);
        self.sync_ticker(window, theme);
    }

    fn set_strip_visible(&mut self, window: &mut Window, visible: bool) {
        if self.cache.strip_visible == visible {
            return;
        }
        self.cache.strip_visible = visible;
        let layout = if visible {
            ticker_strip_layout()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.ticker_strip, layout);
    }
}

fn mount_icon_metric_item(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    icon_name: IconName,
    icon_color: Color,
    value_style: &TextStyle,
    initially_visible: bool,
) -> (NodeId, NodeId, NodeId) {
    let item = ui.mount_box(
        parent,
        ticker_item_layout(TICKER_ICON_VALUE_GAP_PX, initially_visible),
        VisualStyle::default(),
    );
    let icon = Icon::new(icon_name)
        .size(px(TICKER_ICON_PX))
        .color(icon_color)
        .mount(ui, item);
    let text = ui.mount_text_styled(
        item,
        SmolStr::new_static(""),
        value_style.clone(),
        LayoutStyle::default().flex_shrink(0.0),
    );
    (item, icon, text)
}

fn status_holder_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .size(px(16.0), px(16.0))
        .flex_shrink(0.0)
        .align_center()
        .justify_center()
}

fn ticker_strip_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height_percent(1.0)
        .align_center()
        .gap(px(TICKER_ITEM_GAP_PX), px(0.0))
        .hide_overflow_children()
}

fn ticker_item_layout(gap_x: f32, visible: bool) -> LayoutStyle {
    if !visible {
        return LayoutStyle::default().display_none();
    }
    let mut lay = LayoutStyle::default()
        .row()
        .height(px(TICKER_ITEM_HEIGHT_PX))
        .flex_shrink(0.0)
        .align_center();
    if gap_x > 0.0 {
        lay = lay.gap(px(gap_x), px(0.0));
    }
    lay
}

fn ticker_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn apply_text_style_preserve_text(window: &mut Window, node: NodeId, style: TextStyle) {
    if let Some(mut content) = window.text_content(node).cloned() {
        content.style_override = Some(style);
        content.version = content.version.wrapping_add(1);
        window.set_text_content(node, content);
    }
}

#[inline]
fn set_cached_text_color(
    window: &mut Window,
    node: NodeId,
    cached: &mut Option<Color>,
    color: Color,
) {
    if *cached != Some(color) {
        *cached = Some(color);
        window.set_text_color(node, color);
    }
}
