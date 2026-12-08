//! `Weir` 面向 `river-classic` 的纯 Rust Wayland 状态栏库。

pub mod cli;
pub mod config;
pub mod engine;
pub mod error;
pub mod model;
pub(crate) mod process;
pub(crate) mod protocol;
pub mod render;
pub mod status_input;
pub(crate) mod status_markup;
pub(crate) mod wayland;

use std::path::PathBuf;

use crate::error::WeirError;

/// `Weir` 主循环启动参数。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOptions {
    /// 可选显式 TOML 配置文件路径。
    pub config: Option<PathBuf>,
    /// 可选命名管道（FIFO）路径，优先于配置文件中的 `fifo` 字段。
    pub fifo: Option<PathBuf>,
    /// 可选 **Output** 名称过滤白名单（非空时优先于配置文件中的输出过滤规则）。
    pub outputs: Vec<String>,
}

/// 使用指定启动参数运行 `Weir` 主循环。
pub fn run_with_options(options: RunOptions) -> Result<(), WeirError> {
    wayland::run_with_options(options)
}

/// 使用可选显式配置路径运行 `Weir` 主循环。
pub fn run_with_config_path(config_path: Option<PathBuf>) -> Result<(), WeirError> {
    run_with_options(RunOptions {
        config: config_path,
        fifo: None,
        outputs: Vec::new(),
    })
}

/// 以默认配置查找规则运行 `Weir` 主循环。
pub fn run() -> Result<(), WeirError> {
    run_with_options(RunOptions::default())
}
