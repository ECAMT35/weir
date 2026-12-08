//! `Weir` 核心错误类型定义。

use std::path::PathBuf;

use thiserror::Error;

/// `Weir` 库层统一错误枚举。
#[derive(Debug, Error)]
pub enum WeirError {
    /// 表面或缓冲尺寸无效（宽或高为零，或字节长度不足）。
    #[error("渲染表面尺寸无效: width={width}, height={height}")]
    InvalidSurfaceSize {
        /// 逻辑或物理宽度。
        width: u32,
        /// 逻辑或物理高度。
        height: u32,
    },

    /// 提供的目标像素缓冲长度不足以容纳指定尺寸的 ARGB8888 图像。
    #[error("像素缓冲容量不足: 需要 {expected} 字节，实际 {actual} 字节")]
    BufferTooSmall {
        /// 所需最小字节数。
        expected: usize,
        /// 实际提供字节数。
        actual: usize,
    },

    /// 读取配置文件失败。
    #[error("读取配置文件失败 ({path}): {source}")]
    ConfigRead {
        /// 配置文件路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },

    /// 解析配置文件 TOML 语法或字段结构失败。
    #[error("解析配置文件失败{}: {message}", format_optional_path(.path.as_deref()))]
    ConfigParse {
        /// 可选配置文件路径。
        path: Option<PathBuf>,
        /// 解析错误描述。
        message: String,
    },

    /// 配置文件字段取值校验失败。
    #[error("配置校验失败: {0}")]
    ConfigValidation(String),

    /// **StatusLine** 输入流（`stdin` 或 FIFO）初始化、打开或读取失败。
    #[error("StatusLine 输入流错误{}: {message}", format_optional_path(.path.as_deref()))]
    StatusInput {
        /// 可选 FIFO 路径（`stdin` 模式为 `None`）。
        path: Option<PathBuf>,
        /// 错误描述。
        message: String,
    },

    /// Wayland 连接、协议绑定或事件循环初始化失败。
    #[error("Wayland 运行时错误: {0}")]
    Wayland(String),
}

fn format_optional_path(path: Option<&std::path::Path>) -> String {
    match path {
        Some(p) => format!(" ({})", p.display()),
        None => String::new(),
    }
}
