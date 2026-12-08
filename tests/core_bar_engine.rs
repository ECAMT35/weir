//! Core Bar Engine 公共接缝集成测试（不依赖 Wayland 合成器）。

use weir::engine::{BarEngine, TextMeasurer};
use weir::model::{BarConfig, CompositorEvent, OutputId, TagMask, TagNumber, TagVisualState};

struct FixedWidthMeasurer {
    char_width: u32,
}

impl TextMeasurer for FixedWidthMeasurer {
    fn measure_text_width(&mut self, text: &str, _config: &BarConfig) -> u32 {
        (text.chars().count() as u32) * self.char_width
    }
}

#[test]
fn maps_default_tags_four_states_and_layout_name() {
    let mut engine = BarEngine::new(BarConfig::default());
    let output = OutputId(1);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };

    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: output,
        tags: TagMask(1 << 0), // Tag 1 聚焦
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: output,
        view_tags: vec![
            TagMask(1 << 0), // Tag 1 同时包含窗口
            TagMask(1 << 2), // Tag 3 已占用
            TagMask(1 << 4), // Tag 5 已占用且处于紧急状态
        ],
    });
    engine.apply_event(CompositorEvent::OutputUrgentTags {
        output_id: output,
        tags: TagMask(1 << 4), // Tag 5 紧急
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("rivertile".to_string()),
    });

    let frame = engine
        .build_frame(output, 1280, 26, &mut measurer)
        .expect("output should produce a BarFrame");

    assert_eq!(frame.output_id, output);
    assert_eq!(frame.width, 1280);
    assert_eq!(frame.height, 26);
    assert_eq!(frame.tags.len(), 9);

    let state_of = |n: u8| {
        let num = TagNumber::new(n).expect("valid tag");
        frame
            .tags
            .iter()
            .find(|slot| slot.number == num)
            .expect("tag slot present")
            .state
    };

    assert_eq!(state_of(1), TagVisualState::Focused);
    assert_eq!(state_of(2), TagVisualState::Empty);
    assert_eq!(state_of(3), TagVisualState::Occupied);
    assert_eq!(state_of(4), TagVisualState::Empty);
    assert_eq!(state_of(5), TagVisualState::Urgent);
    for n in 6..=9 {
        assert_eq!(state_of(n), TagVisualState::Empty);
    }

    let layout = frame.layout.expect("layout section should exist");
    assert_eq!(layout.text, "rivertile");

    // 验证各标签及 Layout 边界矩形按序不重叠且在 Bar 范围内
    let mut prev_right = 0i32;
    for slot in &frame.tags {
        assert_eq!(slot.bounds.y, 0);
        assert_eq!(slot.bounds.height, 26);
        assert!(slot.bounds.width > 0);
        assert!(slot.bounds.x >= prev_right);
        prev_right = slot.bounds.x + slot.bounds.width as i32;
    }
    assert!(layout.bounds.x >= prev_right);
    assert_eq!(layout.bounds.height, 26);
    assert!(layout.bounds.width > 0);
}

#[test]
fn isolates_outputs_and_handles_layout_clear_and_output_removal() {
    let mut engine = BarEngine::new(BarConfig::default());
    let out_a = OutputId(10);
    let out_b = OutputId(20);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };

    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_a });
    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_b });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_a,
        tags: TagMask(1 << 1), // Tag 2 聚焦
    });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_b,
        tags: TagMask(1 << 7), // Tag 8 聚焦
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: out_a,
        name: Some("rivercarro".to_string()),
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: out_a,
        name: None,
    });

    let frame_a = engine
        .build_frame(out_a, 800, 24, &mut measurer)
        .expect("output A frame");
    let frame_b = engine
        .build_frame(out_b, 800, 24, &mut measurer)
        .expect("output B frame");

    assert_eq!(frame_a.tags[1].state, TagVisualState::Focused);
    assert_eq!(frame_a.tags[7].state, TagVisualState::Empty);
    assert!(frame_a.layout.is_none());

    assert_eq!(frame_b.tags[1].state, TagVisualState::Empty);
    assert_eq!(frame_b.tags[7].state, TagVisualState::Focused);

    engine.apply_event(CompositorEvent::OutputRemoved { output_id: out_a });
    assert!(engine.build_frame(out_a, 800, 24, &mut measurer).is_none());
    assert!(engine.build_frame(out_b, 800, 24, &mut measurer).is_some());
}

