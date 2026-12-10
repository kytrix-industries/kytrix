use i18n::Translate;
use smol_str::SmolStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingsSection {
    General,
    Ai,
    Network,
    MarketSources,
    System,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingsPageId {
    Appearance,
    TimeZone,
    AiTranslation,
    ProxyServers,
    ProxyRoutes,
    MarketSources,
    About,
    Account,
}

#[derive(Clone, Debug)]
pub struct SettingsNavItem {
    pub id: SettingsPageId,
    pub section: SettingsSection,
    pub title_key: &'static str,
    pub fallback_en: &'static str,
    pub fallback_zh: &'static str,
    pub keywords: &'static str,
}

pub const SETTINGS_NAV_ITEMS: [SettingsNavItem; 7] = [
    SettingsNavItem {
        id: SettingsPageId::Appearance,
        section: SettingsSection::General,
        title_key: "settings_ui.appearance.title",
        fallback_en: "Appearance",
        fallback_zh: "外观与界面",
        keywords: "appearance theme mode dark light system language market color green red asia international density compact balanced comfortable blur glass frost reduce motion 外观 主题 暗色 亮色 语言 涨跌 颜色 密度 紧凑 平衡 舒适 磨砂 动效",
    },
    SettingsNavItem {
        id: SettingsPageId::TimeZone,
        section: SettingsSection::General,
        title_key: "settings_ui.data_format.title",
        fallback_en: "Data & Time Zone",
        fallback_zh: "数据与时区",
        keywords: "timezone time zone utc offset formatting date 时区 时间 格式 数据",
    },
    SettingsNavItem {
        id: SettingsPageId::AiTranslation,
        section: SettingsSection::Ai,
        title_key: "settings_ui.ai.translation.title",
        fallback_en: "Local AI Translation",
        fallback_zh: "本地 AI 翻译",
        keywords: "ai local translation model llama gguf hy-mt2 huggingface modelscope download directory 模型 翻译 本地 下载 目录",
    },
    SettingsNavItem {
        id: SettingsPageId::ProxyServers,
        section: SettingsSection::Network,
        title_key: "settings_ui.proxies.server_management",
        fallback_en: "Proxy Servers",
        fallback_zh: "代理服务器",
        keywords: "proxy server http socks5 host port auth username password dns 代理 服务器 认证 端口",
    },
    SettingsNavItem {
        id: SettingsPageId::ProxyRoutes,
        section: SettingsSection::Network,
        title_key: "settings_ui.proxies.configure",
        fallback_en: "Routing Rules",
        fallback_zh: "分路由规则",
        keywords: "proxy route direct system default override binance okx hyperliquid longbridge polymarket kytrix updates media 路由 规则 默认 系统",
    },
    SettingsNavItem {
        id: SettingsPageId::MarketSources,
        section: SettingsSection::MarketSources,
        title_key: "settings_ui.market_participants.title",
        fallback_en: "Market Sources",
        fallback_zh: "市场数据源",
        keywords: "market sources venue binance okx hyperliquid longbridge polymarket endpoint region credentials app key secret token 交易所 数据源 节点 区域 凭据 长桥 币安 欧易",
    },
    SettingsNavItem {
        id: SettingsPageId::About,
        section: SettingsSection::System,
        title_key: "settings_ui.about.title",
        fallback_en: "About & Updates",
        fallback_zh: "关于与更新",
        keywords: "about version update release check notes 关于 版本 更新 检查 发行说明",
    },
];

pub fn section_label(section: SettingsSection, tr: &Translate) -> SmolStr {
    match section {
        SettingsSection::General => tr.text("settings_ui.general.title"),
        SettingsSection::Ai => tr.text("settings_ui.ai.title"),
        SettingsSection::Network => tr.text("settings_ui.proxies.title"),
        SettingsSection::MarketSources => tr.text("settings_ui.market_participants.title"),
        SettingsSection::System => tr.text("settings_ui.about.title"),
    }
}

pub fn page_label(id: SettingsPageId, tr: &Translate) -> SmolStr {
    if id == SettingsPageId::Account {
        return tr.text("shell.settings.account_title");
    }
    if let Some(item) = SETTINGS_NAV_ITEMS.iter().find(|n| n.id == id) {
        if let Some(v) = tr.try_text(item.title_key) {
            return v;
        }
        return match tr.locale() {
            i18n::Locale::En => SmolStr::new_static(item.fallback_en),
            i18n::Locale::ZhCn => SmolStr::new_static(item.fallback_zh),
        };
    }
    SmolStr::new_static("Settings")
}

pub fn filter_nav_items(query: &str, tr: &Translate) -> Vec<SettingsPageId> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return SETTINGS_NAV_ITEMS.iter().map(|n| n.id).collect();
    }
    SETTINGS_NAV_ITEMS
        .iter()
        .filter(|item| {
            let haystack = format!(
                "{} {} {} {} {}",
                section_label(item.section, tr).to_lowercase(),
                page_label(item.id, tr).to_lowercase(),
                item.fallback_en.to_lowercase(),
                item.fallback_zh.to_lowercase(),
                item.keywords.to_lowercase(),
            );
            tokens.iter().all(|tok| haystack.contains(tok.as_str()))
        })
        .map(|n| n.id)
        .collect()
}
