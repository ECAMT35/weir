//! `Weir` 核心领域模型与默认配置定义。

use std::path::PathBuf;

/// `river-classic` 管理的 **Output** 唯一标识（对应 Wayland global name）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OutputId(pub u32);

/// **Tag** 32 位位掩码封装。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TagMask(pub u32);

impl TagMask {
    /// 空掩码（无任何 **Tag** 置位）。
    pub const EMPTY: Self = Self(0);

    /// 根据 **Tag** 编号构造对应单比特掩码。
    #[must_use]
    pub const fn from_tag(tag: TagNumber) -> Self {
        Self(1u32 << (tag.get() - 1))
    }

    /// 判断掩码中是否包含指定 **Tag**。
    #[must_use]
    pub const fn contains(self, tag: TagNumber) -> bool {
        (self.0 & Self::from_tag(tag).0) != 0
    }

    /// 计算多个视图 **Tag** 掩码的按位并集。
    #[must_use]
    pub fn union_all(masks: &[Self]) -> Self {
        let mut combined = 0u32;
        for mask in masks {
            combined |= mask.0;
        }
        Self(combined)
    }
}

/// **Tag** 编号（有效范围 1–32）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TagNumber(u8);

impl TagNumber {
    /// 创建合法范围（1–32）内的 **Tag** 编号。
    #[must_use]
    pub const fn new(number: u8) -> Option<Self> {
        if number >= 1 && number <= 32 {
            Some(Self(number))
        } else {
            None
        }
    }

    /// 返回底层 1 基编号。
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// **Tag** 四态视觉状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagVisualState {
    /// 当前 **Output** 正在聚焦的 **Tag**。
    Focused,
    /// 包含至少一个窗口但未聚焦的 **Tag**。
    Occupied,
    /// 包含至少一个紧急（urgent）窗口的 **Tag**。
    Urgent,
    /// 无窗口且未聚焦的空闲 **Tag**。
    Empty,
}

/// 非预乘 RGBA8 颜色表示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    /// 红色通道。
    pub r: u8,
    /// 绿色通道。
    pub g: u8,
    /// 蓝色通道。
    pub b: u8,
    /// 透明度通道。
    pub a: u8,
}

impl Color {
    /// 构造不透明 RGB 颜色。
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// 构造带透明度的 RGBA 颜色。
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// 逻辑像素坐标矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// 左上角 X 坐标。
    pub x: i32,
    /// 左上角 Y 坐标。
    pub y: i32,
    /// 宽度。
    pub width: u32,
    /// 高度。
    pub height: u32,
}

/// 单个 **Tag** 区块的样式配对。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylePair {
    /// 前景文字颜色。
    pub fg: Color,
    /// 背景填充颜色。
    pub bg: Color,
}

/// 内置默认主题配色配置。
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeConfig {
    /// 状态栏全局背景色。
    pub bar_bg: Color,
    /// 默认前景色（用于 **Layout** 等常规文本）。
    pub bar_fg: Color,
    /// `Focused` 状态 **Tag** 配色。
    pub tag_focused: StylePair,
    /// `Occupied` 状态 **Tag** 配色。
    pub tag_occupied: StylePair,
    /// `Urgent` 状态 **Tag** 配色。
    pub tag_urgent: StylePair,
    /// `Empty` 状态 **Tag** 配色。
    pub tag_empty: StylePair,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            bar_bg: Color::rgb(0x1a, 0x1b, 0x26),
            bar_fg: Color::rgb(0xc0, 0xca, 0xf5),
            tag_focused: StylePair {
                fg: Color::rgb(0x1a, 0x1b, 0x26),
                bg: Color::rgb(0x7a, 0xa2, 0xf7),
            },
            tag_occupied: StylePair {
                fg: Color::rgb(0xc0, 0xca, 0xf5),
                bg: Color::rgb(0x29, 0x2e, 0x42),
            },
            tag_urgent: StylePair {
                fg: Color::rgb(0x1a, 0x1b, 0x26),
                bg: Color::rgb(0xf7, 0x76, 0x8e),
            },
            tag_empty: StylePair {
                fg: Color::rgb(0x56, 0x5f, 0x89),
                bg: Color::rgb(0x1a, 0x1b, 0x26),
            },
        }
    }
}

/// **Bar** 在 **Output** 上的停靠位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BarPosition {
    /// 停靠在 **Output** 顶部（默认）。
    #[default]
    Top,
    /// 停靠在 **Output** 底部。
    Bottom,
}

/// **Bar** 外边距配置（对应 `zwlr_layer_surface_v1::set_margin` 逻辑像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BarMargin {
    /// 顶部外边距。
    pub top: u32,
    /// 右侧外边距。
    pub right: u32,
    /// 底部外边距。
    pub bottom: u32,
    /// 左侧外边距。
    pub left: u32,
}

/// 各区块显隐开关配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionsConfig {
    /// 是否显示 **Tag** 区块。
    pub tags: bool,
    /// 是否显示 **Layout** 区块。
    pub layout: bool,
    /// 是否显示 **Mode** 区块。
    pub mode: bool,
    /// 是否显示焦点窗口标题区块。
    pub title: bool,
    /// 是否显示 **StatusLine** 区块。
    pub status: bool,
}

impl Default for SectionsConfig {
    fn default() -> Self {
        Self {
            tags: true,
            layout: true,
            mode: true,
            title: true,
            status: true,
        }
    }
}

/// `stdin` 到达 EOF 或 FIFO 写端关闭后对 **StatusLine** 的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusEofPolicy {
    /// 清空当前 **StatusLine** 快照（默认）。
    #[default]
    Clear,
    /// 保留最后一条有效的 **StatusLine** 快照。
    Retain,
}

