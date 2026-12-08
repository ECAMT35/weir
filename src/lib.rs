//! `Weir` 面向 `river-classic` 的纯 Rust Wayland 状态栏库。

pub mod engine;
pub mod error;
pub mod model;
pub(crate) mod protocol;
pub mod render;
pub(crate) mod wayland;

use crate::error::WeirError;

/// 以零配置默认参数运行 `Weir` 主循环。
pub fn run() -> Result<(), WeirError> {
    wayland::run_default()
}
