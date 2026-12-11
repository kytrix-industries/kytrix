use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Sender},
};

use ahash::AHashSet;
use config::{AppConfig, DownloadSite};
use data_core::{DownloadFailure, DownloadId, DownloadRequest, DownloadStatus, DownloadTask};
use i18n::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, SegmentedControl, SegmentedOption},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar},
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    theme::{ControlSize, TextRole},
};

use super::{
    ActionQueue, AsyncResult, DropdownTriggerSpec, FocusRegistry, FocusedField, SettingsAction,
    SettingsContext, SettingsEvent, TextFieldSpec, mount_dropdown_list, mount_dropdown_trigger,
    mount_section_card, mount_setting_row, mount_text_field, push_action,
};
use crate::app::ai_runtime::{AiModelRuntimeState, SwappableLocalTranslator};
#[cfg(not(ai_translation))]
use crate::app::services::ROUTE_MODEL_DOWNLOAD;

#[derive(Clone, Debug)]
pub enum AiAction {
    EditModelDir(SmolStr),
    CommitModelDir,
    ResetModelDir,
    SetDownloadSite(DownloadSite),
    ToggleModelDropdown,
    SelectActiveModel(Option<SmolStr>),
    StartDownload(SmolStr),
    PauseDownload(DownloadId),
    ResumeDownload(DownloadId),
    DeleteModel(SmolStr),
}

#[derive(Default)]
pub(super) struct AiModelsState {
    pub dir_draft: Option<SmolStr>,
    pub model_dropdown_open: bool,
    pub deleting: AHashSet<SmolStr>,
    pub status_error: Option<SmolStr>,
}

#[derive(Clone, Copy, Debug)]
struct CatalogEntry {
    id: &'static str,
    display_name: &'static str,
    filename: &'static str,
    size_bytes: u64,
    #[cfg(not(ai_translation))]
    hugging_face_url: &'static str,
    #[cfg(not(ai_translation))]
    model_scope_url: &'static str,
}

#[cfg(not(ai_translation))]
const FALLBACK_MODEL_MAX_BYTES: usize = 16 * 1024 * 1024 * 1024;

#[cfg(not(ai_translation))]
const FALLBACK_MODELS: [CatalogEntry; 8] = [
    CatalogEntry {
        id: "hy_mt2_1_8b_q4_k_m",
        display_name: "HY-MT2-1.8B-Q4_K_M",
        filename: "HY-MT2-1.8B-Q4_K_M.gguf",
        size_bytes: 1_133_080_448,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q4_K_M.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_q6_k",
        display_name: "HY-MT2-1.8B-Q6_K",
        filename: "HY-MT2-1.8B-Q6_K.gguf",
        size_bytes: 1_474_785_120,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q6_K.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_q8_0",
        display_name: "HY-MT2-1.8B-Q8_0",
        filename: "HY-MT2-1.8B-Q8_0.gguf",
        size_bytes: 1_908_528_192,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q8_0.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_2bit",
        display_name: "HY-MT2-1.8B-2Bit",
        filename: "HY-MT2-1.8B-2Bit.gguf",
        size_bytes: 600_534_880,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-2Bit-GGUF/resolve/main/Hy-MT2-1.8B-2Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/master/Hy-MT2-1.8B-2Bit.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_1_25bit",
        display_name: "HY-MT2-1.8B-1.25Bit",
        filename: "HY-MT2-1.8B-1.25Bit.gguf",
        size_bytes: 461_860_800,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-1.25Bit-GGUF/resolve/main/Hy-MT2-1.8B-1.25Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-1.25bit-GGUF/resolve/master/Hy-MT2-1.8B-1.25Bit.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_7b_q4_k_m",
        display_name: "HY-MT2-7B-Q4_K_M",
        filename: "HY-MT2-7B-Q4_K_M.gguf",
        size_bytes: 4_624_648_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q4_K_M.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_7b_q6_k",
        display_name: "HY-MT2-7B-Q6_K",
        filename: "HY-MT2-7B-Q6_K.gguf",
        size_bytes: 6_164_482_720,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q6_K.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_7b_q8_0",
        display_name: "HY-MT2-7B-Q8_0",
        filename: "HY-MT2-7B-Q8_0.gguf",
        size_bytes: 7_981_928_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q8_0.gguf",
    },
];

