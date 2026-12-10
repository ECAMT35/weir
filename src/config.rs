//! 运行时 TOML 配置加载、默认值合并与语义校验。

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::WeirError;
use crate::model::{
    ActionSpec, BarConfig, BarMargin, BarPosition, Color, ExecCommand, HexColorError,
    PointerBinding, PointerConfig, SectionStyle, SectionsConfig, StatusEofPolicy, StylePair,
    ThemeConfig, ZoneBindings, find_known_pointer_placeholder,
};

const CONFIG_DIR_NAME: &str = "weir";
const CONFIG_FILE_NAME: &str = "config.toml";

/// 解析 `#rrggbb` 或 `#rrggbbaa` 十六进制颜色字符串。
fn parse_hex_color(input: &str) -> Result<Color, WeirError> {
    Color::from_hex(input).map_err(|err| match err {
        HexColorError::MissingHash => {
            WeirError::ConfigValidation(format!("颜色值 '{input}' 必须以 '#' 开头"))
        }
        HexColorError::InvalidLength => WeirError::ConfigValidation(format!(
            "颜色值 '{input}' 长度无效，应为 #rrggbb 或 #rrggbbaa"
        )),
        HexColorError::InvalidHexDigit => {
            WeirError::ConfigValidation(format!("颜色值 '{input}' 包含无效十六进制字符"))
        }
    })
}

/// 从 TOML 文本解析配置并与默认值合并校验。
pub fn parse_config_str(toml_str: &str) -> Result<BarConfig, WeirError> {
    parse_config_str_with_path(toml_str, None)
}

fn parse_config_str_with_path(toml_str: &str, path: Option<&Path>) -> Result<BarConfig, WeirError> {
    let raw: RawBarConfig = toml::from_str(toml_str).map_err(|err| WeirError::ConfigParse {
        path: path.map(Path::to_path_buf),
        message: err.to_string(),
    })?;

    merge_and_validate(raw)
}

/// 使用显式传入的环境变量解析默认配置文件路径（便于无副作用单元测试）。
#[must_use]
pub fn resolve_default_config_path_with(
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    let base = match xdg_config_home.filter(|v| !v.is_empty()) {
        Some(xdg) => PathBuf::from(xdg),
        None => {
            let home_dir = home.filter(|v| !v.is_empty())?;
            PathBuf::from(home_dir).join(".config")
        }
    };
    Some(base.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME))
}

