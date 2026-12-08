//! Core Bar Engine 公共接缝集成测试（不依赖 Wayland 合成器）。

use weir::engine::{BarEngine, TextMeasurer};
use weir::model::{
    BarConfig, Color, CompositorEvent, OutputId, StatusEofPolicy, StatusSegment, TagMask,
    TagNumber, TagVisualState,
};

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

#[test]
fn updates_deduplicates_right_aligns_and_applies_eof_policy_for_status_line() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let output = OutputId(1);
    let cfg = BarConfig::default();
    let pad = cfg.section_padding_x;

    let mut engine = BarEngine::new(cfg);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });

    // 初始空状态重复空行或 EOF 不触发重绘
    assert!(!engine.update_status_line(""));
    assert!(!engine.handle_status_eof());

    // 首次推入有效 StatusLine 触发重绘并右对齐
    assert!(engine.update_status_line("cpu 12%"));
    assert_eq!(engine.status_line(), Some("cpu 12%"));
    // 相同内容不触发重绘
    assert!(!engine.update_status_line("cpu 12%"));

    let frame = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    let status = frame.status.expect("status section should exist");
    assert_eq!(status.text, "cpu 12%");
    let expected_w = ("cpu 12%".chars().count() as u32) * 8 + pad * 2;
    assert_eq!(status.bounds.width, expected_w);
    assert_eq!(status.bounds.x + status.bounds.width as i32, 800);
    assert_eq!(status.bounds.y, 0);
    assert_eq!(status.bounds.height, 26);

    // 默认 Clear 策略：EOF 清空并触发重绘，再次 EOF 不重复重绘
    assert!(engine.handle_status_eof());
    assert_eq!(engine.status_line(), None);
    let cleared = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    assert!(cleared.status.is_none());
    assert!(!engine.handle_status_eof());

    // Retain 策略：EOF 保留最后快照且不触发重绘
    let retain_cfg = BarConfig {
        status_eof: StatusEofPolicy::Retain,
        ..BarConfig::default()
    };
    engine.update_config(retain_cfg);
    assert!(engine.update_status_line("mem 42%"));
    assert!(!engine.handle_status_eof());
    assert_eq!(engine.status_line(), Some("mem 42%"));
    let retained = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    assert_eq!(
        retained.status.as_ref().map(|s| s.text.as_str()),
        Some("mem 42%")
    );

    // 禁用 sections.status 时不触发重绘但保留最新快照，重新开启后立即恢复
    let mut hidden_cfg = engine.config().clone();
    hidden_cfg.sections.status = false;
    engine.update_config(hidden_cfg);
    assert!(!engine.update_status_line("net up"));
    let hidden_frame = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    assert!(hidden_frame.status.is_none());

    let mut shown_cfg = engine.config().clone();
    shown_cfg.sections.status = true;
    engine.update_config(shown_cfg);
    let restored_frame = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    assert_eq!(
        restored_frame.status.as_ref().map(|s| s.text.as_str()),
        Some("net up")
    );
}

#[test]
fn protects_tags_from_being_overlapped_by_status_line_on_narrow_bar() {
    let mut measurer = FixedWidthMeasurer { char_width: 10 };
    let output = OutputId(1);
    let cfg = BarConfig {
        tag_labels: vec!["1".into(), "2".into(), "3".into()],
        tag_padding_x: 5,
        section_padding_x: 5,
        ..BarConfig::default()
    };
    // 每个 Tag 宽 = 10 + 5*2 = 20，3 个 Tag 共占 0..60
    let mut engine = BarEngine::new(cfg);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("rivertile".into()),
    });
    engine.update_status_line("very-long-status-line");

    let frame = engine
        .build_frame(output, 100, 24, &mut measurer)
        .expect("frame should exist");
    let tags_right = frame
        .tags
        .last()
        .map(|t| t.bounds.x + t.bounds.width as i32)
        .unwrap_or(0);
    assert_eq!(tags_right, 60);

    let status = frame.status.expect("remaining 40px should hold status");
    assert!(status.bounds.x >= tags_right);
    assert_eq!(status.bounds.x + status.bounds.width as i32, 100);
    if let Some(layout) = frame.layout {
        assert!(layout.bounds.x + layout.bounds.width as i32 <= status.bounds.x);
    }
}