fn catalog_entries() -> Vec<CatalogEntry> {
    #[cfg(ai_translation)]
    {
        local_ai::all_models()
            .iter()
            .map(|spec| CatalogEntry {
                id: spec.id,
                display_name: spec.display_name,
                filename: spec.filename,
                size_bytes: spec.size_bytes,
            })
            .collect()
    }
    #[cfg(not(ai_translation))]
    {
        FALLBACK_MODELS.to_vec()
    }
}

fn find_catalog_entry(id: &str) -> Option<CatalogEntry> {
    catalog_entries().into_iter().find(|entry| entry.id == id)
}

fn effective_models_dir(cfg: &AppConfig) -> PathBuf {
    cfg.translation
        .model_directory
        .clone()
        .unwrap_or_else(config::default_models_dir)
}

fn entry_path(dir: &Path, entry: &CatalogEntry) -> PathBuf {
    #[cfg(ai_translation)]
    {
        if let Some(spec) = local_ai::model_by_id(entry.id) {
            return local_ai::model_path(dir, spec);
        }
    }
    dir.join(entry.filename)
}

fn is_entry_installed(dir: &Path, entry: &CatalogEntry) -> bool {
    #[cfg(ai_translation)]
    {
        if let Some(spec) = local_ai::model_by_id(entry.id) {
            return local_ai::is_model_installed(dir, spec);
        }
    }
    let Ok(meta) = fs::metadata(dir.join(entry.filename)) else {
        return false;
    };
    meta.is_file() && meta.len() == entry.size_bytes
}

fn build_download_request(
    entry: &CatalogEntry,
    site: DownloadSite,
    dir: &Path,
) -> Result<DownloadRequest, SmolStr> {
    #[cfg(ai_translation)]
    {
        let spec = local_ai::model_by_id(entry.id)
            .ok_or_else(|| SmolStr::new_static("unknown model id"))?;
        local_ai::download_request_for(spec, site, dir).map_err(|err| SmolStr::new(err.to_string()))
    }
    #[cfg(not(ai_translation))]
    {
        let raw_url = match site {
            DownloadSite::HuggingFace => entry.hugging_face_url,
            DownloadSite::ModelScope => entry.model_scope_url,
        };
        let url = url::Url::parse(raw_url).map_err(|err| SmolStr::new(err.to_string()))?;
        Ok(DownloadRequest {
            id: DownloadId::new_v4(),
            url,
            destination: dir.join(entry.filename),
            route_key: SmolStr::new_static(ROUTE_MODEL_DOWNLOAD),
            expected_size: Some(entry.size_bytes),
            expected_sha256: None,
            max_bytes: FALLBACK_MODEL_MAX_BYTES,
        })
    }
}

pub fn format_model_size(bytes: u64) -> SmolStr {
    const GIB: f64 = 1_073_741_824.0;
    const MIB: f64 = 1_048_576.0;
    if bytes >= 1_073_741_824 {
        format_smolstr!("{:.2} GB", bytes as f64 / GIB)
    } else {
        format_smolstr!("{:.0} MB", bytes as f64 / MIB)
    }
}