/// 加载运行时配置：显式路径必须存在，默认路径不存在时静默回退默认值。
pub fn load_config(explicit_path: Option<&Path>) -> Result<BarConfig, WeirError> {
    load_config_with_env(
        explicit_path,
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// 使用显式传入环境变量加载运行时配置（便于无副作用集成测试）。
pub fn load_config_with_env(
    explicit_path: Option<&Path>,
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Result<BarConfig, WeirError> {
    if let Some(path) = explicit_path {
        let content = fs::read_to_string(path).map_err(|source| WeirError::ConfigRead {
            path: path.to_path_buf(),
            source,
        })?;
        return parse_config_str_with_path(&content, Some(path));
    }

    let Some(default_path) = resolve_default_config_path_with(xdg_config_home, home) else {
        return Ok(BarConfig::default());
    };

    match fs::read_to_string(&default_path) {
        Ok(content) => parse_config_str_with_path(&content, Some(&default_path)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(BarConfig::default()),
        Err(source) => Err(WeirError::ConfigRead {
            path: default_path,
            source,
        }),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBarConfig {
    position: Option<RawBarPosition>,
    height: Option<u32>,
    margin: Option<RawBarMargin>,
    font_family: Option<String>,
    font_size: Option<f32>,
    vertical_padding: Option<u32>,
    tag_padding_x: Option<u32>,
    section_padding_x: Option<u32>,
    tag_labels: Option<Vec<String>>,
    layout_aliases: Option<BTreeMap<String, String>>,
    mode_aliases: Option<BTreeMap<String, String>>,
    hide_empty_tags: Option<bool>,
    outputs: Option<Vec<String>>,
    exclude_outputs: Option<Vec<String>>,
    mirror_focus: Option<bool>,
    fifo: Option<String>,
    status_eof: Option<RawStatusEofPolicy>,
    status_markup: Option<bool>,
    sections: Option<RawSectionsConfig>,
    pointer: Option<RawPointerConfig>,
    theme: Option<RawThemeConfig>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawStatusEofPolicy {
    Clear,
    Retain,
}

impl From<RawStatusEofPolicy> for StatusEofPolicy {
    fn from(value: RawStatusEofPolicy) -> Self {
        match value {
            RawStatusEofPolicy::Clear => Self::Clear,
            RawStatusEofPolicy::Retain => Self::Retain,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawBarPosition {
    Top,
    Bottom,
}

impl From<RawBarPosition> for BarPosition {
    fn from(value: RawBarPosition) -> Self {
        match value {
            RawBarPosition::Top => Self::Top,
            RawBarPosition::Bottom => Self::Bottom,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBarMargin {
    top: Option<u32>,
    right: Option<u32>,
    bottom: Option<u32>,
    left: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSectionsConfig {
    tags: Option<bool>,
    layout: Option<bool>,
    mode: Option<bool>,
    title: Option<bool>,
    status: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPointerConfig {
    tags: Option<RawZoneBindings>,
    layout: Option<RawZoneBindings>,
    mode: Option<RawZoneBindings>,
    title: Option<RawZoneBindings>,
    status: Option<RawZoneBindings>,
    empty: Option<RawZoneBindings>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawZoneBindings {
    left: Option<RawPointerBinding>,
    middle: Option<RawPointerBinding>,
    right: Option<RawPointerBinding>,
    scroll_up: Option<RawPointerBinding>,
    scroll_down: Option<RawPointerBinding>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawPointerBinding {
    Keyword(String),
    Table(RawPointerActionTable),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPointerActionTable {
    river: Option<RawCommandInput>,
    exec: Option<RawCommandInput>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawCommandInput {
    String(String),
    List(Vec<String>),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStylePair {
    fg: Option<String>,
    bg: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawThemeConfig {
    bar_bg: Option<String>,
    bar_fg: Option<String>,
    bar_focused_bg: Option<String>,
    bar_focused_fg: Option<String>,
    bar_unfocused_bg: Option<String>,
    bar_unfocused_fg: Option<String>,
    layout: Option<RawStylePair>,
    mode: Option<RawStylePair>,
    title: Option<RawStylePair>,
    status: Option<RawStylePair>,
    tag_focused: Option<RawStylePair>,
    tag_unfocused: Option<RawStylePair>,
    tag_occupied: Option<RawStylePair>,
    tag_urgent: Option<RawStylePair>,
    tag_empty: Option<RawStylePair>,
}

fn merge_and_validate(raw: RawBarConfig) -> Result<BarConfig, WeirError> {
    let mut cfg = BarConfig::default();

    if let Some(position) = raw.position {
        cfg.position = position.into();
    }

    if let Some(height) = raw.height {
        if height == 0 {
            return Err(WeirError::ConfigValidation(
                "height 必须大于 0（若需自动推导高度请省略该字段）".to_string(),
            ));
        }
        cfg.height = Some(height);
    }

    if let Some(margin) = raw.margin {
        cfg.margin = BarMargin {
            top: validate_margin("margin.top", margin.top.unwrap_or(0))?,
            right: validate_margin("margin.right", margin.right.unwrap_or(0))?,
            bottom: validate_margin("margin.bottom", margin.bottom.unwrap_or(0))?,
            left: validate_margin("margin.left", margin.left.unwrap_or(0))?,
        };
    }

    if let Some(font_family) = raw.font_family {
        if font_family.trim().is_empty() {
            return Err(WeirError::ConfigValidation(
                "font_family 不能为空字符串（若使用系统默认字体请省略该字段）".to_string(),
            ));
        }
        cfg.font_family = Some(font_family);
    }

    if let Some(font_size) = raw.font_size {
        if !font_size.is_finite() || font_size <= 0.0 {
            return Err(WeirError::ConfigValidation(format!(
                "font_size 必须为大于 0 的有限浮点数，实际为 {font_size}"
            )));
        }
        cfg.font_size = font_size;
    }

    if let Some(vertical_padding) = raw.vertical_padding {
        cfg.vertical_padding = vertical_padding;
    }
    if let Some(tag_padding_x) = raw.tag_padding_x {
        cfg.tag_padding_x = tag_padding_x;
    }
    if let Some(section_padding_x) = raw.section_padding_x {
        cfg.section_padding_x = section_padding_x;
    }

    if let Some(tag_labels) = raw.tag_labels {
        if tag_labels.is_empty() || tag_labels.len() > 32 {
            return Err(WeirError::ConfigValidation(format!(
                "tag_labels 数量必须在 1–32 之间，实际为 {}",
                tag_labels.len()
            )));
        }
        if tag_labels.iter().any(|label| label.is_empty()) {
            return Err(WeirError::ConfigValidation(
                "tag_labels 中的标签文本不能为空字符串".to_string(),
            ));
        }
        cfg.tag_labels = tag_labels;
    }

    if let Some(hide_empty_tags) = raw.hide_empty_tags {
        cfg.hide_empty_tags = hide_empty_tags;
    }

    if let Some(aliases) = raw.layout_aliases {
        validate_alias_map("layout_aliases", &aliases)?;
        cfg.layout_aliases = aliases;
    }

    if let Some(aliases) = raw.mode_aliases {
        validate_alias_map("mode_aliases", &aliases)?;
        cfg.mode_aliases = aliases;
    }

    if let Some(outputs) = raw.outputs {
        if outputs.is_empty() {
            return Err(WeirError::ConfigValidation(
                "outputs 不能为空列表（若允许全部 Output 请省略该字段）".to_string(),
            ));
        }
        validate_output_names("outputs", &outputs)?;
        cfg.outputs.include = outputs;
    }

    if let Some(exclude_outputs) = raw.exclude_outputs {
        validate_output_names("exclude_outputs", &exclude_outputs)?;
        cfg.outputs.exclude = exclude_outputs;
    }

    if let Some(mirror_focus) = raw.mirror_focus {
        cfg.mirror_focus = mirror_focus;
    }

    if let Some(fifo) = raw.fifo {
        let fifo_path = PathBuf::from(fifo);
        validate_fifo_path(&fifo_path)?;
        cfg.fifo = Some(fifo_path);
    }

    if let Some(status_eof) = raw.status_eof {
        cfg.status_eof = status_eof.into();
    }
    if let Some(status_markup) = raw.status_markup {
        cfg.status_markup = status_markup;
    }

    if let Some(sections) = raw.sections {
        cfg.sections = SectionsConfig {
            tags: sections.tags.unwrap_or(cfg.sections.tags),
            layout: sections.layout.unwrap_or(cfg.sections.layout),
            mode: sections.mode.unwrap_or(cfg.sections.mode),
            title: sections.title.unwrap_or(cfg.sections.title),
            status: sections.status.unwrap_or(cfg.sections.status),
        };
    }

    if let Some(pointer) = raw.pointer {
        cfg.pointer = merge_pointer_config(cfg.pointer, pointer)?;
    }

    if let Some(theme) = raw.theme {
        cfg.theme = merge_theme(cfg.theme, theme)?;
    }

    Ok(cfg)
}

fn merge_pointer_config(
    mut base: PointerConfig,
    raw: RawPointerConfig,
) -> Result<PointerConfig, WeirError> {
    if let Some(zone) = raw.tags {
        base.tags = merge_zone_bindings("pointer.tags", zone)?;
    }
    if let Some(zone) = raw.layout {
        base.layout = merge_zone_bindings("pointer.layout", zone)?;
    }
    if let Some(zone) = raw.mode {
        base.mode = merge_zone_bindings("pointer.mode", zone)?;
    }
    if let Some(zone) = raw.title {
        base.title = merge_zone_bindings("pointer.title", zone)?;
    }
    if let Some(zone) = raw.status {
        base.status = merge_zone_bindings("pointer.status", zone)?;
    }
    if let Some(zone) = raw.empty {
        base.empty = merge_zone_bindings("pointer.empty", zone)?;
    }
    Ok(base)
}

fn merge_zone_bindings(prefix: &str, raw: RawZoneBindings) -> Result<ZoneBindings, WeirError> {
    Ok(ZoneBindings {
        left: parse_optional_binding(&format!("{prefix}.left"), raw.left)?,
        middle: parse_optional_binding(&format!("{prefix}.middle"), raw.middle)?,
        right: parse_optional_binding(&format!("{prefix}.right"), raw.right)?,
        scroll_up: parse_optional_binding(&format!("{prefix}.scroll_up"), raw.scroll_up)?,
        scroll_down: parse_optional_binding(&format!("{prefix}.scroll_down"), raw.scroll_down)?,
    })
}

fn parse_optional_binding(
    field: &str,
    raw: Option<RawPointerBinding>,
) -> Result<PointerBinding, WeirError> {
    let Some(binding) = raw else {
        return Ok(PointerBinding::Default);
    };
    match binding {
        RawPointerBinding::Keyword(keyword) => {
            if keyword == "none" {
                Ok(PointerBinding::Disabled)
            } else {
                Err(WeirError::ConfigValidation(format!(
                    "{field} 字符串配置仅支持 \"none\"，实际为 \"{keyword}\""
                )))
            }
        }
        RawPointerBinding::Table(table) => match (table.river, table.exec) {
            (Some(river), None) => Ok(PointerBinding::Custom(ActionSpec::River(
                validate_river_args(field, river)?,
            ))),
            (None, Some(exec)) => Ok(PointerBinding::Custom(ActionSpec::Exec(
                validate_exec_command(field, exec)?,
            ))),
            (Some(_), Some(_)) => Err(WeirError::ConfigValidation(format!(
                "{field} 不能同时指定 river 与 exec"
            ))),
            (None, None) => Err(WeirError::ConfigValidation(format!(
                "{field} 必须指定 river 或 exec 字段"
            ))),
        },
    }
}

fn validate_river_args(field: &str, input: RawCommandInput) -> Result<Vec<String>, WeirError> {
    let args = match input {
        RawCommandInput::String(text) => text.split_whitespace().map(str::to_string).collect(),
        RawCommandInput::List(items) => items,
    };
    validate_non_empty_args(field, "river", &args)?;
    Ok(args)
}

fn validate_exec_command(field: &str, input: RawCommandInput) -> Result<ExecCommand, WeirError> {
    match input {
        RawCommandInput::String(cmd) => {
            if cmd.trim().is_empty() {
                return Err(WeirError::ConfigValidation(format!(
                    "{field}.exec 命令字符串不能为空"
                )));
            }
            if let Some(placeholder) = find_known_pointer_placeholder(&cmd) {
                let key = placeholder.as_str();
                return Err(WeirError::ConfigValidation(format!(
                    "{field}.exec 字符串形式禁止包含占位符 {{{key}}}，请改用数组形式以防命令注入（例如 [\"cmd\", \"{{{key}}}\"] 或 [\"sh\", \"-c\", \"... \\\"$1\\\"\", \"_\", \"{{{key}}}\"]）"
                )));
            }
            Ok(ExecCommand::Shell(cmd))
        }
        RawCommandInput::List(items) => {
            validate_non_empty_args(field, "exec", &items)?;
            Ok(ExecCommand::Argv(items))
        }
    }
}

fn validate_non_empty_args(field: &str, kind: &str, args: &[String]) -> Result<(), WeirError> {
    if args.is_empty() {
        return Err(WeirError::ConfigValidation(format!(
            "{field}.{kind} 参数列表不能为空"
        )));
    }
    if args.first().is_some_and(|first| first.trim().is_empty()) {
        return Err(WeirError::ConfigValidation(format!(
            "{field}.{kind} 首项命令名不能为空字符串"
        )));
    }
    Ok(())
}

/// 校验 **Output** 名称列表非空白字符串（供 TOML 配置解析与 CLI `--output` 共用）。
pub fn validate_output_names(field: &str, names: &[String]) -> Result<(), WeirError> {
    if names.iter().any(|name| name.trim().is_empty()) {
        return Err(WeirError::ConfigValidation(format!(
            "{field} 中的 Output 名称不能为空字符串"
        )));
    }
    Ok(())
}

fn validate_alias_map(field: &str, aliases: &BTreeMap<String, String>) -> Result<(), WeirError> {
    if aliases.keys().any(|key| key.trim().is_empty()) {
        return Err(WeirError::ConfigValidation(format!(
            "{field} 中的原始名称键不能为空字符串"
        )));
    }
    Ok(())
}

/// 校验非空 FIFO 路径（供 TOML 配置解析与 CLI `--fifo` 覆写共用）。
pub(crate) fn validate_fifo_path(path: &Path) -> Result<(), WeirError> {
    if path.to_string_lossy().trim().is_empty() {
        return Err(WeirError::ConfigValidation(
            "fifo 路径不能为空字符串（若使用 stdin 请省略该字段）".to_string(),
        ));
    }
    Ok(())
}

fn validate_margin(field: &str, value: u32) -> Result<u32, WeirError> {
    if i32::try_from(value).is_err() {
        return Err(WeirError::ConfigValidation(format!(
            "{field} 超出 Wayland i32 有效范围: {value}"
        )));
    }
    Ok(value)
}

fn merge_theme(mut base: ThemeConfig, raw: RawThemeConfig) -> Result<ThemeConfig, WeirError> {
    if let Some(bar_bg) = raw.bar_bg.as_deref() {
        base.bar_bg = parse_hex_color(bar_bg)?;
    }
    if let Some(bar_fg) = raw.bar_fg.as_deref() {
        base.bar_fg = parse_hex_color(bar_fg)?;
    }
    if let Some(bg) = raw.bar_focused_bg.as_deref() {
        base.bar_focused_bg = Some(parse_hex_color(bg)?);
    }
    if let Some(fg) = raw.bar_focused_fg.as_deref() {
        base.bar_focused_fg = Some(parse_hex_color(fg)?);
    }
    if let Some(bg) = raw.bar_unfocused_bg.as_deref() {
        base.bar_unfocused_bg = Some(parse_hex_color(bg)?);
    }
    if let Some(fg) = raw.bar_unfocused_fg.as_deref() {
        base.bar_unfocused_fg = Some(parse_hex_color(fg)?);
    }
    if let Some(pair) = raw.layout {
        base.layout = merge_section_style(base.layout, pair)?;
    }
    if let Some(pair) = raw.mode {
        base.mode = merge_section_style(base.mode, pair)?;
    }
    if let Some(pair) = raw.title {
        base.title = merge_section_style(base.title, pair)?;
    }
    if let Some(pair) = raw.status {
        base.status = merge_section_style(base.status, pair)?;
    }
    if let Some(pair) = raw.tag_focused {
        base.tag_focused = merge_style_pair(base.tag_focused, pair)?;
    }
    if let Some(pair) = raw.tag_unfocused {
        base.tag_unfocused = merge_style_pair(base.tag_unfocused, pair)?;
    }
    if let Some(pair) = raw.tag_occupied {
        base.tag_occupied = merge_style_pair(base.tag_occupied, pair)?;
    }
    if let Some(pair) = raw.tag_urgent {
        base.tag_urgent = merge_style_pair(base.tag_urgent, pair)?;
    }
    if let Some(pair) = raw.tag_empty {
        base.tag_empty = merge_style_pair(base.tag_empty, pair)?;
    }
    Ok(base)
}

fn merge_style_pair(mut base: StylePair, raw: RawStylePair) -> Result<StylePair, WeirError> {
    if let Some(fg) = raw.fg.as_deref() {
        base.fg = parse_hex_color(fg)?;
    }
    if let Some(bg) = raw.bg.as_deref() {
        base.bg = parse_hex_color(bg)?;
    }
    Ok(base)
}

fn merge_section_style(
    mut base: SectionStyle,
    raw: RawStylePair,
) -> Result<SectionStyle, WeirError> {
    if let Some(fg) = raw.fg.as_deref() {
        base.fg = Some(parse_hex_color(fg)?);
    }
    if let Some(bg) = raw.bg.as_deref() {
        base.bg = Some(parse_hex_color(bg)?);
    }
    Ok(base)
}
