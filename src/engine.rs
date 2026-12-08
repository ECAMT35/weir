//! Core Bar Engine：负责状态归约与不可变 `BarFrame` 构建。

use std::collections::{BTreeMap, HashMap};

use crate::model::{
    BarConfig, BarFrame, CompositorEvent, LayoutSection, ModeSection, OutputId, Rect, SeatId,
    StatusEofPolicy, StatusSection, TagMask, TagNumber, TagSlot, TagVisualState, TitleSection,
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
    focused_tags: TagMask,
    occupied_tags: TagMask,
    urgent_tags: TagMask,
    layout_name: Option<String>,
}

/// 单个 **Seat** 的焦点与交互模式状态快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SeatState {
    focused_output: Option<OutputId>,
    focused_view: String,
    mode: String,
}

/// 独立于 Wayland 连接状态的核心状态栏引擎。
#[derive(Debug)]
pub struct BarEngine {
    config: BarConfig,
    outputs: HashMap<OutputId, OutputState>,
    seats: BTreeMap<SeatId, SeatState>,
    status_line: Option<String>,
}

impl BarEngine {
    /// 使用指定配置创建引擎实例。
    #[must_use]
    pub fn new(config: BarConfig) -> Self {
        Self {
            config,
            outputs: HashMap::new(),
            seats: BTreeMap::new(),
            status_line: None,
        }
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
    pub fn is_output_focused(&self, output_id: OutputId) -> bool {
        self.focused_seat_for(output_id).is_some()
    }

    fn focused_seat_for(&self, output_id: OutputId) -> Option<&SeatState> {
        self.seats
            .values()
            .find(|seat| seat.focused_output == Some(output_id))
    }

    /// 归约一条来自合成器的状态事件。
    pub fn apply_event(&mut self, event: CompositorEvent) {
        match event {
            CompositorEvent::OutputAdded { output_id } => {
                self.outputs.entry(output_id).or_default();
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
            }
            CompositorEvent::SeatFocusedOutput { seat_id, output_id } => {
                self.seats.entry(seat_id).or_default().focused_output = Some(output_id);
            }
            CompositorEvent::SeatUnfocusedOutput { seat_id, output_id } => {
                let seat = self.seats.entry(seat_id).or_default();
                if seat.focused_output == Some(output_id) {
                    seat.focused_output = None;
                }
            }
            CompositorEvent::SeatFocusedView { seat_id, title } => {
                self.seats.entry(seat_id).or_default().focused_view = title;
            }
            CompositorEvent::SeatMode { seat_id, name } => {
                self.seats.entry(seat_id).or_default().mode = name;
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

        let mut layout = if self.config.sections.layout {
            state
                .layout_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .and_then(|name| {
                    let bounds = layout_cursor.allocate_text_section(
                        &self.config,
                        name,
                        self.config.section_padding_x,
                    );
                    (bounds.width > 0).then(|| LayoutSection {
                        text: name.to_string(),
                        bounds,
                    })
                })
        } else {
            None
        };

        let mut mode = if self.config.sections.mode {
            focused_seat
                .map(|seat| seat.mode.as_str())
                .filter(|name| !name.is_empty())
                .and_then(|name| {
                    let bounds = layout_cursor.allocate_text_section(
                        &self.config,
                        name,
                        self.config.section_padding_x,
                    );
                    (bounds.width > 0).then(|| ModeSection {
                        text: name.to_string(),
                        bounds,
                    })
                })
        } else {
            None
        };

        let status = if self.config.sections.status {
            self.status_line
                .as_deref()
                .filter(|text| !text.is_empty())
                .and_then(|text| {
                    let mut segment_slices = Vec::new();
                    let mut text_width = 0u32;
                    scan_status_segments(
                        text,
                        self.config.theme.bar_fg,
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

        if let Some(layout_sec) = layout.as_mut()
            && !clamp_section_to_right_limit(&mut layout_sec.bounds, right_start)
        {
            layout = None;
        }
        if let Some(mode_sec) = mode.as_mut()
            && !clamp_section_to_right_limit(&mut mode_sec.bounds, right_start)
        {
            mode = None;
        }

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
            focused_seat
                .map(|seat| seat.focused_view.as_str())
                .filter(|raw| !raw.is_empty())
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
}

/// 将左侧文本区块（`Layout` / `Mode`）裁剪到 `right_limit` 之前；若无剩余宽度则返回 `false`。
fn clamp_section_to_right_limit(bounds: &mut Rect, right_limit: u32) -> bool {
    let start_x = u32::try_from(bounds.x).unwrap_or(0);
    if start_x >= right_limit {
        bounds.width = 0;
        return false;
    }
    bounds.width = bounds.width.min(right_limit - start_x);
    bounds.width > 0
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
