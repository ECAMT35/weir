//! `Weir` 核心领域模型与默认配置定义。

use std::path::PathBuf;

/// `river-classic` 管理的 **Output** 唯一标识（对应 Wayland global name）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OutputId(pub u32);

/// `river-classic` 管理的 **Seat** 唯一标识（对应 `wl_seat` 协议对象标识）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SeatId(pub u32);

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

/// 十六进制颜色字符串解析错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HexColorError {
    /// 缺少 `#` 前缀。
    MissingHash,
    /// 字符长度不是 `#rrggbb` 或 `#rrggbbaa`。
    InvalidLength,
    /// 包含非 ASCII 十六进制数字字符。
    InvalidHexDigit,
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

    /// 解析 `#rrggbb` 或 `#rrggbbaa` 十六进制颜色字符串（零堆分配）。
    pub(crate) fn from_hex(input: &str) -> Result<Self, HexColorError> {
        let hex = input.strip_prefix('#').ok_or(HexColorError::MissingHash)?;
        let bytes = hex.as_bytes();
        if bytes.len() != 6 && bytes.len() != 8 {
            return Err(HexColorError::InvalidLength);
        }
        if !bytes.iter().all(u8::is_ascii_hexdigit) {
            return Err(HexColorError::InvalidHexDigit);
        }
        let r = decode_hex_pair(bytes[0], bytes[1]);
        let g = decode_hex_pair(bytes[2], bytes[3]);
        let b = decode_hex_pair(bytes[4], bytes[5]);
        let a = if bytes.len() == 8 {
            decode_hex_pair(bytes[6], bytes[7])
        } else {
            255
        };
        Ok(Self { r, g, b, a })
    }
}

const fn decode_hex_nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

