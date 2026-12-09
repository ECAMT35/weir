//! Core Bar Engine：负责状态归约与不可变 `BarFrame` 构建。

use std::collections::{BTreeMap, HashMap};

use crate::model::{
    ActionSpec, BarConfig, BarFrame, BarHitTarget, CompositorEvent, ExecCommand, LayoutSection,
    ModeSection, OutputId, PointerAction, PointerBinding, PointerButton, Rect, RiverCommand,
    SeatId, StatusEofPolicy, StatusSection, TagMask, TagNumber, TagSlot, TagVisualState,
    TitleSection,
};
use crate::status_markup::scan_status_segments;

/// 文本宽度测量抽象（供纯逻辑引擎在不绑定真实渲染器时计算布局边界）。
pub trait TextMeasurer {
    /// 测量给定文本在当前配置下的逻辑像素宽度（向上取整）。
    fn measure_text_width(&mut self, text: &str, config: &BarConfig) -> u32;
}

/// 单个 **Output** 的合成器状态快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OutputState {
    name: Option<String>,
    focused_tags: TagMask,
    occupied_tags: TagMask,
    urgent_tags: TagMask,
    layout_name: Option<String>,
}

/// 单个 **Seat** 的焦点与交互模式状态快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SeatState {
    focused_output: Option<OutputId>,
    focused_view: Option<String>,
    mode: Option<String>,
}

/// 独立于 Wayland 连接状态的核心状态栏引擎。
#[derive(Debug)]
pub struct BarEngine {
    config: BarConfig,
    output_override: Vec<String>,
    outputs: HashMap<OutputId, OutputState>,
    seats: BTreeMap<SeatId, SeatState>,
    last_active_seat: Option<SeatId>,
    status_line: Option<String>,
}

impl BarEngine {
    /// 使用指定配置创建引擎实例。
    #[must_use]
    pub fn new(config: BarConfig) -> Self {
        Self {
            config,
            output_override: Vec::new(),
            outputs: HashMap::new(),
            seats: BTreeMap::new(),
            last_active_seat: None,
            status_line: None,
        }
    }

    /// 设置 CLI `--output` 覆写白名单（非空时优先于配置中的白名单/黑名单过滤规则）。
    pub fn set_output_override(&mut self, outputs: Vec<String>) {
        self.output_override = outputs;
    }

    /// 判断指定 **Output** 是否已注册且通过当前生效的输出过滤规则。
    #[must_use]
    pub fn is_output_allowed(&self, output_id: OutputId) -> bool {
        let Some(state) = self.outputs.get(&output_id) else {
            return false;
        };
        let name = state.name.as_deref();
        if !self.output_override.is_empty() {
            return name.is_some_and(|n| self.output_override.iter().any(|item| item == n));
        }
        self.config.outputs.allows(name)
    }

    /// 返回当前生效配置。
    #[must_use]
    pub fn config(&self) -> &BarConfig {
        &self.config
    }

    /// 替换当前生效配置（用于运行时热重载）。
    pub fn update_config(&mut self, config: BarConfig) {
        self.config = config;
    }

    /// 返回当前最新的 **StatusLine** 快照（空值返回 `None`）。
    #[must_use]
    pub fn status_line(&self) -> Option<&str> {
        self.status_line.as_deref()
    }

    /// 更新 **StatusLine** 快照；仅当显示可见内容实际发生变化时返回 `true` 以触发重绘。
    pub fn update_status_line(&mut self, line: &str) -> bool {
        let next = (!line.is_empty()).then(|| line.to_string());
        if self.status_line == next {
            return false;
        }
        self.status_line = next;
        self.config.sections.status
    }

    /// 处理输入流 EOF（或 FIFO 写端关闭），按配置的 `status_eof` 策略决定清空或保留快照。
    ///
    /// 返回是否需要触发重绘。
    pub fn handle_status_eof(&mut self) -> bool {
        match self.config.status_eof {
            StatusEofPolicy::Clear => {
                let had_status = self.status_line.take().is_some();
                had_status && self.config.sections.status
            }
            StatusEofPolicy::Retain => false,
        }
    }

    /// 查询指定 **Output** 当前是否持有至少一个 **Seat** 的焦点。
    #[must_use]
    pub(crate) fn is_output_focused(&self, output_id: OutputId) -> bool {
        self.focused_seat_for(output_id).is_some()
    }

