use std::collections::BTreeMap;

use ahash::AHashSet;
use data_core::download::{BoxFuture, LocalTranslator};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;

use crate::{
    engine::{GenerationParams, TextGenerator},
    error::LocalAiError,
};

pub const HY_BOS_MARKER: &str = "<｜hy_begin▁of▁sentence｜>";
pub const HY_USER_MARKER: &str = "<｜hy_User｜>";
pub const HY_ASSISTANT_MARKER: &str = "<｜hy_Assistant｜>";

const HY_MARKER_PREFIX: &str = "<｜hy_";
const HY_MARKER_SUFFIX: &str = "｜>";
const MAX_HY_MARKER_BODY_BYTES: usize = 128;

pub const DEFAULT_MAX_INPUT_BYTES: usize = 3_072;
pub const DEFAULT_MAX_BATCH_BYTES: usize = 2_400;
pub const DEFAULT_MAX_BATCH_ITEMS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TargetLanguage {
    pub code: &'static str,
    pub english_name: &'static str,
    pub chinese_name: &'static str,
    pub is_chinese: bool,
}

pub const SUPPORTED_LANGUAGES: [TargetLanguage; 38] = [
    TargetLanguage {
        code: "zh",
        english_name: "Chinese",
        chinese_name: "中文",
        is_chinese: true,
    },
    TargetLanguage {
        code: "zh-hant",
        english_name: "Traditional Chinese",
        chinese_name: "繁体中文",
        is_chinese: true,
    },
    TargetLanguage {
        code: "en",
        english_name: "English",
        chinese_name: "英语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "fr",
        english_name: "French",
        chinese_name: "法语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "pt",
        english_name: "Portuguese",
        chinese_name: "葡萄牙语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "es",
        english_name: "Spanish",
        chinese_name: "西班牙语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ja",
        english_name: "Japanese",
        chinese_name: "日语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "tr",
        english_name: "Turkish",
        chinese_name: "土耳其语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ru",
        english_name: "Russian",
        chinese_name: "俄语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ar",
        english_name: "Arabic",
        chinese_name: "阿拉伯语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ko",
        english_name: "Korean",
        chinese_name: "韩语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "th",
        english_name: "Thai",
        chinese_name: "泰语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "it",
        english_name: "Italian",
        chinese_name: "意大利语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "de",
        english_name: "German",
        chinese_name: "德语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "vi",
        english_name: "Vietnamese",
        chinese_name: "越南语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ms",
        english_name: "Malay",
        chinese_name: "马来语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "id",
        english_name: "Indonesian",
        chinese_name: "印度尼西亚语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "tl",
        english_name: "Filipino",
        chinese_name: "菲律宾语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "hi",
        english_name: "Hindi",
        chinese_name: "印地语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "pl",
        english_name: "Polish",
        chinese_name: "波兰语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "cs",
        english_name: "Czech",
        chinese_name: "捷克语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "nl",
        english_name: "Dutch",
        chinese_name: "荷兰语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "km",
        english_name: "Khmer",
        chinese_name: "高棉语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "my",
        english_name: "Burmese",
        chinese_name: "缅甸语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "fa",
        english_name: "Persian",
        chinese_name: "波斯语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "gu",
        english_name: "Gujarati",
        chinese_name: "古吉拉特语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ur",
        english_name: "Urdu",
        chinese_name: "乌尔都语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "te",
        english_name: "Telugu",
        chinese_name: "泰卢固语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "mr",
        english_name: "Marathi",
        chinese_name: "马拉地语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "he",
        english_name: "Hebrew",
        chinese_name: "希伯来语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "bn",
        english_name: "Bengali",
        chinese_name: "孟加拉语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ta",
        english_name: "Tamil",
        chinese_name: "泰米尔语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "uk",
        english_name: "Ukrainian",
        chinese_name: "乌克兰语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "bo",
        english_name: "Tibetan",
        chinese_name: "藏语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "kk",
        english_name: "Kazakh",
        chinese_name: "哈萨克语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "mn",
        english_name: "Mongolian",
        chinese_name: "蒙古语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "ug",
        english_name: "Uyghur",
        chinese_name: "维吾尔语",
        is_chinese: false,
    },
    TargetLanguage {
        code: "yue",
        english_name: "Cantonese",
        chinese_name: "粤语",
        is_chinese: true,
    },
];