#[test]
fn parses_inline_markup_fg_bg_reset_and_measures_visible_width_only() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let output = OutputId(1);
    let cfg = BarConfig::default();
    let default_fg = cfg.theme.bar_fg;
    let pad = cfg.section_padding_x;

    let mut engine = BarEngine::new(cfg);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    let raw = "^fg(#ff0000)CPU^d ^bg(#11223380)^fg(#aabbccdd)42%^d";
    assert!(engine.update_status_line(raw));

    let frame = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    let status = frame.status.expect("status section should exist");
    assert_eq!(status.text, raw);
    assert_eq!(
        status.segments(),
        vec![
            StatusSegment {
                text: "CPU",
                fg: Color::rgb(0xff, 0x00, 0x00),
                bg: None,
            },
            StatusSegment {
                text: " ",
                fg: default_fg,
                bg: None,
            },
            StatusSegment {
                text: "42%",
                fg: Color::rgba(0xaa, 0xbb, 0xcc, 0xdd),
                bg: Some(Color::rgba(0x11, 0x22, 0x33, 0x80)),
            },
        ]
    );

    // 可见文本为 "CPU 42%"（7 个字符），不应计入标记语法字符宽度
    assert_eq!(status.bounds.width, 7 * 8 + pad * 2);
}

#[test]
fn escapes_double_caret_falls_back_on_malformed_or_ca_and_honors_markup_toggle() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let output = OutputId(1);
    let mut cfg = BarConfig::default();
    let default_fg = cfg.theme.bar_fg;

    let mut engine = BarEngine::new(cfg.clone());
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });

    // 1. 转义 ^^ 与混合样式，以及未知 ^ / ^ca(...) / 残缺色值回退
    let raw = "^ca(1,rm -rf /)100^^% ^fg(#zzzzzz)bad ^fg(#123^fg(#00ff00)ok^d ^";
    assert!(engine.update_status_line(raw));
    let frame = engine
        .build_frame(output, 1600, 26, &mut measurer)
        .expect("frame should exist");
    let status = frame.status.expect("status section should exist");
    assert_eq!(
        status.segments(),
        vec![
            StatusSegment {
                text: "^ca(1,rm -rf /)100^",
                fg: default_fg,
                bg: None,
            },
            StatusSegment {
                text: "% ^fg(#zzzzzz)bad ^fg(#123",
                fg: default_fg,
                bg: None,
            },
            StatusSegment {
                text: "ok",
                fg: Color::rgb(0x00, 0xff, 0x00),
                bg: None,
            },
            StatusSegment {
                text: " ^",
                fg: default_fg,
                bg: None,
            },
        ]
    );

    // 2. 仅包含样式指令而无可见文本时，不生成空占位 StatusSection
    assert!(engine.update_status_line("^fg(#ff0000)^bg(#00ff00)^d"));
    let empty_visible = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    assert!(empty_visible.status.is_none());

    // 3. 关闭 status_markup 后，整行（含 ^^ 与 ^fg/^ca）原样作为单个默认样式 StatusSegment
    cfg.status_markup = false;
    engine.update_config(cfg);
    let verbatim_raw = "^fg(#ff0000)CPU^d ^^ ^ca(1,cmd)click";
    assert!(engine.update_status_line(verbatim_raw));
    let raw_frame = engine
        .build_frame(output, 800, 26, &mut measurer)
        .expect("frame should exist");
    let raw_status = raw_frame.status.expect("status section should exist");
    assert_eq!(
        raw_status.segments(),
        vec![StatusSegment {
            text: verbatim_raw,
            fg: default_fg,
            bg: None,
        }]
    );
}