    fn focused_seat_for(&self, output_id: OutputId) -> Option<&SeatState> {
        self.seats
            .values()
            .find(|seat| seat.focused_output == Some(output_id))
    }

    fn display_seat_for(&self, output_id: OutputId) -> Option<&SeatState> {
        self.focused_seat_for(output_id).or_else(|| {
            self.config
                .mirror_focus
                .then(|| self.mirror_seat())
                .flatten()
        })
    }

    fn mirror_seat(&self) -> Option<&SeatState> {
        self.last_active_seat
            .and_then(|id| self.seats.get(&id))
            .filter(|seat| seat.focused_output.is_some())
            .or_else(|| {
                self.seats
                    .values()
                    .find(|seat| seat.focused_output.is_some())
            })
            .or_else(|| self.last_active_seat.and_then(|id| self.seats.get(&id)))
            .or_else(|| self.seats.values().next())
    }

    fn update_seat_and_track_active(
        &mut self,
        seat_id: SeatId,
        update: impl FnOnce(&mut SeatState),
    ) {
        let seat = self.seats.entry(seat_id).or_default();
        update(seat);
        if seat.focused_output.is_some() || self.last_active_seat.is_none() {
            self.last_active_seat = Some(seat_id);
        }
    }

    /// 归约一条来自合成器的状态事件。
    pub fn apply_event(&mut self, event: CompositorEvent) {
        match event {
            CompositorEvent::OutputAdded { output_id } => {
                self.outputs.entry(output_id).or_default();
            }
            CompositorEvent::OutputName { output_id, name } => {
                self.outputs.entry(output_id).or_default().name = name;
            }
            CompositorEvent::OutputRemoved { output_id } => {
                self.outputs.remove(&output_id);
                for seat in self.seats.values_mut() {
                    if seat.focused_output == Some(output_id) {
                        seat.focused_output = None;
                    }
                }
            }
            CompositorEvent::OutputFocusedTags { output_id, tags } => {
                self.outputs.entry(output_id).or_default().focused_tags = tags;
            }
            CompositorEvent::OutputViewTags {
                output_id,
                view_tags,
            } => {
                self.outputs.entry(output_id).or_default().occupied_tags =
                    TagMask::union_all(&view_tags);
            }
            CompositorEvent::OutputUrgentTags { output_id, tags } => {
                self.outputs.entry(output_id).or_default().urgent_tags = tags;
            }
            CompositorEvent::OutputLayoutName { output_id, name } => {
                self.outputs.entry(output_id).or_default().layout_name = name;
            }
            CompositorEvent::SeatAdded { seat_id } => {
                self.seats.entry(seat_id).or_default();
            }
            CompositorEvent::SeatRemoved { seat_id } => {
                self.seats.remove(&seat_id);
                if self.last_active_seat == Some(seat_id) {
                    self.last_active_seat = None;
                }
            }
            CompositorEvent::SeatFocusedOutput { seat_id, output_id } => {
                self.seats.entry(seat_id).or_default().focused_output = Some(output_id);
                self.last_active_seat = Some(seat_id);
            }
            CompositorEvent::SeatUnfocusedOutput { seat_id, output_id } => {
                let seat = self.seats.entry(seat_id).or_default();
                if seat.focused_output == Some(output_id) {
                    seat.focused_output = None;
                }
            }
            CompositorEvent::SeatFocusedView { seat_id, title } => {
                self.update_seat_and_track_active(seat_id, |seat| {
                    seat.focused_view = (!title.is_empty()).then_some(title);
                });
            }
            CompositorEvent::SeatMode { seat_id, name } => {
                self.update_seat_and_track_active(seat_id, |seat| {
                    seat.mode = (!name.is_empty()).then_some(name);
                });
            }
        }
    }