pub fn resolve_target_language(language: &str) -> Result<&'static TargetLanguage, LocalAiError> {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        return Err(LocalAiError::UnsupportedLanguage {
            language: SmolStr::new(language),
        });
    }

    let normalized = trimmed.to_ascii_lowercase().replace('_', "-");
    if let Some(found) = match_language_code(&normalized) {
        return Ok(found);
    }

    if normalized.contains('-') {
        let mut parts = normalized.split('-');
        let primary = parts.next().unwrap_or_default();
        let all_subtags_valid = !primary.is_empty()
            && primary.bytes().all(|byte| byte.is_ascii_alphanumeric())
            && parts.all(|part| {
                !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
            });
        if all_subtags_valid && let Some(found) = match_language_code(primary) {
            return Ok(found);
        }
    }

    if let Some(found) = SUPPORTED_LANGUAGES
        .iter()
        .find(|entry| entry.english_name.eq_ignore_ascii_case(trimmed))
    {
        return Ok(found);
    }

    Err(LocalAiError::UnsupportedLanguage {
        language: SmolStr::new(language),
    })
}

fn match_language_code(normalized: &str) -> Option<&'static TargetLanguage> {
    let canonical = match normalized {
        "zh-hant" | "zh-tw" | "zh-hk" | "zh-mo" | "zh-cht" => "zh-hant",
        value if value.starts_with("zh-hant-") => "zh-hant",
        "zh-yue" | "yue" => "yue",
        value if value.starts_with("zh-yue-") || value.starts_with("yue-") => "yue",
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" | "zh-chs" => "zh",
        value if value.starts_with("zh-hans-") => "zh",
        "fil" => "tl",
        "iw" => "he",
        "in" => "id",
        other => other,
    };
    SUPPORTED_LANGUAGES
        .iter()
        .find(|entry| entry.code == canonical)
}

pub fn sanitize_input(text: &str) -> String {
    if !text.contains(HY_MARKER_PREFIX) {
        return text.to_owned();
    }

    let mut current = text.to_owned();
    while current.contains(HY_MARKER_PREFIX) {
        let mut next = String::with_capacity(current.len());
        let mut rest = current.as_str();
        while let Some(pos) = rest.find(HY_MARKER_PREFIX) {
            next.push_str(&rest[..pos]);
            let after_prefix = &rest[pos + HY_MARKER_PREFIX.len()..];
            let search_end = floor_char_boundary(
                after_prefix,
                MAX_HY_MARKER_BODY_BYTES.min(after_prefix.len()),
            );
            let search_slice = &after_prefix[..search_end];
            if let Some(close_rel) = search_slice.find(HY_MARKER_SUFFIX) {
                let body = &search_slice[..close_rel];
                if !body.contains('\n') && !body.contains('\r') {
                    rest = &after_prefix[close_rel + HY_MARKER_SUFFIX.len()..];
                    continue;
                }
            }
            rest = after_prefix;
        }
        next.push_str(rest);
        if next.len() >= current.len() {
            break;
        }
        current = next;
    }
    current
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextChunk<'a> {
    pub text: &'a str,
    pub separator: &'a str,
}