/// `Weir` 运行时配置。
#[derive(Debug, Clone, PartialEq)]
pub struct BarConfig {
    /// **Bar** 停靠边缘（顶部或底部）。
    pub position: BarPosition,
    /// 显式指定的 **Bar** 逻辑高度（`None` 时根据字体度量与上下内边距自动推导）。
    pub height: Option<u32>,
    /// **Bar** 外边距（逻辑像素）。
    pub margin: BarMargin,
    /// 主字体族名称（`None` 时回退到系统默认无衬线/等宽字体）。
    pub font_family: Option<String>,
    /// 主字体逻辑字号（单位 px）。
    pub font_size: f32,
    /// **Bar** 上下内边距（逻辑像素）。
    pub vertical_padding: u32,
    /// 单个 **Tag** 水平内边距（逻辑像素）。
    pub tag_padding_x: u32,
    /// **Layout** 等文本区块的水平内边距（逻辑像素）。
    pub section_padding_x: u32,
    /// 默认展示的 **Tag** 标签列表（默认 1–9）。
    pub tag_labels: Vec<String>,
    /// 是否隐藏空闲的默认 **Tag**。
    pub hide_empty_tags: bool,
    /// 可选的命名管道（FIFO）输入路径（`None` 时从 `stdin` 读取 **StatusLine**）。
    pub fifo: Option<PathBuf>,
    /// `stdin` 到达 EOF 或 FIFO 写端关闭后对 **StatusLine** 的处理策略。
    pub status_eof: StatusEofPolicy,
    /// 各区块显隐开关。
    pub sections: SectionsConfig,
    /// 主题配色。
    pub theme: ThemeConfig,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            position: BarPosition::Top,
            height: None,
            margin: BarMargin::default(),
            font_family: None,
            font_size: 14.0,
            vertical_padding: 4,
            tag_padding_x: 8,
            section_padding_x: 10,
            tag_labels: (1..=9).map(|n| n.to_string()).collect(),
            hide_empty_tags: false,
            fifo: None,
            status_eof: StatusEofPolicy::Clear,
            sections: SectionsConfig::default(),
            theme: ThemeConfig::default(),
        }
    }
}

/// 从 Wayland 合成器层输入的领域事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompositorEvent {
    /// 新增一个可用 **Output**。
    OutputAdded {
        /// **Output** 标识。
        output_id: OutputId,
    },
    /// 某个 **Output** 已移除。
    OutputRemoved {
        /// **Output** 标识。
        output_id: OutputId,
    },
    /// 某个 **Output** 的聚焦 **Tag** 掩码发生变更。
    OutputFocusedTags {
        /// **Output** 标识。
        output_id: OutputId,
        /// 当前聚焦 **Tag** 掩码。
        tags: TagMask,
    },
    /// 某个 **Output** 上各视图的 **Tag** 掩码列表发生变更。
    OutputViewTags {
        /// **Output** 标识。
        output_id: OutputId,
        /// 所有视图的 **Tag** 掩码数组。
        view_tags: Vec<TagMask>,
    },
    /// 某个 **Output** 的紧急 **Tag** 掩码发生变更。
    OutputUrgentTags {
        /// **Output** 标识。
        output_id: OutputId,
        /// 紧急 **Tag** 掩码。
        tags: TagMask,
    },
    /// 某个 **Output** 的当前 **Layout** 名称变更或被清除。
    OutputLayoutName {
        /// **Output** 标识。
        output_id: OutputId,
        /// 新的 **Layout** 名称；`None` 表示已清除。
        name: Option<String>,
    },
}

/// 布局帧中单个 **Tag** 的渲染与命中单元。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSlot {
    /// **Tag** 编号（1–9 及扩展高位）。
    pub number: TagNumber,
    /// 显示文本。
    pub label: String,
    /// 当前视觉状态。
    pub state: TagVisualState,
    /// 逻辑像素边界矩形。
    pub bounds: Rect,
}

/// 布局帧中的 **Layout** 名称展示区块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutSection {
    /// **Layout** 名称文本。
    pub text: String,
    /// 逻辑像素边界矩形。
    pub bounds: Rect,
}

/// 布局帧中的右侧 **StatusLine** 展示区块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSection {
    /// 当前生效的 **StatusLine** 文本快照。
    pub text: String,
    /// 逻辑像素边界矩形（右对齐停靠）。
    pub bounds: Rect,
}

/// 单个 **Bar** 的不可变布局帧输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarFrame {
    /// 所属 **Output** 标识。
    pub output_id: OutputId,
    /// **Bar** 逻辑宽度。
    pub width: u32,
    /// **Bar** 逻辑高度。
    pub height: u32,
    /// 按序排列的 **Tag** 列表。
    pub tags: Vec<TagSlot>,
    /// 当前 **Layout** 区块（若合成器尚未推送或已清除则为 `None`）。
    pub layout: Option<LayoutSection>,
    /// 当前右侧 **StatusLine** 区块（若为空或已禁用则为 `None`）。
    pub status: Option<StatusSection>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_number_validates_range_1_to_32() {
        assert!(TagNumber::new(0).is_none());
        assert_eq!(TagNumber::new(1).map(TagNumber::get), Some(1));
        assert_eq!(TagNumber::new(32).map(TagNumber::get), Some(32));
        assert!(TagNumber::new(33).is_none());
    }

    #[test]
    fn tag_mask_contains_and_unions_tags() {
        let t1 = TagNumber::new(1).expect("tag 1");
        let t9 = TagNumber::new(9).expect("tag 9");
        let t32 = TagNumber::new(32).expect("tag 32");

        let combined = TagMask::union_all(&[TagMask::from_tag(t1), TagMask::from_tag(t32)]);
        assert!(combined.contains(t1));
        assert!(!combined.contains(t9));
        assert!(combined.contains(t32));
    }
}