    /// 为指定 **Output** 构建不可变布局帧。
    pub fn build_frame(
        &self,
        output_id: OutputId,
        width: u32,
        height: u32,
        measurer: &mut dyn TextMeasurer,
    ) -> Option<BarFrame> {
        if !self.is_output_allowed(output_id) {
            return None;
        }
        let state = self.outputs.get(&output_id)?;
        let mut layout_cursor = FrameLayoutCursor {
            cursor_x: 0,
            total_width: width,
            height,
            measurer,
        };
        let mut tags = Vec::new();

        if self.config.sections.tags {
            for (idx, label) in self.config.tag_labels.iter().enumerate() {
                let Some(number) = u8::try_from(idx + 1).ok().and_then(TagNumber::new) else {
                    break;
                };
                let visual_state = resolve_tag_state(state, number);
                if self.config.hide_empty_tags && visual_state == TagVisualState::Empty {
                    continue;
                }
                tags.push(layout_cursor.build_tag_slot(
                    &self.config,
                    number,
                    label.clone(),
                    visual_state,
                ));
            }

            let high_start = self.config.tag_labels.len().saturating_add(1);
            for raw_num in high_start..=32 {
                let Some(number) = u8::try_from(raw_num).ok().and_then(TagNumber::new) else {
                    break;
                };
                let visual_state = resolve_tag_state(state, number);
                if visual_state == TagVisualState::Empty {
                    continue;
                }
                tags.push(layout_cursor.build_tag_slot(
                    &self.config,
                    number,
                    raw_num.to_string(),
                    visual_state,
                ));
            }
        }

        let tags_right = layout_cursor.cursor_x;
        let focused_seat = self.focused_seat_for(output_id);
        let focused = focused_seat.is_some();
        let display_seat = self.display_seat_for(output_id);

        let layout_label = BarConfig::resolve_display_label(
            &self.config.layout_aliases,
            state.layout_name.as_deref(),
        );
        let mut layout = allocate_left_section(
            self.config.sections.layout,
            layout_label,
            &mut layout_cursor,
            &self.config,
            |text, bounds| LayoutSection { text, bounds },
        );

        let mode_label = BarConfig::resolve_display_label(
            &self.config.mode_aliases,
            display_seat.and_then(|seat| seat.mode.as_deref()),
        );
        let mut mode = allocate_left_section(
            self.config.sections.mode,
            mode_label,
            &mut layout_cursor,
            &self.config,
            |text, bounds| ModeSection { text, bounds },
        );

        let default_status_fg = self
            .config
            .theme
            .effective_section_fg(self.config.theme.status, focused);

        let status = if self.config.sections.status {
            self.status_line
                .as_deref()
                .filter(|text| !text.is_empty())
                .and_then(|text| {
                    let mut segment_slices = Vec::new();
                    let mut text_width = 0u32;
                    scan_status_segments(
                        text,
                        default_status_fg,
                        self.config.status_markup,
                        |slice| {
                            let seg_text = &text[slice.start..slice.end];
                            text_width = text_width.saturating_add(
                                layout_cursor
                                    .measurer
                                    .measure_text_width(seg_text, &self.config),
                            );
                            segment_slices.push(slice);
                        },
                    );
                    if segment_slices.is_empty() {
                        return None;
                    }
                    let desired_width =
                        text_width.saturating_add(self.config.section_padding_x.saturating_mul(2));
                    let max_status_width = width.saturating_sub(tags_right);
                    let status_width = desired_width.min(max_status_width);
                    if status_width == 0 {
                        return None;
                    }
                    let status_x = width.saturating_sub(status_width);
                    Some(StatusSection::new(
                        text.to_string(),
                        Rect {
                            x: i32::try_from(status_x).unwrap_or(i32::MAX),
                            y: 0,
                            width: status_width,
                            height,
                        },
                        segment_slices,
                    ))
                })
        } else {
            None
        };

        let right_start = status
            .as_ref()
            .and_then(|sec| u32::try_from(sec.bounds.x).ok())
            .unwrap_or(width);

        clamp_optional_section(&mut layout, right_start, |sec| &mut sec.bounds);
        clamp_optional_section(&mut mode, right_start, |sec| &mut sec.bounds);

        let left_end = mode
            .as_ref()
            .map(|m| m.bounds)
            .or_else(|| layout.as_ref().map(|l| l.bounds))
            .map_or(tags_right, |rect| {
                u32::try_from(rect.x)
                    .unwrap_or(0)
                    .saturating_add(rect.width)
            });

        let available_title_width = right_start.saturating_sub(left_end);
        let pad_x2 = self.config.section_padding_x.saturating_mul(2);
        let max_title_text_width = available_title_width.saturating_sub(pad_x2);

        let title = if self.config.sections.title && max_title_text_width > 0 {
            display_seat
                .and_then(|seat| seat.focused_view.as_deref())
                .and_then(|raw| {
                    fit_title_to_width(
                        raw,
                        max_title_text_width,
                        &self.config,
                        layout_cursor.measurer,
                    )
                    .map(|(fitted, text_width)| {
                        let title_width =
                            text_width.saturating_add(pad_x2).min(available_title_width);
                        TitleSection {
                            text: fitted,
                            bounds: Rect {
                                x: i32::try_from(left_end).unwrap_or(i32::MAX),
                                y: 0,
                                width: title_width,
                                height,
                            },
                        }
                    })
                })
        } else {
            None
        };

        Some(BarFrame {
            output_id,
            width,
            height,
            focused,
            tags,
            layout,
            mode,
            title,
            status,
        })
    }