pub fn split_text_chunks(text: &str, max_bytes: usize) -> Vec<TextChunk<'_>> {
    if text.is_empty() {
        return Vec::new();
    }
    if max_bytes == 0 || text.len() <= max_bytes {
        return vec![TextChunk {
            text,
            separator: "",
        }];
    }

    let estimated_chunks = text.len().div_ceil(max_bytes);
    let mut chunks = Vec::with_capacity(estimated_chunks);
    let mut remaining = text;

    while !remaining.is_empty() {
        if remaining.len() <= max_bytes {
            chunks.push(TextChunk {
                text: remaining,
                separator: "",
            });
            break;
        }

        let boundary = floor_char_boundary(remaining, max_bytes);
        if boundary == 0 {
            let first_len = remaining
                .chars()
                .next()
                .map_or(remaining.len(), char::len_utf8);
            chunks.push(TextChunk {
                text: &remaining[..first_len],
                separator: "",
            });
            remaining = &remaining[first_len..];
            continue;
        }

        let window = &remaining[..boundary];
        let (chunk_end, next_start) = find_split_point(window);
        chunks.push(TextChunk {
            text: &remaining[..chunk_end],
            separator: &remaining[chunk_end..next_start],
        });
        remaining = &remaining[next_start..];
    }

    chunks
}

fn find_split_point(window: &str) -> (usize, usize) {
    if let Some(idx) = window.rfind("\n\n") {
        let next = idx + 2;
        if next > 0 {
            return (idx, next);
        }
    }
    if let Some(idx) = window.rfind('\n') {
        let next = idx + 1;
        if next > 0 {
            return (idx, next);
        }
    }
    if let Some(split) = find_sentence_split(window) {
        return split;
    }
    if let Some((idx, ch)) = window
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
    {
        let next = idx + ch.len_utf8();
        if idx > 0 {
            return (idx, next);
        }
    }
    (window.len(), window.len())
}

fn find_sentence_split(window: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;

    for marker in [". ", "! ", "? "] {
        if let Some(idx) = window.rfind(marker) {
            let chunk_end = idx + 1;
            let next_start = idx + marker.len();
            if best.is_none_or(|(_, best_next)| next_start > best_next) {
                best = Some((chunk_end, next_start));
            }
        }
    }

    for ch in ['。', '！', '？'] {
        if let Some(idx) = window.rfind(ch) {
            let end = idx + ch.len_utf8();
            if best.is_none_or(|(_, best_next)| end > best_next) {
                best = Some((end, end));
            }
        }
    }

    best
}

fn floor_char_boundary(text: &str, max_bytes: usize) -> usize {
    if max_bytes >= text.len() {
        return text.len();
    }
    let mut index = max_bytes;
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

pub fn build_single_prompt(target: &TargetLanguage, text: &str) -> String {
    let sanitized = sanitize_input(text);
    let instruction = if target.is_chinese {
        format!(
            "将以下文本翻译为{}，注意只需要输出翻译后的结果，不要额外解释：\n\n{}",
            target.chinese_name, sanitized
        )
    } else {
        format!(
            "Translate the following segment into {}, without additional explanation.\n\n{}",
            target.english_name, sanitized
        )
    };
    format!("{HY_BOS_MARKER}{HY_USER_MARKER}{instruction}{HY_ASSISTANT_MARKER}")
}

pub fn build_batch_prompt(
    target: &TargetLanguage,
    items: &BTreeMap<SmolStr, String>,
) -> Result<String, LocalAiError> {
    let sanitized: BTreeMap<SmolStr, String> = items
        .iter()
        .map(|(key, value)| (key.clone(), sanitize_input(value)))
        .collect();
    let payload = serde_json::to_string(&sanitized).map_err(|error| {
        LocalAiError::InvalidTranslationResponse {
            reason: format_smolstr!("failed to serialize batch request: {error}"),
        }
    })?;
    let instruction = if target.is_chinese {
        format!(
            "将以下JSON对象中的字符串值翻译为{}，保持所有键名不变，只输出合法的JSON对象，不要额外解释：\n\n{}",
            target.chinese_name, payload
        )
    } else {
        format!(
            "Translate the string values in the following JSON object into {}. Keep all keys unchanged and return ONLY a valid JSON object without additional explanation.\n\n{}",
            target.english_name, payload
        )
    };
    Ok(format!(
        "{HY_BOS_MARKER}{HY_USER_MARKER}{instruction}{HY_ASSISTANT_MARKER}"
    ))
}

pub fn extract_batch_translations(
    raw_response: &str,
    expected_ids: &[SmolStr],
) -> Result<BTreeMap<SmolStr, String>, LocalAiError> {
    let trimmed = raw_response.trim();
    if trimmed.is_empty() {
        return Err(LocalAiError::InvalidTranslationResponse {
            reason: SmolStr::new_static("empty batch translation response"),
        });
    }

    let expected_set: AHashSet<&str> = expected_ids.iter().map(SmolStr::as_str).collect();
    if expected_set.len() != expected_ids.len() {
        return Err(LocalAiError::InvalidTranslationResponse {
            reason: SmolStr::new_static("duplicate expected batch keys"),
        });
    }

    if let Some(fenced) = extract_markdown_fence(trimmed)
        && let Ok(parsed) = parse_balanced_json_candidates(fenced, &expected_set)
    {
        return Ok(parsed);
    }

    parse_balanced_json_candidates(trimmed, &expected_set)
}

fn extract_markdown_fence(text: &str) -> Option<&str> {
    let start_fence = text.find("```")?;
    let after_open = &text[start_fence + 3..];
    let close_rel = after_open.find("```")?;
    let inner = &after_open[..close_rel];
    let body = if let Some(newline) = inner.find('\n') {
        let header = inner[..newline].trim();
        if header.is_empty()
            || header
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            &inner[newline + 1..]
        } else {
            inner
        }
    } else {
        inner
    };
    Some(body.trim())
}

