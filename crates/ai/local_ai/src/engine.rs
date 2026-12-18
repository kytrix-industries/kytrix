use std::{
    ffi::{CString, c_char, c_void},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc, Once,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use data_core::download::BoxFuture;
use llama_sys::ffi;
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    error::LocalAiError,
    stop::StopDetector,
    translator::{HY_ASSISTANT_MARKER, HY_BOS_MARKER, HY_USER_MARKER},
};

pub const HY_MT2_DEFAULT_MAX_TOKENS: u32 = 4096;
pub const HY_MT2_DEFAULT_TEMPERATURE: f32 = 0.7;
pub const HY_MT2_DEFAULT_TOP_P: f32 = 0.6;
pub const HY_MT2_DEFAULT_TOP_K: i32 = 20;
pub const HY_MT2_DEFAULT_REPETITION_PENALTY: f32 = 1.05;
pub const HY_MT2_DEFAULT_PENALTY_LAST_N: i32 = 64;
pub const HY_MT2_DEFAULT_SEED: u32 = 42;
pub const HY_MT2_DEFAULT_STOP_TOKEN_IDS: [i32; 4] = [120_001, 120_020, 120_026, 120_008];
pub const HY_MT2_DEFAULT_N_CTX: u32 = 8192;
pub const HY_MT2_DEFAULT_N_BATCH: u32 = 2048;
pub const HY_MT2_DEFAULT_GPU_LAYERS: i32 = 999;

static LLAMA_BACKEND_INIT: Once = Once::new();

unsafe extern "C" fn silent_llama_log(
    _level: ffi::ggml_log_level,
    _text: *const c_char,
    _user_data: *mut c_void,
) {
}

fn ensure_backend_initialized() {
    LLAMA_BACKEND_INIT.call_once(|| unsafe {
        ffi::llama_log_set(Some(silent_llama_log), ptr::null_mut());
        ffi::llama_backend_init();
    });
}

pub fn gpu_offload_supported() -> bool {
    ensure_backend_initialized();
    unsafe { ffi::llama_supports_gpu_offload() }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LlamaModelConfig {
    pub n_ctx: u32,
    pub n_batch: u32,
    pub gpu_layers: i32,
    pub n_threads: Option<i32>,
    pub n_threads_batch: Option<i32>,
}

impl Default for LlamaModelConfig {
    fn default() -> Self {
        Self {
            n_ctx: HY_MT2_DEFAULT_N_CTX,
            n_batch: HY_MT2_DEFAULT_N_BATCH,
            gpu_layers: HY_MT2_DEFAULT_GPU_LAYERS,
            n_threads: None,
            n_threads_batch: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GenerationParams {
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: i32,
    pub repetition_penalty: f32,
    pub penalty_last_n: i32,
    pub seed: u32,
    pub stop_token_ids: Vec<i32>,
    pub stop_sequences: Vec<String>,
    pub add_special: bool,
    pub parse_special: bool,
}

impl GenerationParams {
    pub fn hy_mt2() -> Self {
        Self {
            max_tokens: HY_MT2_DEFAULT_MAX_TOKENS,
            temperature: HY_MT2_DEFAULT_TEMPERATURE,
            top_p: HY_MT2_DEFAULT_TOP_P,
            top_k: HY_MT2_DEFAULT_TOP_K,
            repetition_penalty: HY_MT2_DEFAULT_REPETITION_PENALTY,
            penalty_last_n: HY_MT2_DEFAULT_PENALTY_LAST_N,
            seed: HY_MT2_DEFAULT_SEED,
            stop_token_ids: HY_MT2_DEFAULT_STOP_TOKEN_IDS.to_vec(),
            stop_sequences: vec![
                HY_USER_MARKER.to_owned(),
                HY_ASSISTANT_MARKER.to_owned(),
                HY_BOS_MARKER.to_owned(),
            ],
            add_special: false,
            parse_special: true,
        }
    }
}

impl Default for GenerationParams {
    fn default() -> Self {
        Self::hy_mt2()
    }
}

pub trait TextGenerator: Send + Sync {
    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        params: &'a GenerationParams,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, LocalAiError>>;
}

impl<G: TextGenerator + ?Sized> TextGenerator for Arc<G> {
    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        params: &'a GenerationParams,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, LocalAiError>> {
        (**self).generate(prompt, params, cancel)
    }
}

struct AbortState {
    shutdown: Arc<AtomicBool>,
    active_cancel: Mutex<Option<CancellationToken>>,
}

impl AbortState {
    fn new(shutdown: Arc<AtomicBool>) -> Self {
        Self {
            shutdown,
            active_cancel: Mutex::new(None),
        }
    }

    fn is_cancelled(&self) -> bool {
        if self.shutdown.load(Ordering::Acquire) {
            return true;
        }
        self.active_cancel
            .lock()
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }
}

struct ActiveCancelGuard<'a> {
    state: &'a AbortState,
}

impl<'a> ActiveCancelGuard<'a> {
    fn install(state: &'a AbortState, cancel: CancellationToken) -> Self {
        *state.active_cancel.lock() = Some(cancel);
        Self { state }
    }
}

impl Drop for ActiveCancelGuard<'_> {
    fn drop(&mut self) {
        *self.state.active_cancel.lock() = None;
    }
}

unsafe extern "C" fn llama_abort_callback(data: *mut c_void) -> bool {
    if data.is_null() {
        return false;
    }
    let state = unsafe { &*(data as *const AbortState) };
    state.is_cancelled()
}

struct OwnedModel(*mut ffi::llama_model);

impl Drop for OwnedModel {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ffi::llama_model_free(self.0) };
        }
    }
}