    /// 处理指定 **Bar** 布局帧上的指针点击或滚轮事件，返回待执行的控制动作。
    #[must_use]
    pub fn handle_pointer(
        &self,
        frame: &BarFrame,
        seat_id: SeatId,
        x: i32,
        y: i32,
        button: PointerButton,
    ) -> Option<PointerAction> {
        let target = frame.hit_test(x, y)?;
        let output = self.outputs.get(&frame.output_id)?;
        let seat = self.seats.get(&seat_id);
        let binding = self.config.pointer.zone(target.zone()).get(button);

        match binding {
            PointerBinding::Disabled => None,
            PointerBinding::Default => {
                self.resolve_default_pointer_action(frame, output, seat, target, button)
            }
            PointerBinding::Custom(spec) => Some(
                self.resolve_custom_pointer_action(frame, output, seat_id, target, button, spec),
            ),
        }
    }

    fn resolve_custom_pointer_action(
        &self,
        frame: &BarFrame,
        output: &OutputState,
        seat_id: SeatId,
        target: BarHitTarget,
        button: PointerButton,
        spec: &ActionSpec,
    ) -> PointerAction {
        let display_seat = self.display_seat_for(frame.output_id);
        let (tag_str, tag_mask_str, tag_label) = match target {
            BarHitTarget::Tag(tag) => (
                tag.get().to_string(),
                TagMask::from_tag(tag).0.to_string(),
                frame
                    .tags
                    .iter()
                    .find(|slot| slot.number == tag)
                    .map_or("", |slot| slot.label.as_str()),
            ),
            _ => (String::new(), String::new(), ""),
        };

        let ctx = PlaceholderContext {
            tag: &tag_str,
            tag_mask: &tag_mask_str,
            tag_label,
            output: output.name.as_deref().unwrap_or(""),
            output_id: &frame.output_id.0.to_string(),
            seat_id: &seat_id.0.to_string(),
            layout: output.layout_name.as_deref().unwrap_or(""),
            mode: display_seat.and_then(|s| s.mode.as_deref()).unwrap_or(""),
            title: display_seat
                .and_then(|s| s.focused_view.as_deref())
                .unwrap_or(""),
            status: self.status_line.as_deref().unwrap_or(""),
            button: button.as_str(),
        };

        match spec {
            ActionSpec::River(args) => PointerAction::River(vec![RiverCommand {
                args: args
                    .iter()
                    .map(|arg| expand_placeholders(arg, &ctx))
                    .collect(),
            }]),
            ActionSpec::Exec(ExecCommand::Shell(cmd)) => {
                PointerAction::Exec(ExecCommand::Shell(expand_placeholders(cmd, &ctx)))
            }
            ActionSpec::Exec(ExecCommand::Argv(args)) => PointerAction::Exec(ExecCommand::Argv(
                args.iter()
                    .map(|arg| expand_placeholders(arg, &ctx))
                    .collect(),
            )),
        }
    }

    fn resolve_default_pointer_action(
        &self,
        frame: &BarFrame,
        output: &OutputState,
        seat: Option<&SeatState>,
        target: BarHitTarget,
        button: PointerButton,
    ) -> Option<PointerAction> {
        let BarHitTarget::Tag(tag) = target else {
            return None;
        };

        let tag_cmd = match button {
            PointerButton::Left => set_focused_tags_command(tag),
            PointerButton::Right => RiverCommand {
                args: vec![
                    "toggle-focused-tags".to_string(),
                    TagMask::from_tag(tag).0.to_string(),
                ],
            },
            PointerButton::ScrollUp | PointerButton::ScrollDown => {
                let delta = if button == PointerButton::ScrollUp {
                    -1
                } else {
                    1
                };
                let target_tag = cycle_visible_tag(&frame.tags, output.focused_tags, delta)?;
                set_focused_tags_command(target_tag)
            }
            PointerButton::Middle => return None,
        };

        let mut commands = Vec::new();
        let needs_focus_output = seat
            .and_then(|s| s.focused_output)
            .is_some_and(|focused_id| focused_id != frame.output_id);
        if needs_focus_output && let Some(name) = output.name.as_deref() {
            commands.push(RiverCommand {
                args: vec!["focus-output".to_string(), name.to_string()],
            });
        }
        commands.push(tag_cmd);
        Some(PointerAction::River(commands))
    }
}

