use std::{
    collections::{BTreeMap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use ahash::AHashSet;
use data_core::{
    download::{BoxFuture, LocalTranslator},
    error::LocalizedError,
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::{
        HY_MT2_MODELS, MODEL_DOWNLOAD_MAX_BYTES, MODEL_DOWNLOAD_ROUTE_KEY, ModelDownloadSite,
        ModelSpec, all_models, default_models_dir, download_request_for, is_model_installed,
        model_by_id, model_path,
    },
    engine::{
        GenerationParams, HY_MT2_DEFAULT_GPU_LAYERS, HY_MT2_DEFAULT_MAX_TOKENS,
        HY_MT2_DEFAULT_N_BATCH, HY_MT2_DEFAULT_N_CTX, HY_MT2_DEFAULT_PENALTY_LAST_N,
        HY_MT2_DEFAULT_REPETITION_PENALTY, HY_MT2_DEFAULT_SEED, HY_MT2_DEFAULT_STOP_TOKEN_IDS,
        HY_MT2_DEFAULT_TEMPERATURE, HY_MT2_DEFAULT_TOP_K, HY_MT2_DEFAULT_TOP_P, LlamaEngine,
        LlamaModelConfig, TextGenerator, gpu_offload_supported,
    },
    error::LocalAiError,
    stop::StopDetector,
    translator::{
        HY_ASSISTANT_MARKER, HY_BOS_MARKER, HY_USER_MARKER, HyMt2Translator, HyMt2TranslatorConfig,
        SUPPORTED_LANGUAGES, build_batch_prompt, build_single_prompt, extract_batch_translations,
        resolve_target_language, sanitize_input, split_text_chunks,
    },
};

struct MockGenerator {
    prompts: Mutex<Vec<String>>,
    responses: Mutex<VecDeque<Result<String, LocalAiError>>>,
}

impl MockGenerator {
    fn new(responses: Vec<Result<String, LocalAiError>>) -> Self {
        Self {
            prompts: Mutex::new(Vec::new()),
            responses: Mutex::new(VecDeque::from(responses)),
        }
    }

    fn recorded_prompts(&self) -> Vec<String> {
        self.prompts.lock().clone()
    }
}

impl TextGenerator for MockGenerator {
    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        _params: &'a GenerationParams,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, LocalAiError>> {
        if cancel.is_cancelled() {
            return Box::pin(async { Err(LocalAiError::Cancelled) });
        }
        self.prompts.lock().push(prompt.to_owned());
        let next = self
            .responses
            .lock()
            .pop_front()
            .unwrap_or(Err(LocalAiError::WorkerClosed));
        Box::pin(async move { next })
    }
}

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn catalog_contains_all_eight_hy_mt2_models_with_exact_metadata() {
    let models = all_models();
    assert_eq!(models.len(), 8);
    assert_eq!(models, &HY_MT2_MODELS);

    let expected = [
        (
            "hy_mt2_1_8b_q4_k_m",
            "HY-MT2-1.8B-Q4_K_M",
            "HY-MT2-1.8B-Q4_K_M.gguf",
            1_133_080_448u64,
            "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q4_K_M.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q4_K_M.gguf",
        ),
        (
            "hy_mt2_1_8b_q6_k",
            "HY-MT2-1.8B-Q6_K",
            "HY-MT2-1.8B-Q6_K.gguf",
            1_474_785_120u64,
            "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q6_K.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q6_K.gguf",
        ),
        (
            "hy_mt2_1_8b_q8_0",
            "HY-MT2-1.8B-Q8_0",
            "HY-MT2-1.8B-Q8_0.gguf",
            1_908_528_192u64,
            "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q8_0.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q8_0.gguf",
        ),
        (
            "hy_mt2_1_8b_2bit",
            "HY-MT2-1.8B-2Bit",
            "HY-MT2-1.8B-2Bit.gguf",
            600_534_880u64,
            "https://huggingface.co/tencent/Hy-MT2-1.8B-2Bit-GGUF/resolve/main/Hy-MT2-1.8B-2Bit.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/master/Hy-MT2-1.8B-2Bit.gguf",
        ),
        (
            "hy_mt2_1_8b_1_25bit",
            "HY-MT2-1.8B-1.25Bit",
            "HY-MT2-1.8B-1.25Bit.gguf",
            461_860_800u64,
            "https://huggingface.co/tencent/Hy-MT2-1.8B-1.25Bit-GGUF/resolve/main/Hy-MT2-1.8B-1.25Bit.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-1.25bit-GGUF/resolve/master/Hy-MT2-1.8B-1.25Bit.gguf",
        ),
        (
            "hy_mt2_7b_q4_k_m",
            "HY-MT2-7B-Q4_K_M",
            "HY-MT2-7B-Q4_K_M.gguf",
            4_624_648_896u64,
            "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q4_K_M.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q4_K_M.gguf",
        ),
        (
            "hy_mt2_7b_q6_k",
            "HY-MT2-7B-Q6_K",
            "HY-MT2-7B-Q6_K.gguf",
            6_164_482_720u64,
            "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q6_K.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q6_K.gguf",
        ),
        (
            "hy_mt2_7b_q8_0",
            "HY-MT2-7B-Q8_0",
            "HY-MT2-7B-Q8_0.gguf",
            7_981_928_896u64,
            "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q8_0.gguf",
            "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q8_0.gguf",
        ),
    ];

    for (index, (id, display, filename, size, hf_url, ms_url)) in expected.into_iter().enumerate() {
        let spec = &models[index];
        assert_eq!(spec.id, id);
        assert_eq!(spec.display_name, display);
        assert_eq!(spec.filename, filename);
        assert_eq!(spec.size_bytes, size);
        assert_eq!(spec.hugging_face_url, hf_url);
        assert_eq!(spec.model_scope_url, ms_url);
        assert_eq!(spec.download_url(ModelDownloadSite::HuggingFace), hf_url);
        assert_eq!(spec.download_url(ModelDownloadSite::ModelScope), ms_url);
        assert_eq!(model_by_id(id), Some(spec));
    }

    assert_eq!(model_by_id("nonexistent_model"), None);
    assert_eq!(ModelDownloadSite::default(), ModelDownloadSite::HuggingFace);
}

#[test]
fn default_models_dir_download_request_and_invalid_url_match_spec() {
    let default_dir = default_models_dir();
    assert!(default_dir.ends_with(Path::new("kytrix").join("models")));

    let temp = TempDir::new().expect("create temp dir");
    for spec in all_models() {
        let hf_req =
            download_request_for(spec, ModelDownloadSite::HuggingFace, temp.path()).expect("hf");
        assert_eq!(hf_req.url.as_str(), spec.hugging_face_url);
        assert_eq!(hf_req.destination, model_path(temp.path(), spec));
        assert_eq!(hf_req.expected_size, Some(spec.size_bytes));
        assert_eq!(hf_req.expected_sha256, None);
        assert_eq!(hf_req.max_bytes, MODEL_DOWNLOAD_MAX_BYTES);
        assert_eq!(hf_req.max_bytes, 16 * 1024 * 1024 * 1024);
        assert_eq!(hf_req.route_key.as_str(), MODEL_DOWNLOAD_ROUTE_KEY);

        let ms_req =
            download_request_for(spec, ModelDownloadSite::ModelScope, temp.path()).expect("ms");
        assert_eq!(ms_req.url.as_str(), spec.model_scope_url);
        assert_ne!(hf_req.id, ms_req.id);
    }

    let bad_spec = ModelSpec {
        id: "bad",
        display_name: "Bad",
        filename: "bad.gguf",
        size_bytes: 1,
        hugging_face_url: "not a valid url",
        model_scope_url: "https://example.com/ok.gguf",
    };
    let err = download_request_for(&bad_spec, ModelDownloadSite::HuggingFace, temp.path())
        .expect_err("invalid url");
    assert!(matches!(err, LocalAiError::InvalidDownloadUrl { .. }));
}

#[test]
fn is_model_installed_verifies_file_existence_and_exact_size() {
    let temp = TempDir::new().expect("create temp dir");
    let custom_spec = ModelSpec {
        id: "test_model",
        display_name: "Test",
        filename: "test.gguf",
        size_bytes: 128,
        hugging_face_url: "https://huggingface.co/test/test.gguf",
        model_scope_url: "https://www.modelscope.cn/test/test.gguf",
    };

    assert!(!is_model_installed(temp.path(), &custom_spec));

    let path = model_path(temp.path(), &custom_spec);
    fs::create_dir(&path).expect("create dir with model filename");
    assert!(!is_model_installed(temp.path(), &custom_spec));
    fs::remove_dir(&path).expect("remove dir");

    fs::write(&path, vec![1u8; 64]).expect("write short file");
    assert!(!is_model_installed(temp.path(), &custom_spec));

    fs::write(&path, vec![2u8; 128]).expect("write exact file");
    assert!(is_model_installed(temp.path(), &custom_spec));

    fs::write(&path, vec![3u8; 129]).expect("write oversize file");
    assert!(!is_model_installed(temp.path(), &custom_spec));

    let unsized_spec = ModelSpec {
        size_bytes: 0,
        ..custom_spec
    };
    fs::write(&path, []).expect("write empty file");
    assert!(!is_model_installed(temp.path(), &unsized_spec));

    fs::write(&path, [7u8]).expect("write non-empty file");
    assert!(is_model_installed(temp.path(), &unsized_spec));
}

#[test]
fn markers_and_default_hy_mt2_sampling_and_model_config_match_spec() {
    assert_eq!(
        HY_BOS_MARKER,
        "<\u{ff5c}hy_begin\u{2581}of\u{2581}sentence\u{ff5c}>"
    );
    assert_eq!(HY_USER_MARKER, "<\u{ff5c}hy_User\u{ff5c}>");
    assert_eq!(HY_ASSISTANT_MARKER, "<\u{ff5c}hy_Assistant\u{ff5c}>");

    let params = GenerationParams::hy_mt2();
    assert_eq!(params, GenerationParams::default());
    assert_eq!(params.max_tokens, HY_MT2_DEFAULT_MAX_TOKENS);
    assert_eq!(params.max_tokens, 4096);
    assert!((params.temperature - HY_MT2_DEFAULT_TEMPERATURE).abs() < f32::EPSILON);
    assert!((params.temperature - 0.7).abs() < f32::EPSILON);
    assert!((params.top_p - HY_MT2_DEFAULT_TOP_P).abs() < f32::EPSILON);
    assert!((params.top_p - 0.6).abs() < f32::EPSILON);
    assert_eq!(params.top_k, HY_MT2_DEFAULT_TOP_K);
    assert_eq!(params.top_k, 20);
    assert!((params.repetition_penalty - HY_MT2_DEFAULT_REPETITION_PENALTY).abs() < f32::EPSILON);
    assert!((params.repetition_penalty - 1.05).abs() < f32::EPSILON);
    assert_eq!(params.penalty_last_n, HY_MT2_DEFAULT_PENALTY_LAST_N);
    assert_eq!(params.penalty_last_n, 64);
    assert_eq!(params.seed, HY_MT2_DEFAULT_SEED);
    assert_eq!(params.seed, 42);
    assert_eq!(params.stop_token_ids, HY_MT2_DEFAULT_STOP_TOKEN_IDS);
    assert_eq!(
        params.stop_token_ids,
        vec![120_001, 120_020, 120_026, 120_008]
    );
    assert_eq!(
        params.stop_sequences,
        vec![
            HY_USER_MARKER.to_owned(),
            HY_ASSISTANT_MARKER.to_owned(),
            HY_BOS_MARKER.to_owned(),
        ]
    );
    assert!(!params.add_special);
    assert!(params.parse_special);

    let model_cfg = LlamaModelConfig::default();
    assert_eq!(model_cfg.n_ctx, HY_MT2_DEFAULT_N_CTX);
    assert_eq!(model_cfg.n_ctx, 8192);
    assert_eq!(model_cfg.n_batch, HY_MT2_DEFAULT_N_BATCH);
    assert_eq!(model_cfg.n_batch, 2048);
    assert_eq!(model_cfg.gpu_layers, HY_MT2_DEFAULT_GPU_LAYERS);
    assert_eq!(model_cfg.gpu_layers, 999);
    assert_eq!(model_cfg.n_threads, None);
    assert_eq!(model_cfg.n_threads_batch, None);
}

#[tokio::test]
async fn llama_engine_links_and_reports_load_errors_cleanly() {
    assert_send_sync::<LlamaEngine>();
    let _ = gpu_offload_supported();

    let temp = TempDir::new().expect("create temp dir");
    let missing_path = temp.path().join("does_not_exist.gguf");
    let missing_err =
        match LlamaEngine::load(missing_path.clone(), LlamaModelConfig::default()).await {
            Ok(_) => panic!("missing file must fail"),
            Err(error) => error,
        };
    assert!(matches!(
        missing_err,
        LocalAiError::ModelNotFound { path } if path == missing_path
    ));

    let nul_path = PathBuf::from("bad\0model.gguf");
    let nul_err = match LlamaEngine::load(nul_path, LlamaModelConfig::default()).await {
        Ok(_) => panic!("nul path must fail"),
        Err(error) => error,
    };
    assert!(matches!(nul_err, LocalAiError::InvalidModelPath { .. }));

    let corrupt_path = temp.path().join("corrupt.gguf");
    fs::write(&corrupt_path, b"not a valid gguf file").expect("write corrupt file");
    let load_err = match LlamaEngine::load(corrupt_path.clone(), LlamaModelConfig::default()).await
    {
        Ok(_) => panic!("corrupt gguf must fail"),
        Err(error) => error,
    };
    assert!(matches!(
        load_err,
        LocalAiError::ModelLoadFailed { path } if path == corrupt_path
    ));
}

#[tokio::test]
async fn llama_engine_worker_handles_generation_pre_cancel_and_closed_worker() {
    let engine = Arc::new(LlamaEngine::from_test_worker(move |mut rx, _shutdown| {
        if let Some(job) = rx.blocking_recv() {
            let _ = job.reply.send(Ok("ok".to_owned()));
        }
    }));

    assert_eq!(engine.model_path(), Path::new("test.gguf"));
    assert_eq!(engine.config(), &LlamaModelConfig::default());

    let params = GenerationParams::hy_mt2();
    let active_cancel = CancellationToken::new();
    let reply = engine
        .generate("ping", &params, &active_cancel)
        .await
        .expect("worker response");
    assert_eq!(reply, "ok");

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    let cancel_err = engine
        .generate("ping", &params, &pre_cancelled)
        .await
        .expect_err("pre-cancelled must fail");
    assert!(matches!(cancel_err, LocalAiError::Cancelled));

    let closed_err = engine
        .generate("ping", &params, &active_cancel)
        .await
        .expect_err("exited worker must return WorkerClosed");
    assert!(matches!(closed_err, LocalAiError::WorkerClosed));
}

#[tokio::test]
async fn llama_engine_drop_is_non_blocking_and_cancels_in_flight_generation() {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let engine = Arc::new(LlamaEngine::from_test_worker(move |mut rx, shutdown| {
        if let Some(job) = rx.blocking_recv() {
            let _ = started_tx.send(());
            let deadline = Instant::now() + Duration::from_secs(2);
            while !shutdown.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = job.reply.send(Err(LocalAiError::Cancelled));
        }
    }));

    let cancel = CancellationToken::new();
    let engine_for_task = Arc::clone(&engine);
    let cancel_for_task = cancel.clone();
    let handle = tokio::runtime::Handle::try_current().expect("current test runtime");
    let gen_task = handle.spawn(async move {
        let params = GenerationParams::hy_mt2();
        engine_for_task
            .generate("hello", &params, &cancel_for_task)
            .await
    });

    started_rx.await.expect("worker started job");
    cancel.cancel();

    let result = gen_task.await.expect("join gen task");
    assert!(matches!(result, Err(LocalAiError::Cancelled)));

    let drop_start = Instant::now();
    drop(engine);
    assert!(
        drop_start.elapsed() < Duration::from_millis(200),
        "dropping LlamaEngine must be non-blocking"
    );
}

#[test]
fn stop_detector_handles_one_byte_multibyte_utf8_stop_chunks() {
    let mut detector = StopDetector::new([HY_USER_MARKER, HY_ASSISTANT_MARKER]);
    assert_eq!(
        detector.max_stop_len(),
        HY_USER_MARKER.len().max(HY_ASSISTANT_MARKER.len())
    );

    let stream = format!("你好世界🚀{HY_USER_MARKER}ignored trailing text");
    let mut output = Vec::new();
    let mut stopped_at = None;

    for (index, byte) in stream.as_bytes().iter().enumerate() {
        if detector.push_bytes(&[*byte], &mut output) {
            stopped_at = Some(index);
            break;
        }
    }

    assert!(detector.is_stopped());
    assert!(stopped_at.is_some());
    assert_eq!(String::from_utf8(output).expect("valid utf8"), "你好世界🚀");
    assert!(detector.push_bytes(b"more", &mut Vec::new()));
    assert_eq!(detector.finish(), "");
}

#[test]
fn stop_detector_preserves_multibyte_utf8_with_shared_prefix_bytes() {
    let mut detector = StopDetector::new([HY_USER_MARKER]);
    let mut collected = String::new();

    for piece in ["测试<", "！继续", "<｜hy_", "普通文本", "｜>"] {
        let step = detector.push(piece);
        assert!(!step.stopped);
        collected.push_str(&step.emitted);
    }
    collected.push_str(&detector.finish());

    assert_eq!(collected, "测试<！继续<｜hy_普通文本｜>");
}

#[test]
fn stop_detector_handles_overlapping_prefixes_and_earliest_match() {
    let mut repeated = StopDetector::new(["aab"]);
    let mut out = String::new();
    for ch in ["a", "a", "a", "b", "c"] {
        let step = repeated.push(ch);
        out.push_str(&step.emitted);
        if step.stopped {
            break;
        }
    }
    assert!(repeated.is_stopped());
    assert_eq!(out, "a");

    let mut earliest = StopDetector::new(["bc", "abcd"]);
    let step = earliest.push("xabcdy");
    assert!(step.stopped);
    assert_eq!(step.emitted, "x");

    let mut multi = StopDetector::new(["END", "STOP"]);
    let step = multi.push("hello STOP then END");
    assert!(step.stopped);
    assert_eq!(step.emitted, "hello ");

    let mut streamed_overlap = StopDetector::new(["abc", "bc"]);
    let mut acc = String::new();
    for ch in ["x", "a", "b", "c"] {
        let step = streamed_overlap.push(ch);
        acc.push_str(&step.emitted);
        if step.stopped {
            break;
        }
    }
    assert!(streamed_overlap.is_stopped());
    assert_eq!(acc, "x");
}

#[test]
fn stop_detector_flushes_pending_tail_and_handles_empty_stops_and_invalid_utf8() {
    let mut detector = StopDetector::new([HY_USER_MARKER, HY_USER_MARKER]);
    let first = detector.push("hello ");
    assert_eq!(first.emitted, "hello ");
    assert!(!first.stopped);

    let second = detector.push("<｜hy_Us");
    assert_eq!(second.emitted, "");
    assert!(!second.stopped);

    let tail = detector.finish();
    assert_eq!(tail, "<｜hy_Us");
    assert_eq!(detector.finish(), "");

    let mut passthrough = StopDetector::new(["", ""]);
    assert_eq!(passthrough.max_stop_len(), 0);
    let step = passthrough.push("unchanged");
    assert!(!step.stopped);
    assert_eq!(step.emitted, "unchanged");
    assert_eq!(passthrough.finish(), "");

    let mut utf8_lossy = StopDetector::new(["STOP"]);
    let mut out = Vec::new();
    assert!(!utf8_lossy.push_bytes(&[0xff, b'a', b'b'], &mut out));
    utf8_lossy.finish_bytes(&mut out);
    assert_eq!(out, vec![0xff, b'a', b'b']);
    assert_eq!(utf8_lossy.finish(), "");
}

#[test]
fn stop_detector_scales_linearly_on_large_stream() {
    let mut detector = StopDetector::new([
        HY_USER_MARKER,
        HY_ASSISTANT_MARKER,
        HY_BOS_MARKER,
        "<｜hy_end_of_sentence｜>",
    ]);
    let mut output = Vec::with_capacity(210_000);
    let chunk = b"abcdefghij";
    let start = Instant::now();

    for _ in 0..20_000 {
        assert!(!detector.push_bytes(chunk, &mut output));
    }
    assert!(detector.push_bytes(HY_USER_MARKER.as_bytes(), &mut output));

    let elapsed = start.elapsed();
    assert_eq!(output.len(), 200_000);
    assert!(
        elapsed.as_secs() < 2,
        "stop detector took unexpectedly long: {elapsed:?}"
    );
}

#[test]
fn all_38_target_languages_and_aliases_resolve_cleanly() {
    assert_eq!(SUPPORTED_LANGUAGES.len(), 38);

    let unique_codes: AHashSet<&str> = SUPPORTED_LANGUAGES.iter().map(|lang| lang.code).collect();
    assert_eq!(unique_codes.len(), 38);

    let required_cases = [
        ("zh", "Chinese"),
        ("zh-cn", "Chinese"),
        ("zh-CN", "Chinese"),
        ("zh_CN", "Chinese"),
        ("zh-hans", "Chinese"),
        ("zh-Hans-CN", "Chinese"),
        ("zh-sg", "Chinese"),
        ("zh-tw", "Traditional Chinese"),
        ("zh-TW", "Traditional Chinese"),
        ("zh_TW", "Traditional Chinese"),
        ("zh-hk", "Traditional Chinese"),
        ("zh-HK", "Traditional Chinese"),
        ("zh-hant", "Traditional Chinese"),
        ("zh-Hant-HK", "Traditional Chinese"),
        ("Traditional Chinese", "Traditional Chinese"),
        ("en", "English"),
        ("en-US", "English"),
        ("en_GB", "English"),
        ("fr", "French"),
        ("fr-CA", "French"),
        ("pt", "Portuguese"),
        ("pt-BR", "Portuguese"),
        ("es", "Spanish"),
        ("es-419", "Spanish"),
        ("ja", "Japanese"),
        ("ja-JP", "Japanese"),
        ("tr", "Turkish"),
        ("ru", "Russian"),
        ("ar", "Arabic"),
        ("ko", "Korean"),
        ("th", "Thai"),
        ("it", "Italian"),
        ("de", "German"),
        ("vi", "Vietnamese"),
        ("ms", "Malay"),
        ("id", "Indonesian"),
        ("in", "Indonesian"),
        ("tl", "Filipino"),
        ("fil", "Filipino"),
        ("hi", "Hindi"),
        ("pl", "Polish"),
        ("cs", "Czech"),
        ("nl", "Dutch"),
        ("km", "Khmer"),
        ("my", "Burmese"),
        ("fa", "Persian"),
        ("gu", "Gujarati"),
        ("ur", "Urdu"),
        ("te", "Telugu"),
        ("mr", "Marathi"),
        ("he", "Hebrew"),
        ("iw", "Hebrew"),
        ("bn", "Bengali"),
        ("ta", "Tamil"),
        ("uk", "Ukrainian"),
        ("bo", "Tibetan"),
        ("kk", "Kazakh"),
        ("mn", "Mongolian"),
        ("ug", "Uyghur"),
        ("yue", "Cantonese"),
        ("zh-yue", "Cantonese"),
        ("yue-HK", "Cantonese"),
        ("  Japanese  ", "Japanese"),
    ];

    for (input, expected_name) in required_cases {
        let resolved = resolve_target_language(input)
            .unwrap_or_else(|error| panic!("failed to resolve `{input}`: {error}"));
        assert_eq!(resolved.english_name, expected_name, "input `{input}`");
    }

    for invalid in ["", "   ", "xx", "klingon", "en-", "en--US", "en-!"] {
        let err = resolve_target_language(invalid).expect_err("should reject invalid language");
        assert!(matches!(err, LocalAiError::UnsupportedLanguage { .. }));
        assert_eq!(err.i18n_key(), "error.local_ai.unsupported_language");
    }
}

#[test]
fn sanitize_input_strips_direct_nested_and_unclosed_markers() {
    let direct =
        format!("prefix {HY_BOS_MARKER}{HY_USER_MARKER}middle{HY_ASSISTANT_MARKER} suffix");
    assert_eq!(sanitize_input(&direct), "prefix middle suffix");

    let nested = format!("a<｜hy{HY_USER_MARKER}_Assistant｜>b");
    let cleaned_nested = sanitize_input(&nested);
    assert!(!cleaned_nested.contains("<｜hy_"));
    assert_eq!(cleaned_nested, "ab");

    let unclosed = "hello <｜hy_Assistant world";
    let cleaned_unclosed = sanitize_input(unclosed);
    assert!(!cleaned_unclosed.contains("<｜hy_"));
    assert_eq!(cleaned_unclosed, "hello Assistant world");

    let newline_inside = "hello <｜hy_User\n｜>world";
    let cleaned_newline = sanitize_input(newline_inside);
    assert!(!cleaned_newline.contains("<｜hy_"));
    assert_eq!(cleaned_newline, "hello User\n｜>world");

    let normal = "Price < 100 ｜ BTC > 50k";
    assert_eq!(sanitize_input(normal), normal);
}

#[test]
fn prompt_builder_formats_single_and_batch_prompts_with_sanitization() {
    let en = resolve_target_language("en").expect("en");
    let single_en = build_single_prompt(en, &format!("你好{HY_ASSISTANT_MARKER}世界"));
    assert_eq!(
        single_en,
        format!(
            "{HY_BOS_MARKER}{HY_USER_MARKER}Translate the following segment into English, without additional explanation.\n\n你好世界{HY_ASSISTANT_MARKER}"
        )
    );

    let zh = resolve_target_language("zh-CN").expect("zh");
    let single_zh = build_single_prompt(zh, "Hello world");
    assert_eq!(
        single_zh,
        format!(
            "{HY_BOS_MARKER}{HY_USER_MARKER}将以下文本翻译为中文，注意只需要输出翻译后的结果，不要额外解释：\n\nHello world{HY_ASSISTANT_MARKER}"
        )
    );

    let mut batch = BTreeMap::new();
    batch.insert(SmolStr::new_static("1"), format!("Hi{HY_USER_MARKER}!"));
    batch.insert(SmolStr::new_static("2"), "Bye".to_owned());
    let batch_prompt_en = build_batch_prompt(en, &batch).expect("build en batch prompt");
    assert!(batch_prompt_en.starts_with(&format!("{HY_BOS_MARKER}{HY_USER_MARKER}")));
    assert!(batch_prompt_en.ends_with(HY_ASSISTANT_MARKER));
    assert!(batch_prompt_en.contains(r#"{"1":"Hi!","2":"Bye"}"#));

    let batch_prompt_zh = build_batch_prompt(zh, &batch).expect("build zh batch prompt");
    assert!(batch_prompt_zh.contains("将以下JSON对象中的字符串值翻译为中文"));
    assert!(batch_prompt_zh.contains(r#"{"1":"Hi!","2":"Bye"}"#));
}

#[test]
fn split_text_chunks_preserves_utf8_boundaries_and_separators() {
    let paras = "First paragraph.\n\nSecond paragraph.";
    let chunks = split_text_chunks(paras, 20);
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].text, "First paragraph.");
    assert_eq!(chunks[0].separator, "\n\n");
    assert_eq!(chunks[1].text, "Second paragraph.");
    assert_eq!(chunks[1].separator, "");

    let lines = "Line one\nLine two";
    let line_chunks = split_text_chunks(lines, 10);
    assert_eq!(line_chunks.len(), 2);
    assert_eq!(line_chunks[0].text, "Line one");
    assert_eq!(line_chunks[0].separator, "\n");
    assert_eq!(line_chunks[1].text, "Line two");

    let latin_sentences = "First sentence. Second sentence!";
    let latin_chunks = split_text_chunks(latin_sentences, 20);
    assert_eq!(latin_chunks.len(), 2);
    assert_eq!(latin_chunks[0].text, "First sentence.");
    assert_eq!(latin_chunks[0].separator, " ");
    assert_eq!(latin_chunks[1].text, "Second sentence!");

    let zh_sentences = "这是第一句。这是第二句。";
    let zh_chunks = split_text_chunks(zh_sentences, 24);
    assert_eq!(zh_chunks.len(), 2);
    assert_eq!(zh_chunks[0].text, "这是第一句。");
    assert_eq!(zh_chunks[1].text, "这是第二句。");

    let spaced = "alpha beta gamma";
    let word_chunks = split_text_chunks(spaced, 11);
    assert_eq!(word_chunks.len(), 2);
    assert_eq!(word_chunks[0].text, "alpha beta");
    assert_eq!(word_chunks[0].separator, " ");
    assert_eq!(word_chunks[1].text, "gamma");

    let tiny_utf8 = split_text_chunks("你好🚀", 2);
    let rejoined: String = tiny_utf8
        .iter()
        .flat_map(|chunk| [chunk.text, chunk.separator])
        .collect();
    assert_eq!(tiny_utf8.len(), 3);
    assert_eq!(rejoined, "你好🚀");

    let unlimited = split_text_chunks("abc", 0);
    assert_eq!(unlimited.len(), 1);
    assert_eq!(unlimited[0].text, "abc");

    assert!(split_text_chunks("", 10).is_empty());
}

#[test]
fn extract_batch_translations_handles_valid_and_invalid_responses() {
    let ids = vec![SmolStr::new_static("a"), SmolStr::new_static("b")];

    let clean = extract_batch_translations(r#"{"a": "你好", "b": "世界"}"#, &ids).expect("clean");
    assert_eq!(clean["a"], "你好");
    assert_eq!(clean["b"], "世界");

    let fenced = extract_batch_translations(
        "```json\n{\"a\": \"Hello \\\"world\\\"\", \"b\": \"value {1}\"}\n```",
        &ids,
    )
    .expect("fenced");
    assert_eq!(fenced["a"], "Hello \"world\"");
    assert_eq!(fenced["b"], "value {1}");

    let single_line_fenced =
        extract_batch_translations("```{\"a\":\"one\",\"b\":\"two\"}```\nDone!", &ids)
            .expect("single line fence");
    assert_eq!(single_line_fenced["a"], "one");
    assert_eq!(single_line_fenced["b"], "two");

    let with_prose = extract_batch_translations(
        "Note {draft}: Here is the JSON:\n{\"a\": \"uno\", \"b\": \"dos\"}\nThanks!",
        &ids,
    )
    .expect("prose wrapped");
    assert_eq!(with_prose["a"], "uno");
    assert_eq!(with_prose["b"], "dos");

    assert!(extract_batch_translations("", &ids).is_err());
    assert!(extract_batch_translations(r#"{"a": "only one"}"#, &ids).is_err());
    assert!(extract_batch_translations(r#"{"a": "1", "b": "2", "c": "3"}"#, &ids).is_err());
    assert!(extract_batch_translations(r#"{"a": "1", "c": "2"}"#, &ids).is_err());
    assert!(extract_batch_translations(r#"{"a": "1", "b": "   "}"#, &ids).is_err());
    assert!(extract_batch_translations(r#"{"a": "1", "b": "2""#, &ids).is_err());
    assert!(extract_batch_translations("not json at all", &ids).is_err());

    let dup_ids = vec![SmolStr::new_static("a"), SmolStr::new_static("a")];
    assert!(extract_batch_translations(r#"{"a": "1"}"#, &dup_ids).is_err());
}

#[tokio::test]
async fn translator_empty_and_blank_items_skip_generator() {
    let mock = Arc::new(MockGenerator::new(vec![]));
    let translator = HyMt2Translator::new(Arc::clone(&mock));
    assert!(Arc::ptr_eq(translator.generator(), &mock));
    assert_eq!(
        translator.config().max_input_bytes,
        crate::translator::DEFAULT_MAX_INPUT_BYTES
    );

    let boxed: Box<dyn LocalTranslator> = Box::new(translator);

    let empty = boxed
        .translate_batch("en", Vec::new())
        .await
        .expect("empty batch");
    assert!(empty.is_empty());
    assert!(mock.recorded_prompts().is_empty());

    let blanks = boxed
        .translate_batch(
            "zh-CN",
            vec![
                (SmolStr::new_static("1"), String::new()),
                (SmolStr::new_static("2"), "   ".to_owned()),
                (SmolStr::new_static("3"), HY_USER_MARKER.to_owned()),
            ],
        )
        .await
        .expect("blank items");
    assert_eq!(
        blanks,
        vec![
            (SmolStr::new_static("1"), String::new()),
            (SmolStr::new_static("2"), "   ".to_owned()),
            (SmolStr::new_static("3"), String::new()),
        ]
    );
    assert!(mock.recorded_prompts().is_empty());
}

#[tokio::test]
async fn translator_single_item_and_batch_happy_path_via_local_translator() {
    let mock = Arc::new(MockGenerator::new(vec![
        Ok("  Bonjour  ".to_owned()),
        Ok("```json\n{\"k1\": \"你好\", \"k2\": \"世界\"}\n```".to_owned()),
    ]));
    let translator: Box<dyn LocalTranslator> = Box::new(HyMt2Translator::new(Arc::clone(&mock)));

    let single = translator
        .translate_batch(
            "fr",
            vec![(SmolStr::new_static("only"), "Hello".to_owned())],
        )
        .await
        .expect("single item");
    assert_eq!(
        single,
        vec![(SmolStr::new_static("only"), "Bonjour".to_owned())]
    );

    let batch = translator
        .translate_batch(
            "zh-CN",
            vec![
                (SmolStr::new_static("k1"), "Hello".to_owned()),
                (SmolStr::new_static("k2"), "World".to_owned()),
            ],
        )
        .await
        .expect("batch");
    assert_eq!(
        batch,
        vec![
            (SmolStr::new_static("k1"), "你好".to_owned()),
            (SmolStr::new_static("k2"), "世界".to_owned()),
        ]
    );

    let prompts = mock.recorded_prompts();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("Translate the following segment into French"));
    assert!(prompts[1].contains("JSON"));
}

#[tokio::test]
async fn translator_falls_back_to_single_item_on_corrupted_or_partial_batch() {
    let mock = Arc::new(MockGenerator::new(vec![
        Ok(r#"{"k1": "only partial"}"#.to_owned()),
        Ok("你好".to_owned()),
        Ok("世界".to_owned()),
    ]));
    let translator = HyMt2Translator::new(Arc::clone(&mock));
    let cancel = CancellationToken::new();

    let result = translator
        .translate_items(
            "zh",
            vec![
                (SmolStr::new_static("k1"), "Hello".to_owned()),
                (SmolStr::new_static("k2"), "World".to_owned()),
            ],
            &cancel,
        )
        .await
        .expect("fallback succeeds");

    assert_eq!(
        result,
        vec![
            (SmolStr::new_static("k1"), "你好".to_owned()),
            (SmolStr::new_static("k2"), "世界".to_owned()),
        ]
    );
    assert_eq!(mock.recorded_prompts().len(), 3);
}

#[tokio::test]
async fn translator_splits_long_inputs_flushes_batches_and_handles_special_ids() {
    let mock = Arc::new(MockGenerator::new(vec![
        Ok("第一段。".to_owned()),
        Ok("第二段。".to_owned()),
        Ok("干净".to_owned()),
        Ok("一".to_owned()),
        Ok("二".to_owned()),
        Ok(r#"{"b1":"A","b2":"B"}"#.to_owned()),
        Ok("C".to_owned()),
    ]));
    let config = HyMt2TranslatorConfig {
        max_input_bytes: 20,
        max_batch_bytes: 16,
        max_batch_items: 2,
        ..HyMt2TranslatorConfig::default()
    };
    let translator = HyMt2Translator::with_config(Arc::clone(&mock), config);
    let cancel = CancellationToken::new();

    let long_translated = translator
        .translate_text("zh", "First paragraph.\n\nSecond paragraph.", &cancel)
        .await
        .expect("chunked translate");
    assert_eq!(long_translated, "第一段。\n\n第二段。");

    let dup_items = translator
        .translate_items(
            "zh",
            vec![
                (format_smolstr!("bad{HY_USER_MARKER}"), "Clean".to_owned()),
                (SmolStr::new_static("dup"), "One".to_owned()),
                (SmolStr::new_static("dup"), "Two".to_owned()),
            ],
            &cancel,
        )
        .await
        .expect("special ids");
    assert_eq!(dup_items.len(), 3);
    assert_eq!(dup_items[0].1, "干净");
    assert_eq!(dup_items[1].1, "一");
    assert_eq!(dup_items[2].1, "二");

    let batched_items = translator
        .translate_items(
            "zh",
            vec![
                (SmolStr::new_static("b1"), "Alpha".to_owned()),
                (SmolStr::new_static("b2"), "Beta".to_owned()),
                (SmolStr::new_static("b3"), "Gamma".to_owned()),
            ],
            &cancel,
        )
        .await
        .expect("batch overflow");
    assert_eq!(batched_items.len(), 3);
    assert_eq!(batched_items[0].1, "A");
    assert_eq!(batched_items[1].1, "B");
    assert_eq!(batched_items[2].1, "C");

    let prompts = mock.recorded_prompts();
    for prompt in &prompts {
        assert_eq!(prompt.matches(HY_USER_MARKER).count(), 1);
        assert_eq!(prompt.matches(HY_ASSISTANT_MARKER).count(), 1);
    }
}

#[tokio::test]
async fn translator_propagates_errors_and_cancellation() {
    let cancel = CancellationToken::new();
    cancel.cancel();

    let mock_cancelled = Arc::new(MockGenerator::new(vec![Ok("unused".to_owned())]));
    let translator_cancelled =
        HyMt2Translator::new(Arc::clone(&mock_cancelled)).with_cancellation(cancel.clone());

    let direct_err = translator_cancelled
        .translate_text("en", "hello", &cancel)
        .await
        .expect_err("cancelled");
    assert!(matches!(direct_err, LocalAiError::Cancelled));

    let trait_obj: &dyn LocalTranslator = &translator_cancelled;
    let trait_err = trait_obj
        .translate_batch("en", vec![(SmolStr::new_static("1"), "hello".to_owned())])
        .await
        .expect_err("trait cancelled");
    assert!(trait_err.contains("cancelled"));
    assert!(mock_cancelled.recorded_prompts().is_empty());

    let mock_failing = Arc::new(MockGenerator::new(vec![Err(LocalAiError::DecodeFailed {
        code: -1,
    })]));
    let translator_failing = HyMt2Translator::new(mock_failing);
    let err = translator_failing
        .translate_items(
            "en",
            vec![
                (SmolStr::new_static("1"), "hello".to_owned()),
                (SmolStr::new_static("2"), "world".to_owned()),
            ],
            &CancellationToken::new(),
        )
        .await
        .expect_err("decode failure should not be swallowed");
    assert!(matches!(err, LocalAiError::DecodeFailed { code: -1 }));
}

#[test]
fn local_ai_error_i18n_keys_are_distinct_and_prefixed() {
    let errors = [
        LocalAiError::UnknownModel {
            model_id: SmolStr::new_static("x"),
        },
        LocalAiError::InvalidDownloadUrl {
            url: SmolStr::new_static("u"),
            reason: SmolStr::new_static("r"),
        },
        LocalAiError::ModelNotFound {
            path: PathBuf::from("a"),
        },
        LocalAiError::InvalidModelPath {
            path: PathBuf::from("b"),
            reason: SmolStr::new_static("r"),
        },
        LocalAiError::ModelLoadFailed {
            path: PathBuf::from("c"),
        },
        LocalAiError::ContextInitFailed,
        LocalAiError::BatchInitFailed { batch_size: 1 },
        LocalAiError::SamplerInitFailed,
        LocalAiError::WorkerSpawnFailed {
            source: io::Error::other("spawn"),
        },
        LocalAiError::WorkerClosed,
        LocalAiError::TokenizeFailed {
            reason: SmolStr::new_static("t"),
        },
        LocalAiError::PromptTooLong {
            token_count: 9000,
            context_limit: 8192,
        },
        LocalAiError::DecodeFailed { code: -1 },
        LocalAiError::DetokenizeFailed { token_id: 1 },
        LocalAiError::Cancelled,
        LocalAiError::UnsupportedLanguage {
            language: SmolStr::new_static("xx"),
        },
        LocalAiError::InvalidTranslationResponse {
            reason: SmolStr::new_static("bad"),
        },
    ];

    let mut keys = AHashSet::with_capacity(errors.len());
    for error in &errors {
        let key = error.i18n_key();
        assert!(key.starts_with("error.local_ai."), "unexpected key `{key}`");
        assert!(keys.insert(key), "duplicate i18n key `{key}`");
        assert!(!error.to_string().is_empty());
    }
}

proptest! {
    #[test]
    fn proptest_split_text_chunks_losslessly_reconstructs_input(
        input in ".*",
        max_bytes in 0usize..256,
    ) {
        let chunks = split_text_chunks(&input, max_bytes);
        if input.is_empty() {
            prop_assert!(chunks.is_empty());
        } else {
            let reconstructed: String = chunks
                .iter()
                .flat_map(|chunk| [chunk.text, chunk.separator])
                .collect();
            prop_assert_eq!(reconstructed, input);
        }
    }

    #[test]
    fn proptest_sanitize_input_removes_all_hy_marker_prefixes(
        prefix in "[a-zA-Z0-9 ]{0,16}",
        body in "[a-zA-Z0-9_]{0,24}",
        suffix in "[a-zA-Z0-9 ]{0,16}",
        include_close in any::<bool>(),
    ) {
        let raw = if include_close {
            format!("{prefix}<｜hy_{body}｜>{suffix}")
        } else {
            format!("{prefix}<｜hy_{body}{suffix}")
        };
        let sanitized = sanitize_input(&raw);
        prop_assert!(!sanitized.contains("<｜hy_"));
    }

    #[test]
    fn proptest_stop_detector_streaming_matches_earliest_occurrence(
        prefix in "[a-z0-9]{0,24}",
        suffix in "[a-z0-9]{0,24}",
        has_stop in any::<bool>(),
        chunk_sizes in proptest::collection::vec(1usize..=5, 1..20),
    ) {
        let full = if has_stop {
            format!("{prefix}<STOP>{suffix}")
        } else {
            format!("{prefix}{suffix}")
        };
        let mut detector = StopDetector::new(["<STOP>", "<END>"]);
        let mut out = Vec::new();
        let bytes = full.as_bytes();
        let mut offset = 0usize;
        let mut size_idx = 0usize;
        let mut stopped = false;

        while offset < bytes.len() {
            let step_len = chunk_sizes[size_idx % chunk_sizes.len()];
            size_idx += 1;
            let end = (offset + step_len).min(bytes.len());
            if detector.push_bytes(&bytes[offset..end], &mut out) {
                stopped = true;
                break;
            }
            offset = end;
        }
        if !stopped {
            detector.finish_bytes(&mut out);
        }

        if has_stop {
            prop_assert!(stopped);
            prop_assert_eq!(out, prefix.as_bytes());
        } else {
            prop_assert!(!stopped);
            prop_assert_eq!(out, full.as_bytes());
        }
    }
}
