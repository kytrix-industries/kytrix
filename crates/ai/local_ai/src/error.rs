use std::{io, path::PathBuf};

use data_core::error::LocalizedError;
use smol_str::SmolStr;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LocalAiError {
    #[error("unknown local model `{model_id}`")]
    UnknownModel { model_id: SmolStr },
    #[error("invalid download url `{url}`: {reason}")]
    InvalidDownloadUrl { url: SmolStr, reason: SmolStr },
    #[error("model file not found at {path:?}")]
    ModelNotFound { path: PathBuf },
    #[error("invalid model path {path:?}: {reason}")]
    InvalidModelPath { path: PathBuf, reason: SmolStr },
    #[error("failed to load model from {path:?}")]
    ModelLoadFailed { path: PathBuf },
    #[error("failed to create llama context")]
    ContextInitFailed,
    #[error("failed to initialize llama batch of size {batch_size}")]
    BatchInitFailed { batch_size: u32 },
    #[error("failed to initialize llama sampler")]
    SamplerInitFailed,
    #[error("failed to spawn inference worker thread: {source}")]
    WorkerSpawnFailed {
        #[source]
        source: io::Error,
    },
    #[error("inference worker is shut down")]
    WorkerClosed,
    #[error("tokenization failed: {reason}")]
    TokenizeFailed { reason: SmolStr },
    #[error("prompt length {token_count} exceeds context capacity {context_limit}")]
    PromptTooLong {
        token_count: usize,
        context_limit: usize,
    },
    #[error("llama decode failed with status {code}")]
    DecodeFailed { code: i32 },
    #[error("token detokenization failed for token {token_id}")]
    DetokenizeFailed { token_id: i32 },
    #[error("generation cancelled")]
    Cancelled,
    #[error("unsupported target language `{language}`")]
    UnsupportedLanguage { language: SmolStr },
    #[error("invalid translation response: {reason}")]
    InvalidTranslationResponse { reason: SmolStr },
}

impl LocalizedError for LocalAiError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::UnknownModel { .. } => "error.local_ai.unknown_model",
            Self::InvalidDownloadUrl { .. } => "error.local_ai.invalid_download_url",
            Self::ModelNotFound { .. } => "error.local_ai.model_not_found",
            Self::InvalidModelPath { .. } => "error.local_ai.invalid_model_path",
            Self::ModelLoadFailed { .. } => "error.local_ai.model_load_failed",
            Self::ContextInitFailed => "error.local_ai.context_init_failed",
            Self::BatchInitFailed { .. } => "error.local_ai.batch_init_failed",
            Self::SamplerInitFailed => "error.local_ai.sampler_init_failed",
            Self::WorkerSpawnFailed { .. } => "error.local_ai.worker_spawn_failed",
            Self::WorkerClosed => "error.local_ai.worker_closed",
            Self::TokenizeFailed { .. } => "error.local_ai.tokenize_failed",
            Self::PromptTooLong { .. } => "error.local_ai.prompt_too_long",
            Self::DecodeFailed { .. } => "error.local_ai.decode_failed",
            Self::DetokenizeFailed { .. } => "error.local_ai.detokenize_failed",
            Self::Cancelled => "error.local_ai.cancelled",
            Self::UnsupportedLanguage { .. } => "error.local_ai.unsupported_language",
            Self::InvalidTranslationResponse { .. } => {
                "error.local_ai.invalid_translation_response"
            }
        }
    }
}