struct PlaceholderContext<'a> {
    tag: &'a str,
    tag_mask: &'a str,
    tag_label: &'a str,
    output: &'a str,
    output_id: &'a str,
    seat_id: &'a str,
    layout: &'a str,
    mode: &'a str,
    title: &'a str,
    status: &'a str,
    button: &'a str,
}

impl PlaceholderContext<'_> {
    fn resolve(&self, key: &str) -> Option<&str> {
        match key {
            "tag" => Some(self.tag),
            "tag_mask" => Some(self.tag_mask),
            "tag_label" => Some(self.tag_label),
            "output" => Some(self.output),
            "output_id" => Some(self.output_id),
            "seat_id" => Some(self.seat_id),
            "layout" => Some(self.layout),
            "mode" => Some(self.mode),
            "title" => Some(self.title),
            "status" => Some(self.status),
            "button" => Some(self.button),
            _ => None,
        }
    }
}

/// 单遍替换已知 `{placeholder}` 占位符；未知 `{...}` 原样保留，且不对替换值二次展开。
fn expand_placeholders(template: &str, ctx: &PlaceholderContext<'_>) -> String {
    if !template.contains('{') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let key = &after_open[..close];
            if let Some(value) = ctx.resolve(key) {
                out.push_str(value);
            } else {
                out.push('{');
                out.push_str(key);
                out.push('}');
            }
            rest = &after_open[close + 1..];
        } else {
            out.push('{');
            out.push_str(after_open);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn set_focused_tags_command(tag: TagNumber) -> RiverCommand {
    RiverCommand {
        args: vec![
            "set-focused-tags".to_string(),
            TagMask::from_tag(tag).0.to_string(),
        ],
    }
}

/// 在可见 **Tag** 列表中按步长（`-1` 向前、`+1` 向后）轮询下一个目标 **Tag**。
fn cycle_visible_tag(tags: &[TagSlot], focused_tags: TagMask, delta: isize) -> Option<TagNumber> {
    if tags.is_empty() {
        return None;
    }
    let current_idx = tags
        .iter()
        .position(|slot| focused_tags.contains(slot.number));
    let len = tags.len();
    let next_idx = match current_idx {
        Some(idx) => {
            let shifted = (idx as isize + delta).rem_euclid(len as isize);
            shifted as usize
        }
        None if delta >= 0 => 0,
        None => len - 1,
    };
    Some(tags[next_idx].number)
}

/// 在左区游标处按开关与非空条件分配文本区块（用于 `Layout` 与 `Mode`）。
fn allocate_left_section<T>(
    enabled: bool,
    text: Option<&str>,
    cursor: &mut FrameLayoutCursor<'_>,
    config: &BarConfig,
    build: impl FnOnce(String, Rect) -> T,
) -> Option<T> {
    if !enabled {
        return None;
    }
    let name = text.filter(|value| !value.is_empty())?;
    let bounds = cursor.allocate_text_section(config, name, config.section_padding_x);
    (bounds.width > 0).then(|| build(name.to_string(), bounds))
}

/// 将左侧文本区块（`Layout` / `Mode`）裁剪到 `right_limit` 之前；若无剩余宽度则置空。
fn clamp_optional_section<T>(
    section: &mut Option<T>,
    right_limit: u32,
    bounds_of: impl FnOnce(&mut T) -> &mut Rect,
) {
    let Some(item) = section.as_mut() else {
        return;
    };
    let bounds = bounds_of(item);
    let start_x = u32::try_from(bounds.x).unwrap_or(0);
    if start_x >= right_limit {
        bounds.width = 0;
        *section = None;
        return;
    }
    bounds.width = bounds.width.min(right_limit - start_x);
    if bounds.width == 0 {
        *section = None;
    }
}

/// 在 UTF-8 字符边界上将标题适配到 `max_text_width` 内；超出时截断并追加 `...`。
fn fit_title_to_width(
    title: &str,
    max_text_width: u32,
    config: &BarConfig,
    measurer: &mut dyn TextMeasurer,
) -> Option<(String, u32)> {
    const ELLIPSIS: &str = "...";

    let full_width = measurer.measure_text_width(title, config);
    if full_width <= max_text_width {
        return Some((title.to_string(), full_width));
    }

    let ellipsis_width = measurer.measure_text_width(ELLIPSIS, config);
    if max_text_width < ellipsis_width {
        return None;
    }

    // 收集所有合法前缀切分字节偏移（包含 0，即仅显示 "..."），二分搜索最长合法前缀
    let prefix_ends: Vec<usize> = title.char_indices().map(|(idx, _)| idx).collect();
    let mut lo = 0usize;
    let mut hi = prefix_ends.len();
    let mut best_end = 0usize;
    let mut best_width = ellipsis_width;
    let mut candidate = String::with_capacity(title.len().min(128) + ELLIPSIS.len());

    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let end_byte = prefix_ends[mid];
        candidate.clear();
        candidate.push_str(&title[..end_byte]);
        candidate.push_str(ELLIPSIS);
        let candidate_width = measurer.measure_text_width(&candidate, config);
        if candidate_width <= max_text_width {
            best_end = end_byte;
            best_width = candidate_width;
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }

    candidate.clear();
    candidate.push_str(&title[..best_end]);
    candidate.push_str(ELLIPSIS);
    Some((candidate, best_width))
}

struct FrameLayoutCursor<'a> {
    cursor_x: u32,
    total_width: u32,
    height: u32,
    measurer: &'a mut dyn TextMeasurer,
}