fn parse_balanced_json_candidates(
    text: &str,
    expected_ids: &AHashSet<&str>,
) -> Result<BTreeMap<SmolStr, String>, LocalAiError> {
    let bytes = text.as_bytes();
    let mut search_from = 0usize;
    let mut last_error: Option<SmolStr> = None;

    while let Some(rel_start) = text[search_from..].find('{') {
        let start = search_from + rel_start;
        let Some(end) = find_balanced_object_end(bytes, start) else {
            last_error = Some(SmolStr::new_static("unterminated json object"));
            break;
        };
        let candidate = &text[start..=end];
        match serde_json::from_str::<BTreeMap<SmolStr, String>>(candidate) {
            Ok(parsed) => match validate_batch_map(parsed, expected_ids) {
                Ok(validated) => return Ok(validated),
                Err(error) => {
                    last_error = Some(format_smolstr!("{error}"));
                }
            },
            Err(error) => {
                last_error = Some(format_smolstr!("{error}"));
            }
        }
        search_from = start + 1;
    }

    Err(LocalAiError::InvalidTranslationResponse {
        reason: last_error
            .unwrap_or_else(|| SmolStr::new_static("no valid json object found in response")),
    })
}

fn find_balanced_object_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;

    for (index, &byte) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }

        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn validate_batch_map(
    parsed: BTreeMap<SmolStr, String>,
    expected_ids: &AHashSet<&str>,
) -> Result<BTreeMap<SmolStr, String>, LocalAiError> {
    if parsed.len() != expected_ids.len() {
        return Err(LocalAiError::InvalidTranslationResponse {
            reason: format_smolstr!(
                "expected {} batch keys, got {}",
                expected_ids.len(),
                parsed.len()
            ),
        });
    }

    let mut cleaned = BTreeMap::new();
    for (key, value) in parsed {
        if !expected_ids.contains(key.as_str()) {
            return Err(LocalAiError::InvalidTranslationResponse {
                reason: format_smolstr!("unexpected batch key `{key}`"),
            });
        }
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(LocalAiError::InvalidTranslationResponse {
                reason: format_smolstr!("empty translation for key `{key}`"),
            });
        }
        cleaned.insert(key, trimmed.to_owned());
    }

    Ok(cleaned)
}

