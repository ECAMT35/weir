//! `Weir` 核心领域模型与默认配置定义。

use std::collections::BTreeMap;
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

impl Rect {
    /// 判断逻辑坐标点 `(px, py)` 是否落在该矩形的半开区间 `[x, x + width) × [y, y + height)` 内。
    #[must_use]
    pub fn contains_point(self, px: i32, py: i32) -> bool {
        let Some(dx) = px.checked_sub(self.x) else {
            return false;
        };
        let Some(dy) = py.checked_sub(self.y) else {
            return false;
        };
        let Ok(ux) = u32::try_from(dx) else {
            return false;
        };
        let Ok(uy) = u32::try_from(dy) else {
            return false;
        };
        ux < self.width && uy < self.height
    }
}

/// 表面显示缩放因子（内部以 `1/120` 为最小步进单位，兼容整数 `buffer_scale` 与 `wp_fractional_scale_v1`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScaleFactor(u32);

impl Default for ScaleFactor {
    fn default() -> Self {
        Self::ONE
    }
}

impl ScaleFactor {
    /// 1.0x 原生缩放（120 / 120）。
    pub const ONE: Self = Self(120);

    /// 由 `wp_fractional_scale_v1` 提供的 `1/120` 分子值构造缩放因子（最小钳位到 `1`）。
    #[must_use]
    pub const fn from_120ths(numerator: u32) -> Self {
        if numerator == 0 {
            Self(1)
        } else {
            Self(numerator)
        }
    }

    /// 由 Wayland 整数 `buffer_scale` 构造缩放因子（小于 `1` 时钳位到 `1`）。
    #[must_use]
    pub const fn from_integer(scale: i32) -> Self {
        if scale <= 1 {
            Self::ONE
        } else {
            Self((scale as u32).saturating_mul(120))
        }
    }

    /// 返回以 `120` 为分母的缩放分子值。
    #[must_use]
    pub const fn numerator_120(self) -> u32 {
        self.0
    }

    /// 返回 `f32` 浮点倍率。
    #[must_use]
    pub const fn as_f32(self) -> f32 {
        self.0 as f32 / 120.0
    }

    /// 返回 `f64` 浮点倍率。
    #[must_use]
    pub const fn as_f64(self) -> f64 {
        self.0 as f64 / 120.0
    }

    /// 将逻辑尺寸按远离零的四舍五入换算为物理像素尺寸（正尺寸至少返回 `1`）。
    #[must_use]
    pub const fn scale_size(self, logical: u32) -> u32 {
        if logical == 0 {
            return 0;
        }
        let scaled = ((logical as u64)
            .saturating_mul(self.0 as u64)
            .saturating_add(60))
            / 120;
        if scaled == 0 {
            1
        } else if scaled > u32::MAX as u64 {
            u32::MAX
        } else {
            scaled as u32
        }
    }

    /// 将有符号逻辑坐标按远离零的四舍五入换算为物理像素坐标。
    #[must_use]
    pub const fn scale_coord(self, logical: i32) -> i32 {
        let num = self.0 as i64;
        let scaled = if logical >= 0 {
            ((logical as i64) * num + 60) / 120
        } else {
            -(((-(logical as i64)) * num + 60) / 120)
        };
        if scaled > i32::MAX as i64 {
            i32::MAX
        } else if scaled < i32::MIN as i64 {
            i32::MIN
        } else {
            scaled as i32
        }
    }

    /// 按边界点映射将逻辑矩形换算为物理像素矩形，保证相邻区块无缝隙且不重叠。
    #[must_use]
    pub fn scale_rect(self, rect: Rect) -> Rect {
        let left = self.scale_coord(rect.x);
        let top = self.scale_coord(rect.y);
        let right = self.scale_coord(
            rect.x
                .saturating_add(i32::try_from(rect.width).unwrap_or(i32::MAX)),
        );
        let bottom = self.scale_coord(
            rect.y
                .saturating_add(i32::try_from(rect.height).unwrap_or(i32::MAX)),
        );
        Rect {
            x: left,
            y: top,
            width: u32::try_from(right.saturating_sub(left)).unwrap_or(0),
            height: u32::try_from(bottom.saturating_sub(top)).unwrap_or(0),
        }
    }
}

