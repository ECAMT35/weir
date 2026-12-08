//! `Weir` 面向 `river-classic` 的纯 Rust Wayland 状态栏库。

pub mod cli;
pub mod config;
pub mod engine;
pub mod error;
pub mod model;
pub(crate) mod protocol;
pub mod render;
pub(crate) mod wayland;

use std::path::PathBuf;

use crate::error::WeirError;

/// 使用可选显式配置路径运行 `Weir` 主循环。
pub fn run_with_config_path(config_path: Option<PathBuf>) -> Result<(), WeirError> {
    wayland::run_with_config_path(config_path)
}

/// 以默认配置查找规则运行 `Weir` 主循环。
pub fn run() -> Result<(), WeirError> {
    run_with_config_path(None)
}
