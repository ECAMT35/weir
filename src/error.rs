//! `Weir` 核心错误类型定义。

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

    /// Wayland 连接、协议绑定或事件循环初始化失败。
    #[error("Wayland 运行时错误: {0}")]
    Wayland(String),
}