const fn decode_hex_pair(hi: u8, lo: u8) -> u8 {
    (decode_hex_nibble(hi) << 4) | decode_hex_nibble(lo)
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
    /// 持有焦点的 **Bar** 背景色覆写（`None` 时沿用 `bar_bg`）。
    pub bar_focused_bg: Option<Color>,
    /// 持有焦点的 **Bar** 前景色覆写（`None` 时沿用 `bar_fg`）。
    pub bar_focused_fg: Option<Color>,
    /// 未持有焦点的 **Bar** 背景色覆写（`None` 时沿用 `bar_bg`）。
    pub bar_unfocused_bg: Option<Color>,
    /// 未持有焦点的 **Bar** 前景色覆写（`None` 时沿用 `bar_fg`）。
    pub bar_unfocused_fg: Option<Color>,
    /// 焦点 **Output** 上 `Focused` 状态 **Tag** 配色。
    pub tag_focused: StylePair,
    /// 非焦点 **Output** 上 `Focused` 状态 **Tag** 配色。
    pub tag_unfocused: StylePair,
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
            bar_focused_bg: None,
            bar_focused_fg: None,
            bar_unfocused_bg: None,
            bar_unfocused_fg: None,
            tag_focused: StylePair {
                fg: Color::rgb(0x1a, 0x1b, 0x26),
                bg: Color::rgb(0x7a, 0xa2, 0xf7),
            },
            tag_unfocused: StylePair {
                fg: Color::rgb(0xc0, 0xca, 0xf5),
                bg: Color::rgb(0x3b, 0x42, 0x61),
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

impl ThemeConfig {
    /// 返回当前焦点状态对应的有效 **Bar** 背景色。
    #[must_use]
    pub fn effective_bar_bg(&self, focused: bool) -> Color {
        if focused {
            self.bar_focused_bg.unwrap_or(self.bar_bg)
        } else {
            self.bar_unfocused_bg.unwrap_or(self.bar_bg)
        }
    }

    /// 返回当前焦点状态对应的有效 **Bar** 前景色。
    #[must_use]
    pub fn effective_bar_fg(&self, focused: bool) -> Color {
        if focused {
            self.bar_focused_fg.unwrap_or(self.bar_fg)
        } else {
            self.bar_unfocused_fg.unwrap_or(self.bar_fg)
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

/// **Output** 过滤规则（按 Wayland `wl_output` 名称匹配）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutputFilterConfig {
    /// 允许挂载 **Bar** 的 **Output** 名称白名单（为空表示不限制白名单）。
    pub include: Vec<String>,
    /// 禁止挂载 **Bar** 的 **Output** 名称黑名单（优先级高于白名单）。
    pub exclude: Vec<String>,
}

impl OutputFilterConfig {
    /// 判断给定名称的 **Output** 是否允许挂载 **Bar**。
    #[must_use]
    pub fn allows(&self, name: Option<&str>) -> bool {
        if let Some(output_name) = name
            && self.exclude.iter().any(|item| item == output_name)
        {
            return false;
        }
        if self.include.is_empty() {
            return true;
        }
        name.is_some_and(|output_name| self.include.iter().any(|item| item == output_name))
    }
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
    /// **Output** 白名单/黑名单过滤规则。
    pub outputs: OutputFilterConfig,
    /// 是否在所有 **Bar** 上全局镜像展示当前焦点的 **Mode** 与窗口标题。
    pub mirror_focus: bool,
    /// 可选的命名管道（FIFO）输入路径（`None` 时从 `stdin` 读取 **StatusLine**）。
    pub fifo: Option<PathBuf>,
    /// `stdin` 到达 EOF 或 FIFO 写端关闭后对 **StatusLine** 的处理策略。
    pub status_eof: StatusEofPolicy,
    /// 是否解析 **StatusLine** 中的轻量内联样式标记（关闭时按纯文本原样渲染）。
    pub status_markup: bool,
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
            outputs: OutputFilterConfig::default(),
            mirror_focus: false,
            fifo: None,
            status_eof: StatusEofPolicy::Clear,
            status_markup: true,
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
    /// 更新某个 **Output** 的可读名称（对应 `wl_output.name`）。
    OutputName {
        /// **Output** 标识。
        output_id: OutputId,
        /// 输出名称（例如 `DP-1`、`HDMI-A-1`）。
        name: Option<String>,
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
    /// 新增一个可用 **Seat**。
    SeatAdded {
        /// **Seat** 标识。
        seat_id: SeatId,
    },
    /// 某个 **Seat** 已移除。
    SeatRemoved {
        /// **Seat** 标识。
        seat_id: SeatId,
    },
    /// 某个 **Seat** 将键盘焦点切入指定 **Output**。
    SeatFocusedOutput {
        /// **Seat** 标识。
        seat_id: SeatId,
        /// 获得焦点的 **Output** 标识。
        output_id: OutputId,
    },
    /// 某个 **Seat** 离开指定 **Output** 的焦点。
    SeatUnfocusedOutput {
        /// **Seat** 标识。
        seat_id: SeatId,
        /// 失去焦点的 **Output** 标识。
        output_id: OutputId,
    },
    /// 某个 **Seat** 当前聚焦窗口标题发生变更（空字符串表示无聚焦窗口或无标题）。
    SeatFocusedView {
        /// **Seat** 标识。
        seat_id: SeatId,
        /// 焦点窗口标题文本。
        title: String,
    },
    /// 某个 **Seat** 当前所处的按键映射 **Mode** 发生变更。
    SeatMode {
        /// **Seat** 标识。
        seat_id: SeatId,
        /// 当前 **Mode** 名称。
        name: String,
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

/// 布局帧中的 **Mode** 名称展示区块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeSection {
    /// **Mode** 名称文本。
    pub text: String,
    /// 逻辑像素边界矩形。
    pub bounds: Rect,
}

/// 布局帧中的中间焦点窗口标题展示区块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleSection {
    /// 经过宽度预算与 `...` 截断处理后的展示标题文本。
    pub text: String,
    /// 逻辑像素边界矩形。
    pub bounds: Rect,
}

/// **StatusLine** 经内联标记切分后具有相同前景与背景样式的连续文本片段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusSegment<'a> {
    /// 片段展示文本切片（直接借用自原始 **StatusLine**，零额外字符串分配）。
    pub text: &'a str,
    /// 前景文字颜色。
    pub fg: Color,
    /// 可选局部背景填充色；`None` 表示沿用全局 **Bar** 背景色。
    pub bg: Option<Color>,
}

/// `StatusSection` 内部记录各 **StatusSegment** 在 `text` 中的字节区间与样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StatusSegmentSlice {
    pub start: usize,
    pub end: usize,
    pub fg: Color,
    pub bg: Option<Color>,
}

/// 布局帧中的右侧 **StatusLine** 展示区块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSection {
    /// 当前生效的 **StatusLine** 文本快照。
    pub text: String,
    /// 逻辑像素边界矩形（右对齐停靠）。
    pub bounds: Rect,
    /// 按展示顺序记录的片段字节区间与样式。
    segment_slices: Vec<StatusSegmentSlice>,
}

impl StatusSection {
    /// 构造包含切片索引信息的 **StatusLine** 布局区块。
    pub(crate) fn new(text: String, bounds: Rect, segment_slices: Vec<StatusSegmentSlice>) -> Self {
        Self {
            text,
            bounds,
            segment_slices,
        }
    }

    /// 返回按从左到右展示顺序切分出的 **StatusSegment** 切片列表（零额外字符串分配）。
    #[must_use]
    pub fn segments(&self) -> Vec<StatusSegment<'_>> {
        self.segment_slices
            .iter()
            .map(|slice| StatusSegment {
                text: &self.text[slice.start..slice.end],
                fg: slice.fg,
                bg: slice.bg,
            })
            .collect()
    }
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
    /// 当前 **Output** 是否正持有至少一个 **Seat** 的焦点。
    pub focused: bool,
    /// 按序排列的 **Tag** 列表。
    pub tags: Vec<TagSlot>,
    /// 当前 **Layout** 区块（若合成器尚未推送或已清除则为 `None`）。
    pub layout: Option<LayoutSection>,
    /// 当前 **Mode** 区块（仅在激活 **Bar** 且启用 `sections.mode` 时展示）。
    pub mode: Option<ModeSection>,
    /// 当前焦点窗口标题区块（仅在激活 **Bar** 且启用 `sections.title` 时展示）。
    pub title: Option<TitleSection>,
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
