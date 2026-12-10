use std::path::PathBuf;

const APP_DIR_NAME: &str = "kytrix";

pub(crate) fn resolve_app_dir(base: Option<PathBuf>, leaf: &str) -> PathBuf {
    base.unwrap_or_else(|| PathBuf::from(".")).join(leaf)
}

pub fn config_dir() -> PathBuf {
    resolve_app_dir(dirs::config_dir(), APP_DIR_NAME)
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

pub fn workspaces_file() -> PathBuf {
    config_dir().join("workspaces.json")
}

pub fn default_models_dir() -> PathBuf {
    resolve_app_dir(dirs::data_local_dir(), APP_DIR_NAME).join("models")
}

pub fn cache_dir() -> PathBuf {
    resolve_app_dir(dirs::cache_dir(), APP_DIR_NAME)
}
