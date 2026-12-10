use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub fn partial_path(destination: &Path) -> Option<PathBuf> {
    let file_name = destination.file_name()?;
    let mut partial_name = OsString::with_capacity(file_name.len() + 5);
    partial_name.push(file_name);
    partial_name.push(".part");
    Some(destination.with_file_name(partial_name))
}