/// 单个 **Tag** 区块的样式配对。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylePair {
    /// 前景文字颜色。
    pub fg: Color,
    /// 背景填充颜色。
    pub bg: Color,
}

/// 单个文本分区（`Layout`、`Mode`、焦点标题、**StatusLine**）的可选样式覆写。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SectionStyle {
    /// 前景文字颜色覆写（`None` 时回退全局有效 `bar_fg`）。
    pub fg: Option<Color>,
    /// 背景填充颜色覆写（`None` 时透出全局有效 `bar_bg`）。
    pub bg: Option<Color>,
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
    /// **Layout** 分区样式覆写。
    pub layout: SectionStyle,
    /// **Mode** 分区样式覆写。
    pub mode: SectionStyle,
    /// 焦点窗口标题分区样式覆写。
    pub title: SectionStyle,
    /// **StatusLine** 分区样式覆写。
    pub status: SectionStyle,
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
            layout: SectionStyle::default(),
            mode: SectionStyle::default(),
            title: SectionStyle::default(),
            status: SectionStyle::default(),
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

    /// 返回指定分区的有效前景色（未覆写时回退全局有效 `bar_fg`）。
    #[must_use]
    pub fn effective_section_fg(&self, style: SectionStyle, focused: bool) -> Color {
        style.fg.unwrap_or_else(|| self.effective_bar_fg(focused))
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

/// 指针按键与滚轮输入类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButton {
    /// 鼠标左键。
    Left,
    /// 鼠标中键。
    Middle,
    /// 鼠标右键。
    Right,
    /// 滚轮向上滚动。
    ScrollUp,
    /// 滚轮向下滚动。
    ScrollDown,
}

impl PointerButton {
    /// 返回用于 `{button}` 占位的规范小写名称。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
            Self::ScrollUp => "scroll_up",
            Self::ScrollDown => "scroll_down",
        }
    }
}

/// **Bar** 上的交互分区类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarZone {
    /// **Tag** 分区。
    Tags,
    /// **Layout** 分区。
    Layout,
    /// **Mode** 分区。
    Mode,
    /// 焦点窗口标题分区。
    Title,
    /// **StatusLine** 分区。
    Status,
    /// Bar 空白留白分区（未落入上述具体区块内的 Bar 区域）。
    Empty,
}

/// 坐标命中检测定位到的具体目标区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarHitTarget {
    /// 命中指定编号的可见 **Tag**（含 10–32 高位动态 **Tag**）。
    Tag(TagNumber),
    /// 命中 **Layout** 分区。
    Layout,
    /// 命中 **Mode** 分区。
    Mode,
    /// 命中焦点窗口标题分区。
    Title,
    /// 命中 **StatusLine** 分区。
    Status,
    /// 命中 Bar 空白留白分区。
    Empty,
}

impl BarHitTarget {
    /// 返回命中的交互分区类型。
    #[must_use]
    pub const fn zone(self) -> BarZone {
        match self {
            Self::Tag(_) => BarZone::Tags,
            Self::Layout => BarZone::Layout,
            Self::Mode => BarZone::Mode,
            Self::Title => BarZone::Title,
            Self::Status => BarZone::Status,
            Self::Empty => BarZone::Empty,
        }
    }
}

/// 通过 `zriver_control_v1` 直连发送的单条 River 控制指令参数列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiverCommand {
    /// 按顺序传入 `add_argument` 的参数列表（首项为命令名）。
    pub args: Vec<String>,
}

/// 待异步派生的外部命令规格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecCommand {
    /// 单字符串 shell 命令（通过 `sh -c` 执行）。
    Shell(String),
    /// 显式参数数组（直接派生进程，不经 shell 解释）。
    Argv(Vec<String>),
}

