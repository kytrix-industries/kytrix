mod catalog;
mod engine;
mod error;
mod stop;
mod translator;

#[cfg(test)]
mod local_ai_tests;

pub use catalog::{
    HY_MT2_MODELS, MODEL_DOWNLOAD_MAX_BYTES, MODEL_DOWNLOAD_ROUTE_KEY, ModelDownloadSite,
    ModelSpec, all_models, default_models_dir, download_request_for, is_model_installed,
    model_by_id, model_path,
};
pub use engine::{
    GenerationParams, HY_MT2_DEFAULT_GPU_LAYERS, HY_MT2_DEFAULT_MAX_TOKENS, HY_MT2_DEFAULT_N_BATCH,
    HY_MT2_DEFAULT_N_CTX, HY_MT2_DEFAULT_PENALTY_LAST_N, HY_MT2_DEFAULT_REPETITION_PENALTY,
    HY_MT2_DEFAULT_SEED, HY_MT2_DEFAULT_STOP_TOKEN_IDS, HY_MT2_DEFAULT_TEMPERATURE,
    HY_MT2_DEFAULT_TOP_K, HY_MT2_DEFAULT_TOP_P, LlamaEngine, LlamaModelConfig, TextGenerator,
    gpu_offload_supported,
};
pub use error::LocalAiError;
pub use stop::{StopDetector, StopPush};
pub use translator::{
    DEFAULT_MAX_BATCH_BYTES, DEFAULT_MAX_BATCH_ITEMS, DEFAULT_MAX_INPUT_BYTES, HY_ASSISTANT_MARKER,
    HY_BOS_MARKER, HY_USER_MARKER, HyMt2Translator, HyMt2TranslatorConfig, SUPPORTED_LANGUAGES,
    TargetLanguage, TextChunk, build_batch_prompt, build_single_prompt, extract_batch_translations,
    resolve_target_language, sanitize_input, split_text_chunks,
};
