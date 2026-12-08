//! Core Bar Engine：负责状态归约与不可变 `BarFrame` 构建。

use std::collections::HashMap;

use crate::model::{
    BarConfig, BarFrame, CompositorEvent, LayoutSection, OutputId, Rect, StatusEofPolicy,
    StatusSection, StatusSegmentSlice, TagMask, TagNumber, TagSlot, TagVisualState,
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

/// 独立于 Wayland 连接状态的核心状态栏引擎。
#[derive(Debug)]
pub struct BarEngine {
    config: BarConfig,
    outputs: HashMap<OutputId, OutputState>,
    status_line: Option<String>,
}

impl BarEngine {
    /// 使用指定配置创建引擎实例。
    #[must_use]
    pub fn new(config: BarConfig) -> Self {
        Self {
            config,
            outputs: HashMap::new(),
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

    /// 归约一条来自合成器的状态事件。
    pub fn apply_event(&mut self, event: CompositorEvent) {
        match event {
            CompositorEvent::OutputAdded { output_id } => {
                self.outputs.entry(output_id).or_default();
            }
            CompositorEvent::OutputRemoved { output_id } => {
                self.outputs.remove(&output_id);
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

        let mut layout = if self.config.sections.layout {
            state
                .layout_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(|name| LayoutSection {
                    text: name.to_string(),
                    bounds: layout_cursor.allocate_text_section(
                        &self.config,
                        name,
                        self.config.section_padding_x,
                    ),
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
                        |start, end, fg, bg| {
                            let seg_text = &text[start..end];
                            text_width = text_width.saturating_add(
                                layout_cursor
                                    .measurer
                                    .measure_text_width(seg_text, &self.config),
                            );
                            segment_slices.push(StatusSegmentSlice { start, end, fg, bg });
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
                    if let Some(layout_sec) = layout.as_mut() {
                        let layout_x = u32::try_from(layout_sec.bounds.x).unwrap_or(0);
                        let max_layout_w = status_x.saturating_sub(layout_x);
                        layout_sec.bounds.width = layout_sec.bounds.width.min(max_layout_w);
                    }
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

        Some(BarFrame {
            output_id,
            width,
            height,
            tags,
            layout,
            status,
        })
    }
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