struct OwnedContext(*mut ffi::llama_context);

impl Drop for OwnedContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ffi::llama_free(self.0) };
        }
    }
}

struct OwnedBatch(ffi::llama_batch);

impl Drop for OwnedBatch {
    fn drop(&mut self) {
        unsafe { ffi::llama_batch_free(self.0) };
    }
}

struct SamplerChain(*mut ffi::llama_sampler);

impl SamplerChain {
    fn new(
        vocab: *const ffi::llama_vocab,
        params: &GenerationParams,
    ) -> Result<Self, LocalAiError> {
        let mut chain_params = unsafe { ffi::llama_sampler_chain_default_params() };
        chain_params.no_perf = true;
        let chain_ptr = unsafe { ffi::llama_sampler_chain_init(chain_params) };
        if chain_ptr.is_null() {
            return Err(LocalAiError::SamplerInitFailed);
        }
        let chain = Self(chain_ptr);

        let n_vocab = unsafe { ffi::llama_vocab_n_tokens(vocab) };
        let penalty_last_n = params.penalty_last_n.max(0);
        let repeat_penalty =
            if params.repetition_penalty.is_finite() && params.repetition_penalty > 0.0 {
                params.repetition_penalty
            } else {
                1.0
            };
        let top_p = if params.top_p.is_finite() {
            params.top_p.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let temperature = if params.temperature.is_finite() && params.temperature >= 0.0 {
            params.temperature
        } else {
            0.0
        };

        chain.add(unsafe {
            ffi::llama_sampler_init_penalties(n_vocab, penalty_last_n, repeat_penalty, 0.0, 0.0)
        })?;
        chain.add(unsafe { ffi::llama_sampler_init_top_k(params.top_k) })?;
        chain.add(unsafe { ffi::llama_sampler_init_top_p(top_p, 1) })?;
        chain.add(unsafe { ffi::llama_sampler_init_temp(temperature) })?;
        chain.add(unsafe { ffi::llama_sampler_init_dist(params.seed) })?;

        Ok(chain)
    }

    fn add(&self, sampler: *mut ffi::llama_sampler) -> Result<(), LocalAiError> {
        if sampler.is_null() {
            return Err(LocalAiError::SamplerInitFailed);
        }
        unsafe { ffi::llama_sampler_chain_add(self.0, sampler) };
        Ok(())
    }

    fn sample(&self, ctx: *mut ffi::llama_context) -> ffi::llama_token {
        unsafe { ffi::llama_sampler_sample(self.0, ctx, -1) }
    }
}

impl Drop for SamplerChain {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ffi::llama_sampler_free(self.0) };
        }
    }
}