#[derive(Clone, Debug)]
pub struct HyMt2TranslatorConfig {
    pub generation: GenerationParams,
    pub max_input_bytes: usize,
    pub max_batch_bytes: usize,
    pub max_batch_items: usize,
}

impl Default for HyMt2TranslatorConfig {
    fn default() -> Self {
        Self {
            generation: GenerationParams::hy_mt2(),
            max_input_bytes: DEFAULT_MAX_INPUT_BYTES,
            max_batch_bytes: DEFAULT_MAX_BATCH_BYTES,
            max_batch_items: DEFAULT_MAX_BATCH_ITEMS,
        }
    }
}

pub struct HyMt2Translator<G> {
    generator: G,
    config: HyMt2TranslatorConfig,
    cancel: CancellationToken,
}

impl<G> HyMt2Translator<G> {
    pub fn new(generator: G) -> Self {
        Self {
            generator,
            config: HyMt2TranslatorConfig::default(),
            cancel: CancellationToken::new(),
        }
    }

    pub fn with_config(generator: G, config: HyMt2TranslatorConfig) -> Self {
        Self {
            generator,
            config,
            cancel: CancellationToken::new(),
        }
    }

    pub fn with_cancellation(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    pub fn generator(&self) -> &G {
        &self.generator
    }

    pub fn config(&self) -> &HyMt2TranslatorConfig {
        &self.config
    }
}

impl<G: TextGenerator> HyMt2Translator<G> {
    pub async fn translate_text(
        &self,
        target_language: &str,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<String, LocalAiError> {
        let target = resolve_target_language(target_language)?;
        if cancel.is_cancelled() {
            return Err(LocalAiError::Cancelled);
        }
        self.translate_single_resolved(target, text, cancel).await
    }

    pub async fn translate_items(
        &self,
        target_language: &str,
        items: Vec<(SmolStr, String)>,
        cancel: &CancellationToken,
    ) -> Result<Vec<(SmolStr, String)>, LocalAiError> {
        let target = resolve_target_language(target_language)?;
        if cancel.is_cancelled() {
            return Err(LocalAiError::Cancelled);
        }
        if items.is_empty() {
            return Ok(Vec::new());
        }

        let mut results: Vec<Option<(SmolStr, String)>> = vec![None; items.len()];
        let mut pending_batch: Vec<(usize, SmolStr, String)> =
            Vec::with_capacity(self.config.max_batch_items.max(1));
        let mut pending_keys: AHashSet<SmolStr> =
            AHashSet::with_capacity(self.config.max_batch_items.max(1));
        let mut pending_bytes = 0usize;

        for (index, (id, text)) in items.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(LocalAiError::Cancelled);
            }
            if text.trim().is_empty() {
                results[index] = Some((id, text));
                continue;
            }

            let sanitized_text = sanitize_input(&text);
            if sanitized_text.trim().is_empty() {
                results[index] = Some((id, String::new()));
                continue;
            }

            let id_has_marker = id.contains(HY_MARKER_PREFIX);
            let item_bytes = id.len().saturating_add(sanitized_text.len());
            let fits_single_budget = sanitized_text.len() <= self.config.max_input_bytes;
            let batchable = !id_has_marker
                && fits_single_budget
                && self.config.max_batch_items > 1
                && item_bytes <= self.config.max_batch_bytes;

            if !batchable {
                self.flush_batch(
                    target,
                    &mut pending_batch,
                    &mut pending_keys,
                    &mut pending_bytes,
                    &mut results,
                    cancel,
                )
                .await?;
                let translated = self
                    .translate_single_resolved(target, &sanitized_text, cancel)
                    .await?;
                results[index] = Some((id, translated));
                continue;
            }

            let would_overflow = pending_batch.len() >= self.config.max_batch_items
                || pending_bytes.saturating_add(item_bytes) > self.config.max_batch_bytes
                || pending_keys.contains(&id);

            if would_overflow {
                self.flush_batch(
                    target,
                    &mut pending_batch,
                    &mut pending_keys,
                    &mut pending_bytes,
                    &mut results,
                    cancel,
                )
                .await?;
            }

            pending_keys.insert(id.clone());
            pending_bytes = pending_bytes.saturating_add(item_bytes);
            pending_batch.push((index, id, sanitized_text));
        }