fn format_download_failure(failure: DownloadFailure, tr: &i18n::Translate) -> SmolStr {
    let reason = match failure {
        DownloadFailure::InvalidDestination => {
            tr.text("settings_ui.ai.download_failed_destination")
        }
        DownloadFailure::Proxy => tr.text("settings_ui.ai.download_failed_route"),
        DownloadFailure::Network => tr.text("settings_ui.ai.download_failed_transport"),
        DownloadFailure::HttpStatus(code) => tr.format(
            "settings_ui.ai.download_failed_status",
            &[("status", &code)],
        ),
        DownloadFailure::Redirect => tr.text("settings_ui.ai.download_failed_redirect"),
        DownloadFailure::RangeRejected => tr.text("settings_ui.ai.download_failed_range"),
        DownloadFailure::TooLarge => tr.text("settings_ui.ai.download_failed_too_large"),
        DownloadFailure::SizeMismatch | DownloadFailure::ChecksumMismatch => {
            tr.text("settings_ui.ai.download_failed_task")
        }
        DownloadFailure::Io => tr.text("settings_ui.ai.download_failed_io"),
        DownloadFailure::Cancelled => tr.text("settings_ui.ai.download_failed_cancelled"),
        DownloadFailure::DuplicateId => tr.text("settings_ui.ai.download_failed_task"),
    };
    tr.format("settings_ui.ai.download_failed", &[("reason", &reason)])
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub(super) fn apply_action(
    action: AiAction,
    state: &mut AiModelsState,
    ctx: &SettingsContext<'_>,
    async_tx: &Sender<AsyncResult>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    let cfg = ctx.services.config.current();
    match action {
        AiAction::EditModelDir(value) => {
            state.dir_draft = Some(value);
            state.status_error = None;
            Ok(())
        }
        AiAction::CommitModelDir => {
            let Some(raw) = state.dir_draft.take() else {
                return Ok(());
            };
            let trimmed = raw.trim();
            let default_dir = config::default_models_dir();
            let next_opt = if trimmed.is_empty() || Path::new(trimmed) == default_dir.as_path() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            };
            let next_dir = next_opt.clone().unwrap_or(default_dir);
            let still_installed = cfg
                .translation
                .selected_model_id
                .as_deref()
                .and_then(find_catalog_entry)
                .is_some_and(|entry| is_entry_installed(&next_dir, &entry));
            let cleared_active = cfg.translation.selected_model_id.is_some() && !still_installed;
            ctx.services
                .config
                .update(|c| {
                    c.translation.model_directory = next_opt;
                    if cleared_active {
                        c.translation.selected_model_id = None;
                    }
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            if cleared_active {
                let translator = Arc::clone(&ctx.services.ai_translator);
                ctx.services.runtime.spawn(async move {
                    let _ = translator.unload_with_timeout().await;
                });
            }
            state.model_dropdown_open = false;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        AiAction::ResetModelDir => {
            state.dir_draft = None;
            ctx.services
                .config
                .update(|c| {
                    c.translation.model_directory = None;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        AiAction::SetDownloadSite(site) => {
            ctx.services
                .config
                .update(|c| {
                    c.translation.download_site = site;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        AiAction::ToggleModelDropdown => {
            state.model_dropdown_open = !state.model_dropdown_open;
            Ok(())
        }
        AiAction::SelectActiveModel(selection) => {
            state.model_dropdown_open = false;
            state.status_error = None;
            let dir = effective_models_dir(&cfg);
            let load_target = match &selection {
                Some(id) => {
                    let Some(entry) = find_catalog_entry(id.as_str()) else {
                        return Ok(());
                    };
                    if !is_entry_installed(&dir, &entry) {
                        return Ok(());
                    }
                    Some((id.clone(), entry_path(&dir, &entry)))
                }
                None => None,
            };
            ctx.services
                .config
                .update(|c| {
                    c.translation.selected_model_id = selection;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);

            let translator = Arc::clone(&ctx.services.ai_translator);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let res = match load_target {
                    Some((id, path)) => translator.load_model(id, path).await,
                    None => translator.unload_with_timeout().await,
                };
                let _ = tx.send(AsyncResult::ModelLoadFinished {
                    error: res.err().map(|e| SmolStr::new(e.to_string())),
                });
            });
            Ok(())
        }
        AiAction::StartDownload(model_id) => {
            let Some(entry) = find_catalog_entry(model_id.as_str()) else {
                return Ok(());
            };
            state.status_error = None;
            let dir = effective_models_dir(&cfg);
            let dest = entry_path(&dir, &entry);
            let existing_failed = ctx
                .downloads
                .iter()
                .find(|t| t.destination == dest && matches!(t.status, DownloadStatus::Failed(_)))
                .map(|t| t.id);
            let req = match build_download_request(&entry, cfg.translation.download_site, &dir) {
                Ok(r) => r,
                Err(err) => {
                    state.status_error = Some(err);
                    return Ok(());
                }
            };
            let downloads = Arc::clone(&ctx.services.downloads);
            let runtime = ctx.services.runtime.clone();
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                if let Some(old_id) = existing_failed {
                    downloads.delete(old_id).await;
                }
                let mkdir_dir = dir;
                let mkdir_res = runtime
                    .spawn_blocking(move || fs::create_dir_all(mkdir_dir))
                    .await;
                let outcome: Result<(), SmolStr> = match mkdir_res {
                    Ok(Ok(())) => downloads
                        .enqueue(req)
                        .await
                        .map_err(|err| SmolStr::new(err.to_string())),
                    Ok(Err(err)) => Err(SmolStr::new(err.to_string())),
                    Err(err) => Err(SmolStr::new(err.to_string())),
                };
                let _ = tx.send(AsyncResult::ModelDownloadEnqueued {
                    error: outcome.err(),
                });
            });
            Ok(())
        }
        AiAction::PauseDownload(id) => {
            let downloads = Arc::clone(&ctx.services.downloads);
            ctx.services.runtime.spawn(async move {
                downloads.pause(id).await;
            });
            Ok(())
        }
        AiAction::ResumeDownload(id) => {
            let downloads = Arc::clone(&ctx.services.downloads);
            ctx.services.runtime.spawn(async move {
                downloads.resume(id).await;
            });
            Ok(())
        }
        AiAction::DeleteModel(model_id) => {
            if state.deleting.contains(&model_id) {
                return Ok(());
            }
            let Some(entry) = find_catalog_entry(model_id.as_str()) else {
                return Ok(());
            };
            state.status_error = None;
            state.deleting.insert(model_id.clone());

            let dir = effective_models_dir(&cfg);
            let dest = entry_path(&dir, &entry);
            let part = download::partial_path(&dest);
            let active_task_id = ctx
                .downloads
                .iter()
                .find(|t| t.destination == dest)
                .map(|t| t.id);

            let was_selected =
                cfg.translation.selected_model_id.as_deref() == Some(model_id.as_str());
            let was_loaded =
                ctx.services.ai_translator.loaded_model_id().as_deref() == Some(model_id.as_str());

            if was_selected {
                ctx.services
                    .config
                    .update(|c| {
                        c.translation.selected_model_id = None;
                        Ok(())
                    })
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                events.push(SettingsEvent::ConfigChanged);
            }

            let translator = Arc::clone(&ctx.services.ai_translator);
            let downloads = Arc::clone(&ctx.services.downloads);
            let runtime = ctx.services.runtime.clone();
            let tx = async_tx.clone();
            let needs_unload = was_selected || was_loaded;
            ctx.services.runtime.spawn(async move {
                if needs_unload && let Err(err) = translator.unload_with_timeout().await {
                    let _ = tx.send(AsyncResult::ModelDeleted {
                        model_id,
                        error: Some(SmolStr::new(err.to_string())),
                    });
                    return;
                }
                if let Some(task_id) = active_task_id {
                    downloads.delete(task_id).await;
                }
                let remove_res = runtime
                    .spawn_blocking(move || -> io::Result<()> {
                        remove_file_if_exists(&dest)?;
                        if let Some(part_path) = part {
                            remove_file_if_exists(&part_path)?;
                        }
                        Ok(())
                    })
                    .await;
                let error = match remove_res {
                    Ok(Ok(())) => None,
                    Ok(Err(err)) => Some(SmolStr::new(err.to_string())),
                    Err(err) => Some(SmolStr::new(err.to_string())),
                };
                let _ = tx.send(AsyncResult::ModelDeleted { model_id, error });
            });
            Ok(())
        }
    }
}

pub(super) fn mount_ai_models(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    state: &AiModelsState,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let supported = SwappableLocalTranslator::is_build_supported();
    if !supported {
        AlertBanner::new(
            tr.text("prediction_selector.translate_tooltip_unavailable"),
            AlertTone::Info,
        )
        .mount(ui, parent);
    }

    if let Some(err) = &state.status_error {
        AlertBanner::new(err.clone(), AlertTone::Danger).mount(ui, parent);
    }

    let dir = effective_models_dir(cfg);
    let dir_display = state
        .dir_draft
        .clone()
        .unwrap_or_else(|| SmolStr::new(dir.to_string_lossy().as_ref()));
    let entries = catalog_entries();
    let installed_entries: Vec<CatalogEntry> = entries
        .iter()
        .copied()
        .filter(|entry| is_entry_installed(&dir, entry))
        .collect();

    let cfg_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.ai.translation.title")),
        None,
    );

    let dir_header = ui.mount_box(
        cfg_card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        dir_header,
        tr.text("settings_ui.ai.model_directory"),
        TextRole::Label,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    ui.mount_text(
        dir_header,
        tr.text("settings_ui.ai.model_directory_description"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );

    let dir_row = ui.mount_box(
        cfg_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    let dir_input_wrap = ui.mount_box(
        dir_row,
        LayoutStyle::default().row().flex_grow(1.0),
        VisualStyle::default(),
    );
    mount_text_field(
        ui,
        dir_input_wrap,
        TextFieldSpec {
            field: FocusedField::ModelDir,
            value: dir_display,
            placeholder: SmolStr::new(config::default_models_dir().to_string_lossy().as_ref()),
            leading_icon: None,
            width: None,
            invalid: false,
        },
        focus,
        actions,
        |val| SettingsAction::Ai(AiAction::EditModelDir(val)),
        Some(Box::new(|_| SettingsAction::Ai(AiAction::CommitModelDir))),
    );
    let commit_actions = actions.clone();
    Button::new(tr.text("common.confirm"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .disabled(state.dir_draft.is_none())
        .mount_with(ui, dir_row, move || {
            push_action(
                &commit_actions,
                SettingsAction::Ai(AiAction::CommitModelDir),
            );
        });
    let reset_label = match tr.locale() {
        Locale::En => SmolStr::new_static("Default"),
        Locale::ZhCn => SmolStr::new_static("默认"),
    };
    let reset_actions = actions.clone();
    Button::new(reset_label)
        .tone(ButtonTone::Secondary)
        .size(ControlSize::Sm)
        .disabled(cfg.translation.model_directory.is_none() && state.dir_draft.is_none())
        .mount_with(ui, dir_row, move || {
            push_action(&reset_actions, SettingsAction::Ai(AiAction::ResetModelDir));
        });

    Separator::horizontal().mount(ui, cfg_card);

    let site_slot = mount_setting_row(
        ui,
        cfg_card,
        tr.text("settings_ui.ai.download_site"),
        Some(tr.text("settings_ui.ai.download_site_description")),
    );
    let site_selected = match cfg.translation.download_site {
        DownloadSite::HuggingFace => 0,
        DownloadSite::ModelScope => 1,
    };
    let site_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new(
                "huggingface",
                tr.text("settings_ui.ai.download_site_huggingface"),
            ),
            SegmentedOption::new(
                "modelscope",
                tr.text("settings_ui.ai.download_site_modelscope"),
            ),
        ],
        site_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, site_slot, move |idx| {
        let next = if idx == 0 {
            DownloadSite::HuggingFace
        } else {
            DownloadSite::ModelScope
        };
        push_action(
            &site_actions,
            SettingsAction::Ai(AiAction::SetDownloadSite(next)),
        );
    });

    Separator::horizontal().mount(ui, cfg_card);

    let active_slot = mount_setting_row(
        ui,
        cfg_card,
        tr.text("settings_ui.ai.model_in_use"),
        Some(tr.text("settings_ui.ai.model_in_use_description")),
    );
    mount_runtime_badge(ui, active_slot, ctx.ai_state, tr.locale());

    let selected_id = cfg.translation.selected_model_id.as_deref();
    let active_label = selected_id
        .and_then(|id| installed_entries.iter().find(|e| e.id == id))
        .map(|entry| SmolStr::new_static(entry.display_name))
        .unwrap_or_else(|| {
            if installed_entries.is_empty() {
                tr.text("settings_ui.ai.no_downloaded_models")
            } else {
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Disabled"),
                    Locale::ZhCn => SmolStr::new_static("未启用"),
                }
            }
        });
    mount_dropdown_trigger(
        ui,
        active_slot,
        DropdownTriggerSpec {
            label: active_label,
            width: px(200.0),
            open: state.model_dropdown_open,
            disabled: installed_entries.is_empty() || !supported,
            on_toggle: SettingsAction::Ai(AiAction::ToggleModelDropdown),
        },
        actions,
    );

    if state.model_dropdown_open && !installed_entries.is_empty() {
        let mut options: Vec<(SmolStr, Option<SmolStr>, bool, SettingsAction)> =
            Vec::with_capacity(installed_entries.len() + 1);
        let none_label = match tr.locale() {
            Locale::En => SmolStr::new_static("Disabled"),
            Locale::ZhCn => SmolStr::new_static("未启用"),
        };
        options.push((
            none_label,
            None,
            selected_id.is_none(),
            SettingsAction::Ai(AiAction::SelectActiveModel(None)),
        ));
        for entry in &installed_entries {
            options.push((
                SmolStr::new_static(entry.display_name),
                Some(format_model_size(entry.size_bytes)),
                selected_id == Some(entry.id),
                SettingsAction::Ai(AiAction::SelectActiveModel(Some(SmolStr::new_static(
                    entry.id,
                )))),
            ));
        }
        mount_dropdown_list(ui, cfg_card, &options, actions);
    }

    let table_card = mount_section_card(ui, parent, Some(tr.text("settings_ui.ai.models")), None);

    let hdr = ui.mount_box(
        table_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(6.0), px(2.0)))
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        hdr,
        tr.text("settings_ui.ai.model_name"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().flex_grow(1.0),
    );
    ui.mount_text(
        hdr,
        tr.text("settings_ui.ai.size"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(68.0)),
    );
    ui.mount_text(
        hdr,
        tr.text("settings_ui.ai.status"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(160.0)),
    );
    ui.mount_box(
        hdr,
        LayoutStyle::default().width(px(124.0)),
        VisualStyle::default(),
    );

    for entry in &entries {
        Separator::horizontal().mount(ui, table_card);
        let dest = entry_path(&dir, entry);
        let task = ctx.downloads.iter().find(|t| t.destination == dest);
        let installed = is_entry_installed(&dir, entry);
        let has_partial = download::partial_path(&dest).is_some_and(|p| p.exists());
        let is_deleting = state.deleting.contains(entry.id);
        let is_selected = selected_id == Some(entry.id);

        mount_model_row(
            ui,
            table_card,
            ModelRowView {
                entry,
                task,
                installed,
                has_partial,
                is_deleting,
                is_selected,
                supported,
            },
            ctx,
            actions,
        );
    }
}

fn mount_runtime_badge(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    ai_state: &AiModelRuntimeState,
    locale: Locale,
) {
    match ai_state {
        AiModelRuntimeState::Unloaded => {}
        AiModelRuntimeState::Loading(_) => {
            let text = match locale {
                Locale::En => SmolStr::new_static("Loading"),
                Locale::ZhCn => SmolStr::new_static("加载中"),
            };
            Badge::new(text).tone(BadgeTone::Info).mount(ui, parent);
        }
        AiModelRuntimeState::Loaded(_) => {
            let text = match locale {
                Locale::En => SmolStr::new_static("Loaded"),
                Locale::ZhCn => SmolStr::new_static("已加载"),
            };
            Badge::new(text).tone(BadgeTone::Up).mount(ui, parent);
        }
        AiModelRuntimeState::Failed { .. } => {
            let text = match locale {
                Locale::En => SmolStr::new_static("Load failed"),
                Locale::ZhCn => SmolStr::new_static("加载失败"),
            };
            Badge::new(text).tone(BadgeTone::Danger).mount(ui, parent);
        }
    }
}

struct ModelRowView<'a> {
    entry: &'a CatalogEntry,
    task: Option<&'a DownloadTask>,
    installed: bool,
    has_partial: bool,
    is_deleting: bool,
    is_selected: bool,
    supported: bool,
}

fn mount_model_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    row_view: ModelRowView<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let ModelRowView {
        entry,
        task,
        installed,
        has_partial,
        is_deleting,
        is_selected,
        supported,
    } = row_view;
    let tr = ctx.tr;
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(6.0), px(4.0)))
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );

    let name_col = ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .align_center()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        name_col,
        SmolStr::new_static(entry.display_name),
        TextRole::Body,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    if is_selected {
        let active_tag = match tr.locale() {
            Locale::En => SmolStr::new_static("Active"),
            Locale::ZhCn => SmolStr::new_static("使用中"),
        };
        Badge::new(active_tag)
            .tone(BadgeTone::Accent)
            .mount(ui, name_col);
    }

    ui.mount_text(
        row,
        format_model_size(entry.size_bytes),
        TextRole::Numeric,
        ui.theme.palette.text_secondary,
        LayoutStyle::default().width(px(68.0)).flex_shrink(0.0),
    );

    let status_col = ui.mount_box(
        row,
        LayoutStyle::default()
            .column()
            .width(px(160.0))
            .flex_shrink(0.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );

    let btn_col = ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width(px(124.0))
            .flex_shrink(0.0)
            .justify_end()
            .align_center()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );

    if is_deleting {
        Badge::new(tr.text("settings_ui.ai.deleting"))
            .tone(BadgeTone::Warning)
            .mount(ui, status_col);
        return;
    }

    if let Some(t) = task
        && !matches!(t.status, DownloadStatus::Completed)
    {
        let total = t.total_bytes.unwrap_or(entry.size_bytes).max(1);
        let pct = ((t.downloaded_bytes.saturating_mul(100)) / total).min(100) as u8;
        let frac = (t.downloaded_bytes as f32 / total as f32).clamp(0.0, 1.0);
        match t.status {
            DownloadStatus::Downloading => {
                let speed = format_smolstr!("{:.1} MB/s", t.mb_per_second);
                let label = tr.format(
                    "settings_ui.ai.downloading_progress",
                    &[("speed", &speed), ("percent", &pct)],
                );
                ui.mount_text(
                    status_col,
                    label,
                    TextRole::Micro,
                    ui.theme.palette.info,
                    LayoutStyle::default(),
                );
                ProgressBar::new(frac)
                    .height(px(3.0))
                    .tone(BadgeTone::Info)
                    .mount(ui, status_col);

                let task_id = t.id;
                let pause_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.pause"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &pause_actions,
                            SettingsAction::Ai(AiAction::PauseDownload(task_id)),
                        );
                    });

                let del_id = SmolStr::new_static(entry.id);
                let del_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.delete"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &del_actions,
                            SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                        );
                    });
            }
            DownloadStatus::Pausing => {
                Badge::new(tr.text("settings_ui.ai.pausing"))
                    .tone(BadgeTone::Warning)
                    .mount(ui, status_col);
            }
            DownloadStatus::Paused => {
                let label = tr.format("settings_ui.ai.paused_progress", &[("percent", &pct)]);
                ui.mount_text(
                    status_col,
                    label,
                    TextRole::Micro,
                    ui.theme.palette.warning,
                    LayoutStyle::default(),
                );
                ProgressBar::new(frac)
                    .height(px(3.0))
                    .tone(BadgeTone::Warning)
                    .mount(ui, status_col);

                let task_id = t.id;
                let resume_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.resume"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &resume_actions,
                            SettingsAction::Ai(AiAction::ResumeDownload(task_id)),
                        );
                    });

                let del_id = SmolStr::new_static(entry.id);
                let del_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.delete"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &del_actions,
                            SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                        );
                    });
            }
            DownloadStatus::Deleting => {
                Badge::new(tr.text("settings_ui.ai.deleting"))
                    .tone(BadgeTone::Warning)
                    .mount(ui, status_col);
            }
            DownloadStatus::Failed(failure) => {
                ui.mount_text(
                    status_col,
                    format_download_failure(failure, tr),
                    TextRole::Micro,
                    ui.theme.palette.danger,
                    LayoutStyle::default(),
                );
                let retry_id = SmolStr::new_static(entry.id);
                let retry_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.retry"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &retry_actions,
                            SettingsAction::Ai(AiAction::StartDownload(retry_id.clone())),
                        );
                    });

                let del_id = SmolStr::new_static(entry.id);
                let del_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.delete"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &del_actions,
                            SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                        );
                    });
            }
            DownloadStatus::Completed => {}
        }
        return;
    }

    if installed {
        let (badge_text, tone) = match ctx.ai_state {
            AiModelRuntimeState::Loaded(id) if id == entry.id => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Loaded"),
                    Locale::ZhCn => SmolStr::new_static("已加载"),
                },
                BadgeTone::Up,
            ),
            AiModelRuntimeState::Loading(id) if id == entry.id => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Loading"),
                    Locale::ZhCn => SmolStr::new_static("加载中"),
                },
                BadgeTone::Info,
            ),
            AiModelRuntimeState::Failed { model_id, .. } if model_id == entry.id => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Load failed"),
                    Locale::ZhCn => SmolStr::new_static("加载失败"),
                },
                BadgeTone::Danger,
            ),
            _ => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Installed"),
                    Locale::ZhCn => SmolStr::new_static("已下载"),
                },
                BadgeTone::Up,
            ),
        };
        Badge::new(badge_text).tone(tone).mount(ui, status_col);

        if !is_selected && supported {
            let use_label = match tr.locale() {
                Locale::En => SmolStr::new_static("Use"),
                Locale::ZhCn => SmolStr::new_static("使用"),
            };
            let use_id = SmolStr::new_static(entry.id);
            let use_actions = actions.clone();
            Button::new(use_label)
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ui, btn_col, move || {
                    push_action(
                        &use_actions,
                        SettingsAction::Ai(AiAction::SelectActiveModel(Some(use_id.clone()))),
                    );
                });
        }

        let del_id = SmolStr::new_static(entry.id);
        let del_actions = actions.clone();
        Button::new(tr.text("settings_ui.ai.delete"))
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Trash)
            .mount_with(ui, btn_col, move || {
                push_action(
                    &del_actions,
                    SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                );
            });
    } else {
        let status_label = if has_partial {
            match tr.locale() {
                Locale::En => SmolStr::new_static("Partial download"),
                Locale::ZhCn => SmolStr::new_static("部分已下载"),
            }
        } else {
            match tr.locale() {
                Locale::En => SmolStr::new_static("Not downloaded"),
                Locale::ZhCn => SmolStr::new_static("未下载"),
            }
        };
        ui.mount_text(
            status_col,
            status_label,
            TextRole::Micro,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let dl_id = SmolStr::new_static(entry.id);
        let dl_actions = actions.clone();
        Button::new(tr.text("settings_ui.ai.download"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .disabled(!supported)
            .mount_with(ui, btn_col, move || {
                push_action(
                    &dl_actions,
                    SettingsAction::Ai(AiAction::StartDownload(dl_id.clone())),
                );
            });

        if has_partial {
            let del_id = SmolStr::new_static(entry.id);
            let del_actions = actions.clone();
            Button::new(tr.text("settings_ui.ai.delete"))
                .tone(ButtonTone::Danger)
                .size(ControlSize::Xs)
                .mount_with(ui, btn_col, move || {
                    push_action(
                        &del_actions,
                        SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                    );
                });
        }
    }
}