#[test]
fn hides_empty_default_tags_and_appends_active_high_tags_10_to_32() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let output = OutputId(1);

    // 场景 A：默认 9 个 Tag，关闭 hide_empty_tags，高位 Tag 10（聚焦）与 Tag 32（紧急）自动追加
    let mut engine = BarEngine::new(BarConfig::default());
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: output,
        tags: TagMask(1 << 9), // Tag 10
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: output,
        view_tags: vec![TagMask(1 << 11)], // Tag 12 占用
    });
    engine.apply_event(CompositorEvent::OutputUrgentTags {
        output_id: output,
        tags: TagMask(1 << 31), // Tag 32 紧急
    });

    let frame = engine
        .build_frame(output, 1280, 26, &mut measurer)
        .expect("frame should exist");
    let numbers: Vec<u8> = frame.tags.iter().map(|t| t.number.get()).collect();
    assert_eq!(numbers, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 32]);
    assert_eq!(frame.tags[9].label, "10");
    assert_eq!(frame.tags[9].state, TagVisualState::Focused);
    assert_eq!(frame.tags[10].label, "12");
    assert_eq!(frame.tags[10].state, TagVisualState::Occupied);
    assert_eq!(frame.tags[11].label, "32");
    assert_eq!(frame.tags[11].state, TagVisualState::Urgent);

    // 场景 B：自定义 4 个 Tag 图标并开启 hide_empty_tags，仅显示激活的默认 Tag 与高位 Tag
    let custom_cfg = BarConfig {
        tag_labels: vec![
            "󰣇".to_string(),
            "󰈹".to_string(),
            "".to_string(),
            "".to_string(),
        ],
        hide_empty_tags: true,
        ..BarConfig::default()
    };
    engine.update_config(custom_cfg);
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: output,
        tags: TagMask(1 << 1), // Tag 2
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: output,
        view_tags: vec![TagMask(1 << 4), TagMask(1 << 11)], // Tag 5（高于自定义数量4）与 Tag 12
    });
    engine.apply_event(CompositorEvent::OutputUrgentTags {
        output_id: output,
        tags: TagMask(1 << 31), // Tag 32
    });

    let filtered = engine
        .build_frame(output, 1280, 26, &mut measurer)
        .expect("filtered frame should exist");
    let filtered_summary: Vec<(u8, String, TagVisualState)> = filtered
        .tags
        .iter()
        .map(|t| (t.number.get(), t.label.clone(), t.state))
        .collect();
    assert_eq!(
        filtered_summary,
        vec![
            (2, "󰈹".to_string(), TagVisualState::Focused),
            (5, "5".to_string(), TagVisualState::Occupied),
            (12, "12".to_string(), TagVisualState::Occupied),
            (32, "32".to_string(), TagVisualState::Urgent),
        ]
    );
}

#[test]
fn toggles_sections_and_applies_hot_reloaded_config() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let output = OutputId(1);
    let mut cfg = BarConfig::default();
    cfg.sections.layout = false;
    cfg.sections.tags = false;

    let mut engine = BarEngine::new(cfg);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("rivertile".to_string()),
    });

    let hidden = engine
        .build_frame(output, 800, 24, &mut measurer)
        .expect("frame should exist");
    assert!(hidden.tags.is_empty());
    assert!(hidden.layout.is_none());

    // 热重载恢复区块显隐
    let restored = BarConfig {
        tag_labels: vec!["A".to_string(), "B".to_string()],
        ..BarConfig::default()
    };
    engine.update_config(restored);

    let shown = engine
        .build_frame(output, 800, 24, &mut measurer)
        .expect("frame should exist");
    assert_eq!(shown.tags.len(), 2);
    assert_eq!(shown.tags[0].label, "A");
    assert_eq!(
        shown.layout.as_ref().map(|l| l.text.as_str()),
        Some("rivertile")
    );
}