/// 配置中声明的指针自定义动作规格（尚未替换运行期占位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionSpec {
    /// 直连 `zriver_control_v1` 指令参数模板。
    River(Vec<String>),
    /// 外部命令模板。
    Exec(ExecCommand),
}

/// 单个按钮在某个分区上的绑定策略。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PointerBinding {
    /// 使用内置默认交互（**Tag** 左/右/滚轮、**Empty** 左键为内置直连控制，其余分区无操作）。
    #[default]
    Default,
    /// 显式禁用该按钮上的默认动作。
    Disabled,
    /// 使用用户自定义指令或外部命令覆写。
    Custom(ActionSpec),
}

/// 指针事件经命中检测与占位替换后输出的可执行控制动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerAction {
    /// 按顺序通过 `zriver_control_v1` 写入参数并执行的一组 River 控制指令。
    River(Vec<RiverCommand>),
    /// 异步派生外部命令进程。
    Exec(ExecCommand),
}

/// 单个 **Bar** 分区的五类鼠标按键/滚轮绑定。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ZoneBindings {
    /// 左键点击绑定。
    pub left: PointerBinding,
    /// 中键点击绑定。
    pub middle: PointerBinding,
    /// 右键点击绑定。
    pub right: PointerBinding,
    /// 向上滚轮绑定。
    pub scroll_up: PointerBinding,
    /// 向下滚轮绑定。
    pub scroll_down: PointerBinding,
}

impl ZoneBindings {
    /// 获取指定按键或滚轮对应的绑定配置。
    #[must_use]
    pub fn get(&self, button: PointerButton) -> &PointerBinding {
        match button {
            PointerButton::Left => &self.left,
            PointerButton::Middle => &self.middle,
            PointerButton::Right => &self.right,
            PointerButton::ScrollUp => &self.scroll_up,
            PointerButton::ScrollDown => &self.scroll_down,
        }
    }
}

/// 全 **Bar** 各分区的鼠标与滚轮交互配置。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PointerConfig {
    /// **Tag** 分区交互绑定。
    pub tags: ZoneBindings,
    /// **Layout** 分区交互绑定。
    pub layout: ZoneBindings,
    /// **Mode** 分区交互绑定。
    pub mode: ZoneBindings,
    /// 焦点窗口标题分区交互绑定。
    pub title: ZoneBindings,
    /// **StatusLine** 分区交互绑定。
    pub status: ZoneBindings,
    /// Bar 空白留白分区交互绑定。
    pub empty: ZoneBindings,
}

impl PointerConfig {
    /// 获取指定分区的交互绑定集合。
    #[must_use]
    pub fn zone(&self, zone: BarZone) -> &ZoneBindings {
        match zone {
            BarZone::Tags => &self.tags,
            BarZone::Layout => &self.layout,
            BarZone::Mode => &self.mode,
            BarZone::Title => &self.title,
            BarZone::Status => &self.status,
            BarZone::Empty => &self.empty,
        }
    }
}

/// 指针动作模板支持的已知占位符类型（配置校验与动作展开共享单一来源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerPlaceholder {
    Tag,
    TagMask,
    TagLabel,
    Output,
    OutputId,
    SeatId,
    Layout,
    Mode,
    Title,
    Status,
    Button,
}

impl PointerPlaceholder {
    /// 根据 `{key}` 括号内的键名解析对应的已知占位符。
    #[must_use]
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "tag" => Some(Self::Tag),
            "tag_mask" => Some(Self::TagMask),
            "tag_label" => Some(Self::TagLabel),
            "output" => Some(Self::Output),
            "output_id" => Some(Self::OutputId),
            "seat_id" => Some(Self::SeatId),
            "layout" => Some(Self::Layout),
            "mode" => Some(Self::Mode),
            "title" => Some(Self::Title),
            "status" => Some(Self::Status),
            "button" => Some(Self::Button),
            _ => None,
        }
    }

    /// 返回占位符不含大括号的键名字符串。
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::TagMask => "tag_mask",
            Self::TagLabel => "tag_label",
            Self::Output => "output",
            Self::OutputId => "output_id",
            Self::SeatId => "seat_id",
            Self::Layout => "layout",
            Self::Mode => "mode",
            Self::Title => "title",
            Self::Status => "status",
            Self::Button => "button",
        }
    }
}