struct LlamaRuntime {
    batch: OwnedBatch,
    ctx: OwnedContext,
    model: OwnedModel,
    vocab: *const ffi::llama_vocab,
    n_ctx: u32,
    n_batch: u32,
    abort_state: Arc<AbortState>,
}

impl LlamaRuntime {
    fn load(
        c_path: &CString,
        model_path: &Path,
        config: &LlamaModelConfig,
        abort_state: Arc<AbortState>,
    ) -> Result<Self, LocalAiError> {
        ensure_backend_initialized();

        let mut model_params = unsafe { ffi::llama_model_default_params() };
        model_params.n_gpu_layers = if gpu_offload_supported() {
            config.gpu_layers
        } else {
            0
        };

        let model_ptr = unsafe { ffi::llama_model_load_from_file(c_path.as_ptr(), model_params) };
        if model_ptr.is_null() {
            return Err(LocalAiError::ModelLoadFailed {
                path: model_path.to_path_buf(),
            });
        }
        let model = OwnedModel(model_ptr);

        let vocab = unsafe { ffi::llama_model_get_vocab(model.0) };
        if vocab.is_null() {
            return Err(LocalAiError::ModelLoadFailed {
                path: model_path.to_path_buf(),
            });
        }

        let n_ctx = config.n_ctx.max(1);
        let n_batch = config.n_batch.max(1).min(n_ctx);
        let (n_threads, n_threads_batch) = resolve_thread_counts(config);

        let mut ctx_params = unsafe { ffi::llama_context_default_params() };
        ctx_params.n_ctx = n_ctx;
        ctx_params.n_batch = n_batch;
        ctx_params.n_ubatch = ctx_params.n_ubatch.min(n_batch).max(1);
        ctx_params.n_threads = n_threads;
        ctx_params.n_threads_batch = n_threads_batch;
        ctx_params.flash_attn_type = ffi::LLAMA_FLASH_ATTN_TYPE_AUTO;
        ctx_params.no_perf = true;
        ctx_params.abort_callback = Some(llama_abort_callback);
        ctx_params.abort_callback_data = Arc::as_ptr(&abort_state).cast_mut().cast::<c_void>();

        let ctx_ptr = unsafe { ffi::llama_init_from_model(model.0, ctx_params) };
        if ctx_ptr.is_null() {
            return Err(LocalAiError::ContextInitFailed);
        }
        let ctx = OwnedContext(ctx_ptr);

        let batch_capacity = i32::try_from(n_batch).map_err(|_| LocalAiError::BatchInitFailed {
            batch_size: n_batch,
        })?;
        let raw_batch = unsafe { ffi::llama_batch_init(batch_capacity, 0, 1) };
        let batch = OwnedBatch(raw_batch);
        if batch.0.token.is_null()
            || batch.0.pos.is_null()
            || batch.0.n_seq_id.is_null()
            || batch.0.seq_id.is_null()
            || batch.0.logits.is_null()
        {
            return Err(LocalAiError::BatchInitFailed {
                batch_size: n_batch,
            });
        }

        Ok(Self {
            batch,
            ctx,
            model,
            vocab,
            n_ctx,
            n_batch,
            abort_state,
        })
    }

