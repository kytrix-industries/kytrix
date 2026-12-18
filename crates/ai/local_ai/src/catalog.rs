use std::{
    fs,
    path::{Path, PathBuf},
};

use data_core::download::{DownloadId, DownloadRequest};
use smol_str::{SmolStr, format_smolstr};
use url::Url;

use crate::error::LocalAiError;

pub type ModelDownloadSite = config::schema::DownloadSite;

pub const MODEL_DOWNLOAD_MAX_BYTES: usize = 16 * 1024 * 1024 * 1024;
pub const MODEL_DOWNLOAD_ROUTE_KEY: &str = "model_download";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub filename: &'static str,
    pub size_bytes: u64,
    pub hugging_face_url: &'static str,
    pub model_scope_url: &'static str,
}

impl ModelSpec {
    pub const fn download_url(&self, site: ModelDownloadSite) -> &'static str {
        match site {
            ModelDownloadSite::HuggingFace => self.hugging_face_url,
            ModelDownloadSite::ModelScope => self.model_scope_url,
        }
    }
}

pub const HY_MT2_MODELS: [ModelSpec; 8] = [
    ModelSpec {
        id: "hy_mt2_1_8b_q4_k_m",
        display_name: "HY-MT2-1.8B-Q4_K_M",
        filename: "HY-MT2-1.8B-Q4_K_M.gguf",
        size_bytes: 1_133_080_448,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q4_K_M.gguf",
    },
    ModelSpec {
        id: "hy_mt2_1_8b_q6_k",
        display_name: "HY-MT2-1.8B-Q6_K",
        filename: "HY-MT2-1.8B-Q6_K.gguf",
        size_bytes: 1_474_785_120,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q6_K.gguf",
    },
    ModelSpec {
        id: "hy_mt2_1_8b_q8_0",
        display_name: "HY-MT2-1.8B-Q8_0",
        filename: "HY-MT2-1.8B-Q8_0.gguf",
        size_bytes: 1_908_528_192,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q8_0.gguf",
    },
    ModelSpec {
        id: "hy_mt2_1_8b_2bit",
        display_name: "HY-MT2-1.8B-2Bit",
        filename: "HY-MT2-1.8B-2Bit.gguf",
        size_bytes: 600_534_880,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-2Bit-GGUF/resolve/main/Hy-MT2-1.8B-2Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/master/Hy-MT2-1.8B-2Bit.gguf",
    },
    ModelSpec {
        id: "hy_mt2_1_8b_1_25bit",
        display_name: "HY-MT2-1.8B-1.25Bit",
        filename: "HY-MT2-1.8B-1.25Bit.gguf",
        size_bytes: 461_860_800,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-1.25Bit-GGUF/resolve/main/Hy-MT2-1.8B-1.25Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-1.25bit-GGUF/resolve/master/Hy-MT2-1.8B-1.25Bit.gguf",
    },
    ModelSpec {
        id: "hy_mt2_7b_q4_k_m",
        display_name: "HY-MT2-7B-Q4_K_M",
        filename: "HY-MT2-7B-Q4_K_M.gguf",
        size_bytes: 4_624_648_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q4_K_M.gguf",
    },
    ModelSpec {
        id: "hy_mt2_7b_q6_k",
        display_name: "HY-MT2-7B-Q6_K",
        filename: "HY-MT2-7B-Q6_K.gguf",
        size_bytes: 6_164_482_720,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q6_K.gguf",
    },
    ModelSpec {
        id: "hy_mt2_7b_q8_0",
        display_name: "HY-MT2-7B-Q8_0",
        filename: "HY-MT2-7B-Q8_0.gguf",
        size_bytes: 7_981_928_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q8_0.gguf",
    },
];

pub fn all_models() -> &'static [ModelSpec] {
    &HY_MT2_MODELS
}

pub fn model_by_id(id: &str) -> Option<&'static ModelSpec> {
    HY_MT2_MODELS.iter().find(|spec| spec.id == id)
}

pub fn default_models_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kytrix")
        .join("models")
}

pub fn model_path(dir: &Path, spec: &ModelSpec) -> PathBuf {
    dir.join(spec.filename)
}

pub fn download_request_for(
    spec: &ModelSpec,
    site: ModelDownloadSite,
    dir: &Path,
) -> Result<DownloadRequest, LocalAiError> {
    let raw_url = spec.download_url(site);
    let url = Url::parse(raw_url).map_err(|error| LocalAiError::InvalidDownloadUrl {
        url: SmolStr::new(raw_url),
        reason: format_smolstr!("{error}"),
    })?;
    Ok(DownloadRequest {
        id: DownloadId::new_v4(),
        url,
        destination: model_path(dir, spec),
        route_key: SmolStr::new_static(MODEL_DOWNLOAD_ROUTE_KEY),
        expected_size: Some(spec.size_bytes),
        expected_sha256: None,
        max_bytes: MODEL_DOWNLOAD_MAX_BYTES,
    })
}

pub fn is_model_installed(dir: &Path, spec: &ModelSpec) -> bool {
    let Ok(metadata) = fs::metadata(model_path(dir, spec)) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if spec.size_bytes > 0 {
        metadata.len() == spec.size_bytes
    } else {
        metadata.len() > 0
    }
}