/// 指针模板单遍扫描产出的语义片段。
enum PointerTemplatePart<'a> {
    Literal(&'a str),
    Placeholder(PointerPlaceholder),
}

/// 对指针命令模板执行单遍 `{key}` 扫描，按出现顺序回调字面片段与已知占位符。
fn visit_pointer_template<'a>(template: &'a str, mut on_part: impl FnMut(PointerTemplatePart<'a>)) {
    if !template.contains('{') {
        on_part(PointerTemplatePart::Literal(template));
        return;
    }
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            on_part(PointerTemplatePart::Literal(&rest[..open]));
        }
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let key = &after_open[..close];
            if let Some(placeholder) = PointerPlaceholder::from_key(key) {
                on_part(PointerTemplatePart::Placeholder(placeholder));
            } else {
                on_part(PointerTemplatePart::Literal(
                    &rest[open..open + 1 + close + 1],
                ));
            }
            rest = &after_open[close + 1..];
        } else {
            on_part(PointerTemplatePart::Literal(&rest[open..]));
            rest = "";
        }
    }
    if !rest.is_empty() {
        on_part(PointerTemplatePart::Literal(rest));
    }
}

/// 返回模板中出现的首个已知占位符；未知 `{...}` 与普通大括号片段不视为已知占位符。
#[must_use]
pub(crate) fn find_known_pointer_placeholder(template: &str) -> Option<PointerPlaceholder> {
    let mut found = None;
    visit_pointer_template(template, |part| {
        if found.is_none()
            && let PointerTemplatePart::Placeholder(placeholder) = part
        {
            found = Some(placeholder);
        }
    });
    found
}

/// 单遍替换已知 `{placeholder}` 占位符；未知 `{...}` 原样保留，且不对替换值二次展开。
#[must_use]
pub(crate) fn expand_pointer_placeholders<'a>(
    template: &str,
    mut resolve: impl FnMut(PointerPlaceholder) -> &'a str,
) -> String {
    let mut out = String::with_capacity(template.len());
    visit_pointer_template(template, |part| match part {
        PointerTemplatePart::Literal(literal) => out.push_str(literal),
        PointerTemplatePart::Placeholder(placeholder) => out.push_str(resolve(placeholder)),
    });
    out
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
    /// **Layout** 原始名称到展示字符/图标的映射（映射为空字符串 `""` 时隐藏）。
    pub layout_aliases: BTreeMap<String, String>,
    /// **Mode** 原始名称到展示字符/图标的映射（映射为空字符串 `""` 时隐藏，例如 `"normal" = ""`）。
    pub mode_aliases: BTreeMap<String, String>,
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
    /// 全 **Bar** 各分区的鼠标点击与滚轮交互配置。
    pub pointer: PointerConfig,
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
            layout_aliases: BTreeMap::new(),
            mode_aliases: BTreeMap::new(),
            hide_empty_tags: false,
            outputs: OutputFilterConfig::default(),
            mirror_focus: false,
            fifo: None,
            status_eof: StatusEofPolicy::Clear,
            status_markup: true,
            sections: SectionsConfig::default(),
            pointer: PointerConfig::default(),
            theme: ThemeConfig::default(),
        }
    }
}

impl BarConfig {
    /// 按别名字典解析 **Layout** 或 **Mode** 的显示文本；未命中时保留原文，命中 `""` 时隐藏。
    #[must_use]
    pub fn resolve_display_label<'a>(
        aliases: &'a BTreeMap<String, String>,
        raw: Option<&'a str>,
    ) -> Option<&'a str> {
        let name = raw.filter(|value| !value.is_empty())?;
        let mapped = aliases.get(name).map_or(name, String::as_str);
        (!mapped.is_empty()).then_some(mapped)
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