    fn generate(
        &mut self,
        prompt: &str,
        params: &GenerationParams,
        cancel: &CancellationToken,
    ) -> Result<String, LocalAiError> {
        let _guard = ActiveCancelGuard::install(&self.abort_state, cancel.clone());
        if self.abort_state.is_cancelled() {
            return Err(LocalAiError::Cancelled);
        }

        let memory = unsafe { ffi::llama_get_memory(self.ctx.0) };
        if !memory.is_null() {
            unsafe { ffi::llama_memory_clear(memory, true) };
        }

        let prompt_tokens = tokenize(self.vocab, prompt, params.add_special, params.parse_special)?;
        if prompt_tokens.is_empty() || params.max_tokens == 0 {
            return Ok(String::new());
        }

        let context_limit = self.n_ctx as usize;
        if prompt_tokens.len() >= context_limit {
            return Err(LocalAiError::PromptTooLong {
                token_count: prompt_tokens.len(),
                context_limit,
            });
        }

        let chunk_size = self.n_batch as usize;
        let total_chunks = prompt_tokens.len().div_ceil(chunk_size);
        let mut cur_pos: ffi::llama_pos = 0;

        for (chunk_idx, chunk) in prompt_tokens.chunks(chunk_size).enumerate() {
            if self.abort_state.is_cancelled() {
                return Err(LocalAiError::Cancelled);
            }
            let is_last_chunk = chunk_idx + 1 == total_chunks;
            fill_batch_chunk(&mut self.batch.0, chunk, cur_pos, is_last_chunk);
            decode_batch(self.ctx.0, self.batch.0, &self.abort_state)?;
            cur_pos += chunk.len() as ffi::llama_pos;
        }

        let sampler = SamplerChain::new(self.vocab, params)?;
        let mut stop_detector = StopDetector::new(&params.stop_sequences);
        let mut output_bytes = Vec::with_capacity(256);
        let mut piece_buf = vec![0u8; 64];

        let max_generated = params
            .max_tokens
            .min(self.n_ctx.saturating_sub(cur_pos as u32));

        for step in 0..max_generated {
            if self.abort_state.is_cancelled() {
                return Err(LocalAiError::Cancelled);
            }

            let next_token = sampler.sample(self.ctx.0);
            if unsafe { ffi::llama_vocab_is_eog(self.vocab, next_token) }
                || params.stop_token_ids.contains(&next_token)
            {
                break;
            }

            let piece = token_to_piece_bytes(self.vocab, next_token, &mut piece_buf)?;
            if stop_detector.push_bytes(piece, &mut output_bytes) {
                break;
            }

            if step + 1 >= max_generated {
                break;
            }
            if self.abort_state.is_cancelled() {
                return Err(LocalAiError::Cancelled);
            }

            fill_batch_chunk(&mut self.batch.0, &[next_token], cur_pos, true);
            decode_batch(self.ctx.0, self.batch.0, &self.abort_state)?;
            cur_pos += 1;
        }

        stop_detector.finish_bytes(&mut output_bytes);
        let _ = &self.model;
        Ok(String::from_utf8(output_bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
    }
}

pub(crate) struct GenerateJob {
    prompt: String,
    params: GenerationParams,
    cancel: CancellationToken,
    pub reply: oneshot::Sender<Result<String, LocalAiError>>,
}

struct LlamaWorker;

impl LlamaWorker {
    fn run(
        mut runtime: LlamaRuntime,
        mut rx: mpsc::UnboundedReceiver<GenerateJob>,
        shutdown: Arc<AtomicBool>,
    ) {
        while let Some(job) = rx.blocking_recv() {
            if shutdown.load(Ordering::Acquire) || job.cancel.is_cancelled() {
                let _ = job.reply.send(Err(LocalAiError::Cancelled));
                continue;
            }
            let result = runtime.generate(&job.prompt, &job.params, &job.cancel);
            let _ = job.reply.send(result);
        }
    }
}

pub struct LlamaEngine {
    tx: Option<mpsc::UnboundedSender<GenerateJob>>,
    shutdown: Arc<AtomicBool>,
    shutdown_token: CancellationToken,
    model_path: PathBuf,
    config: LlamaModelConfig,
}

impl LlamaEngine {
    pub async fn load(model_path: PathBuf, config: LlamaModelConfig) -> Result<Self, LocalAiError> {
        let c_path = validate_model_path(&model_path)?;
        if !model_path.is_file() {
            return Err(LocalAiError::ModelNotFound { path: model_path });
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_token = CancellationToken::new();
        let abort_state = Arc::new(AbortState::new(Arc::clone(&shutdown)));

        let (tx, rx) = mpsc::unbounded_channel::<GenerateJob>();
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), LocalAiError>>();

        let worker_path = model_path.clone();
        let worker_config = config.clone();
        let worker_shutdown = Arc::clone(&shutdown);

        thread::Builder::new()
            .name("local-ai-llama".to_owned())
            .spawn(move || {
                match LlamaRuntime::load(&c_path, &worker_path, &worker_config, abort_state) {
                    Ok(runtime) => {
                        if ready_tx.send(Ok(())).is_err() {
                            return;
                        }
                        LlamaWorker::run(runtime, rx, worker_shutdown);
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }
            })
            .map_err(|source| LocalAiError::WorkerSpawnFailed { source })?;

        let load_result = ready_rx.await.map_err(|_| LocalAiError::WorkerClosed)?;
        load_result?;

        Ok(Self {
            tx: Some(tx),
            shutdown,
            shutdown_token,
            model_path,
            config,
        })
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn config(&self) -> &LlamaModelConfig {
        &self.config
    }

    #[cfg(test)]
    pub(crate) fn from_test_worker<F>(worker: F) -> Self
    where
        F: FnOnce(mpsc::UnboundedReceiver<GenerateJob>, Arc<AtomicBool>) + Send + 'static,
    {
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_token = CancellationToken::new();
        let (tx, rx) = mpsc::unbounded_channel();
        let worker_shutdown = Arc::clone(&shutdown);
        thread::Builder::new()
            .name("local-ai-test-worker".to_owned())
            .spawn(move || worker(rx, worker_shutdown))
            .expect("spawn test worker");
        Self {
            tx: Some(tx),
            shutdown,
            shutdown_token,
            model_path: PathBuf::from("test.gguf"),
            config: LlamaModelConfig::default(),
        }
    }
}

impl TextGenerator for LlamaEngine {
    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        params: &'a GenerationParams,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, LocalAiError>> {
        if self.shutdown.load(Ordering::Acquire) || cancel.is_cancelled() {
            return Box::pin(async { Err(LocalAiError::Cancelled) });
        }

        let Some(tx) = self.tx.as_ref() else {
            return Box::pin(async { Err(LocalAiError::WorkerClosed) });
        };

        let (reply_tx, reply_rx) = oneshot::channel();
        let job = GenerateJob {
            prompt: prompt.to_owned(),
            params: params.clone(),
            cancel: cancel.clone(),
            reply: reply_tx,
        };

        if tx.send(job).is_err() {
            return Box::pin(async { Err(LocalAiError::WorkerClosed) });
        }

        let cancel_wait = cancel.clone();
        let shutdown_wait = self.shutdown_token.clone();

        Box::pin(async move {
            tokio::select! {
                biased;
                result = reply_rx => {
                    result.unwrap_or(Err(LocalAiError::WorkerClosed))
                }
                () = cancel_wait.cancelled() => {
                    Err(LocalAiError::Cancelled)
                }
                () = shutdown_wait.cancelled() => {
                    Err(LocalAiError::Cancelled)
                }
            }
        })
    }
}

impl Drop for LlamaEngine {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.shutdown_token.cancel();
        self.tx.take();
    }
}

fn validate_model_path(path: &Path) -> Result<CString, LocalAiError> {
    let Some(path_str) = path.to_str() else {
        return Err(LocalAiError::InvalidModelPath {
            path: path.to_path_buf(),
            reason: SmolStr::new_static("path is not valid utf-8"),
        });
    };
    CString::new(path_str).map_err(|_| LocalAiError::InvalidModelPath {
        path: path.to_path_buf(),
        reason: SmolStr::new_static("path contains interior nul byte"),
    })
}

fn resolve_thread_counts(config: &LlamaModelConfig) -> (i32, i32) {
    let cores = thread::available_parallelism().map_or(4, NonZeroUsize::get);
    let default_gen = (cores / 2).clamp(1, 8) as i32;
    let default_batch = cores.clamp(1, 16) as i32;
    let n_threads = config.n_threads.map_or(default_gen, |value| value.max(1));
    let n_threads_batch = config
        .n_threads_batch
        .map_or(default_batch, |value| value.max(1));
    (n_threads, n_threads_batch)
}

fn tokenize(
    vocab: *const ffi::llama_vocab,
    text: &str,
    add_special: bool,
    parse_special: bool,
) -> Result<Vec<ffi::llama_token>, LocalAiError> {
    let text_len = i32::try_from(text.len()).map_err(|_| LocalAiError::TokenizeFailed {
        reason: SmolStr::new_static("prompt exceeds i32 byte length"),
    })?;
    let initial_cap = text.len().saturating_add(32).min(i32::MAX as usize);
    let mut tokens = vec![0 as ffi::llama_token; initial_cap];
    let n = unsafe {
        ffi::llama_tokenize(
            vocab,
            text.as_ptr().cast::<c_char>(),
            text_len,
            tokens.as_mut_ptr(),
            tokens.len() as i32,
            add_special,
            parse_special,
        )
    };
    if n == i32::MIN {
        return Err(LocalAiError::TokenizeFailed {
            reason: SmolStr::new_static("tokenization overflow"),
        });
    }
    if n >= 0 {
        tokens.truncate(n as usize);
        return Ok(tokens);
    }
    let needed = usize::try_from(-n).map_err(|_| LocalAiError::TokenizeFailed {
        reason: SmolStr::new_static("invalid negative token count"),
    })?;
    tokens.resize(needed, 0);
    let n2 = unsafe {
        ffi::llama_tokenize(
            vocab,
            text.as_ptr().cast::<c_char>(),
            text_len,
            tokens.as_mut_ptr(),
            needed as i32,
            add_special,
            parse_special,
        )
    };
    if n2 < 0 {
        return Err(LocalAiError::TokenizeFailed {
            reason: SmolStr::new_static("second tokenization pass failed"),
        });
    }
    tokens.truncate(n2 as usize);
    Ok(tokens)
}

fn fill_batch_chunk(
    batch: &mut ffi::llama_batch,
    tokens: &[ffi::llama_token],
    start_pos: ffi::llama_pos,
    request_last_logit: bool,
) {
    batch.n_tokens = tokens.len() as i32;
    for (idx, &token) in tokens.iter().enumerate() {
        let is_last = idx + 1 == tokens.len();
        unsafe {
            *batch.token.add(idx) = token;
            *batch.pos.add(idx) = start_pos + idx as ffi::llama_pos;
            *batch.n_seq_id.add(idx) = 1;
            *(*batch.seq_id.add(idx)) = 0;
            *batch.logits.add(idx) = i8::from(request_last_logit && is_last);
        }
    }
}

fn decode_batch(
    ctx: *mut ffi::llama_context,
    batch: ffi::llama_batch,
    abort_state: &AbortState,
) -> Result<(), LocalAiError> {
    let code = unsafe { ffi::llama_decode(ctx, batch) };
    if code == 0 {
        return Ok(());
    }
    if code == 2 && abort_state.is_cancelled() {
        return Err(LocalAiError::Cancelled);
    }
    Err(LocalAiError::DecodeFailed { code })
}

fn token_to_piece_bytes(
    vocab: *const ffi::llama_vocab,
    token: ffi::llama_token,
    buf: &mut Vec<u8>,
) -> Result<&[u8], LocalAiError> {
    if buf.len() < 64 {
        buf.resize(64, 0);
    }
    let n = unsafe {
        ffi::llama_token_to_piece(
            vocab,
            token,
            buf.as_mut_ptr().cast::<c_char>(),
            buf.len() as i32,
            0,
            true,
        )
    };
    if n >= 0 {
        return Ok(&buf[..n as usize]);
    }
    if n == i32::MIN {
        return Err(LocalAiError::DetokenizeFailed { token_id: token });
    }
    let needed =
        usize::try_from(-n).map_err(|_| LocalAiError::DetokenizeFailed { token_id: token })?;
    buf.resize(needed, 0);
    let n2 = unsafe {
        ffi::llama_token_to_piece(
            vocab,
            token,
            buf.as_mut_ptr().cast::<c_char>(),
            needed as i32,
            0,
            true,
        )
    };
    if n2 < 0 {
        return Err(LocalAiError::DetokenizeFailed { token_id: token });
    }
    Ok(&buf[..n2 as usize])
}
