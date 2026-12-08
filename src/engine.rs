//! Core Bar Engine：负责状态归约与不可变 `BarFrame` 构建。

use std::collections::HashMap;

use crate::model::{
    BarConfig, BarFrame, CompositorEvent, LayoutSection, OutputId, Rect, TagMask, TagNumber,
    TagSlot, TagVisualState,
};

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
}

impl BarEngine {
    /// 使用指定配置创建引擎实例。
    #[must_use]
    pub fn new(config: BarConfig) -> Self {
        Self {
            config,
            outputs: HashMap::new(),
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
        let mut cursor_x = 0u32;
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
                tags.push(self.build_tag_slot(
                    number,
                    label.clone(),
                    visual_state,
                    &mut cursor_x,
                    (width, height),
                    measurer,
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
                tags.push(self.build_tag_slot(
                    number,
                    raw_num.to_string(),
                    visual_state,
                    &mut cursor_x,
                    (width, height),
                    measurer,
                ));
            }
        }

        let layout = if self.config.sections.layout {
            state
                .layout_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(|name| {
                    let text_width = measurer.measure_text_width(name, &self.config);
                    let bounds = allocate_section_bounds(
                        &mut cursor_x,
                        width,
                        height,
                        text_width,
                        self.config.section_padding_x,
                    );
                    LayoutSection {
                        text: name.to_string(),
                        bounds,
                    }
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
        })
    }

    fn build_tag_slot(
        &self,
        number: TagNumber,
        label: String,
        state: TagVisualState,
        cursor_x: &mut u32,
        bar_size: (u32, u32),
        measurer: &mut dyn TextMeasurer,
    ) -> TagSlot {
        let (total_width, height) = bar_size;
        let text_width = measurer.measure_text_width(&label, &self.config);
        let bounds = allocate_section_bounds(
            cursor_x,
            total_width,
            height,
            text_width,
            self.config.tag_padding_x,
        );
        TagSlot {
            number,
            label,
            state,
            bounds,
        }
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