        self.flush_batch(
            target,
            &mut pending_batch,
            &mut pending_keys,
            &mut pending_bytes,
            &mut results,
            cancel,
        )
        .await?;

        Ok(results.into_iter().flatten().collect())
    }

    async fn flush_batch(
        &self,
        target: &TargetLanguage,
        pending_batch: &mut Vec<(usize, SmolStr, String)>,
        pending_keys: &mut AHashSet<SmolStr>,
        pending_bytes: &mut usize,
        results: &mut [Option<(SmolStr, String)>],
        cancel: &CancellationToken,
    ) -> Result<(), LocalAiError> {
        if pending_batch.is_empty() {
            return Ok(());
        }

        let batch = std::mem::take(pending_batch);
        pending_keys.clear();
        *pending_bytes = 0;

        if batch.len() == 1 {
            let (index, id, text) = batch.into_iter().next().expect("single item batch");
            let translated = self
                .translate_single_resolved(target, &text, cancel)
                .await?;
            results[index] = Some((id, translated));
            return Ok(());
        }

        let mut payload = BTreeMap::new();
        let mut expected_ids = Vec::with_capacity(batch.len());
        for (_, id, text) in &batch {
            expected_ids.push(id.clone());
            payload.insert(id.clone(), text.clone());
        }

        let prompt = build_batch_prompt(target, &payload)?;
        let raw_output = self
            .generator
            .generate(&prompt, &self.config.generation, cancel)
            .await?;

        if let Ok(mut translated_map) = extract_batch_translations(&raw_output, &expected_ids) {
            for (index, id, _) in batch {
                let translated = translated_map.remove(&id).unwrap_or_default();
                results[index] = Some((id, translated));
            }
            return Ok(());
        }

        for (index, id, text) in batch {
            if cancel.is_cancelled() {
                return Err(LocalAiError::Cancelled);
            }
            let translated = self
                .translate_single_resolved(target, &text, cancel)
                .await?;
            results[index] = Some((id, translated));
        }
        Ok(())
    }

    async fn translate_single_resolved(
        &self,
        target: &TargetLanguage,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<String, LocalAiError> {
        if text.trim().is_empty() {
            return Ok(text.to_owned());
        }
        let sanitized = sanitize_input(text);
        if sanitized.trim().is_empty() {
            return Ok(String::new());
        }

        let chunks = split_text_chunks(&sanitized, self.config.max_input_bytes);
        if chunks.len() == 1 {
            let prompt = build_single_prompt(target, chunks[0].text);
            let output = self
                .generator
                .generate(&prompt, &self.config.generation, cancel)
                .await?;
            return Ok(output.trim().to_owned());
        }

        let mut combined = String::with_capacity(sanitized.len());
        for chunk in chunks {
            if cancel.is_cancelled() {
                return Err(LocalAiError::Cancelled);
            }
            if chunk.text.trim().is_empty() {
                combined.push_str(chunk.text);
                combined.push_str(chunk.separator);
                continue;
            }
            let prompt = build_single_prompt(target, chunk.text);
            let output = self
                .generator
                .generate(&prompt, &self.config.generation, cancel)
                .await?;
            combined.push_str(output.trim());
            combined.push_str(chunk.separator);
        }
        Ok(combined)
    }
}

impl<G: TextGenerator> LocalTranslator for HyMt2Translator<G> {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        Box::pin(async move {
            self.translate_items(target_language, items, &self.cancel)
                .await
                .map_err(|error| format_smolstr!("{error}"))
        })
    }
}