impl BarFrame {
    /// 根据逻辑像素坐标 `(x, y)` 执行命中测试，定位所属的 **Bar** 交互分区或具体 **Tag**。
    #[must_use]
    pub fn hit_test(&self, x: i32, y: i32) -> Option<BarHitTarget> {
        if let Some(slot) = self
            .tags
            .iter()
            .find(|slot| slot.bounds.contains_point(x, y))
        {
            return Some(BarHitTarget::Tag(slot.number));
        }
        if let Some(target) = [
            (
                self.layout.as_ref().map(|sec| sec.bounds),
                BarHitTarget::Layout,
            ),
            (self.mode.as_ref().map(|sec| sec.bounds), BarHitTarget::Mode),
            (
                self.title.as_ref().map(|sec| sec.bounds),
                BarHitTarget::Title,
            ),
            (
                self.status.as_ref().map(|sec| sec.bounds),
                BarHitTarget::Status,
            ),
        ]
        .into_iter()
        .find_map(|(bounds, target)| {
            bounds
                .filter(|rect| rect.contains_point(x, y))
                .map(|_| target)
        }) {
            return Some(target);
        }

        let bar_bounds = Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        bar_bounds
            .contains_point(x, y)
            .then_some(BarHitTarget::Empty)
    }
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

    #[test]
    fn scale_factor_rounds_physical_sizes_and_aligns_adjacent_rects() {
        assert_eq!(ScaleFactor::ONE.numerator_120(), 120);
        assert_eq!(ScaleFactor::from_integer(0), ScaleFactor::ONE);
        assert_eq!(ScaleFactor::from_integer(-2), ScaleFactor::ONE);
        assert_eq!(ScaleFactor::from_integer(2).numerator_120(), 240);
        assert_eq!(ScaleFactor::from_120ths(150).as_f32(), 1.25);
        assert_eq!(ScaleFactor::from_120ths(180).as_f64(), 1.5);

        // 1.0x / 1.25x / 1.5x / 2.0x 尺寸按远离零的四舍五入对齐
        let s100 = ScaleFactor::ONE;
        let s125 = ScaleFactor::from_120ths(150);
        let s150 = ScaleFactor::from_120ths(180);
        let s200 = ScaleFactor::from_integer(2);

        assert_eq!(s100.scale_size(640), 640);
        assert_eq!(s125.scale_size(640), 800);
        assert_eq!(s150.scale_size(640), 960);
        assert_eq!(s200.scale_size(640), 1280);

        // 26 * 1.25 = 32.5 -> 33；25 * 1.5 = 37.5 -> 38；0 保持 0
        assert_eq!(s125.scale_size(26), 33);
        assert_eq!(s150.scale_size(25), 38);
        assert_eq!(s150.scale_size(0), 0);

        // 相邻矩形在 1.5x 下共享精确边界，无间隙且无重叠
        let left = Rect {
            x: 0,
            y: 0,
            width: 25,
            height: 26,
        };
        let middle = Rect {
            x: 25,
            y: 0,
            width: 25,
            height: 26,
        };
        let right = Rect {
            x: 50,
            y: 0,
            width: 25,
            height: 26,
        };

        let p_left = s150.scale_rect(left);
        let p_middle = s150.scale_rect(middle);
        let p_right = s150.scale_rect(right);

        assert_eq!(
            p_left,
            Rect {
                x: 0,
                y: 0,
                width: 38,
                height: 39
            }
        );
        assert_eq!(p_middle.x, p_left.x + p_left.width as i32);
        assert_eq!(p_right.x, p_middle.x + p_middle.width as i32);
        assert_eq!(p_right.x + p_right.width as i32, s150.scale_size(75) as i32);
    }
}