impl FrameLayoutCursor<'_> {
    fn build_tag_slot(
        &mut self,
        config: &BarConfig,
        number: TagNumber,
        label: String,
        state: TagVisualState,
    ) -> TagSlot {
        let bounds = self.allocate_text_section(config, &label, config.tag_padding_x);
        TagSlot {
            number,
            label,
            state,
            bounds,
        }
    }

    fn allocate_text_section(&mut self, config: &BarConfig, text: &str, padding_x: u32) -> Rect {
        let text_width = self.measurer.measure_text_width(text, config);
        allocate_section_bounds(
            &mut self.cursor_x,
            self.total_width,
            self.height,
            text_width,
            padding_x,
        )
    }
}

/// 在水平游标处分配带左右内边距的区块边界，并将溢出宽度裁剪到可用剩余空间。
fn allocate_section_bounds(
    cursor_x: &mut u32,
    total_width: u32,
    height: u32,
    content_width: u32,
    padding_x: u32,
) -> Rect {
    let desired_width = content_width.saturating_add(padding_x.saturating_mul(2));
    let bounded_width = desired_width.min(total_width.saturating_sub(*cursor_x));
    let rect = Rect {
        x: i32::try_from(*cursor_x).unwrap_or(i32::MAX),
        y: 0,
        width: bounded_width,
        height,
    };
    *cursor_x = cursor_x.saturating_add(bounded_width);
    rect
}

/// 按 `Urgent > Focused > Occupied > Empty` 优先级解析 **Tag** 视觉状态。
fn resolve_tag_state(state: &OutputState, tag: TagNumber) -> TagVisualState {
    if state.urgent_tags.contains(tag) {
        TagVisualState::Urgent
    } else if state.focused_tags.contains(tag) {
        TagVisualState::Focused
    } else if state.occupied_tags.contains(tag) {
        TagVisualState::Occupied
    } else {
        TagVisualState::Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_tag_state_precedence_urgent_over_focused_over_occupied() {
        let t1 = TagNumber::new(1).expect("tag 1");
        let state = OutputState {
            name: None,
            focused_tags: TagMask::from_tag(t1),
            occupied_tags: TagMask::from_tag(t1),
            urgent_tags: TagMask::from_tag(t1),
            layout_name: None,
        };
        assert_eq!(resolve_tag_state(&state, t1), TagVisualState::Urgent);

        let focused_only = OutputState {
            urgent_tags: TagMask::EMPTY,
            ..state.clone()
        };
        assert_eq!(
            resolve_tag_state(&focused_only, t1),
            TagVisualState::Focused
        );

        let occupied_only = OutputState {
            focused_tags: TagMask::EMPTY,
            ..focused_only
        };
        assert_eq!(
            resolve_tag_state(&occupied_only, t1),
            TagVisualState::Occupied
        );

        let empty = OutputState::default();
        assert_eq!(resolve_tag_state(&empty, t1), TagVisualState::Empty);
    }
}
