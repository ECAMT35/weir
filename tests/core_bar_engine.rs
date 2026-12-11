//! Core Bar Engine 公共接缝集成测试（不依赖 Wayland 合成器）。

use weir::config::parse_config_str;
use weir::engine::{BarEngine, TextMeasurer};
use weir::model::{
    ActionSpec, BarConfig, BarHitTarget, Color, CompositorEvent, ExecCommand, OutputId,
    PointerAction, PointerBinding, PointerButton, RiverCommand, SeatId, StatusEofPolicy,
    StatusSegment, TagMask, TagNumber, TagVisualState,
};

struct FixedWidthMeasurer {
    char_width: u32,
}

impl TextMeasurer for FixedWidthMeasurer {
    fn measure_text_width(&mut self, text: &str, _config: &BarConfig) -> u32 {
        (text.chars().count() as u32) * self.char_width
    }
}

/// 模拟 ASCII 窄字符与 CJK/Emoji 宽字符混排的宽度测量器。
struct MixedWidthMeasurer {
    ascii_width: u32,
    wide_width: u32,
}

impl TextMeasurer for MixedWidthMeasurer {
    fn measure_text_width(&mut self, text: &str, _config: &BarConfig) -> u32 {
        text.chars()
            .map(|ch| {
                if ch.is_ascii() {
                    self.ascii_width
                } else {
                    self.wide_width
                }
            })
            .sum()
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

#[test]
fn displays_seat_mode_and_focused_title_only_on_focused_output_and_respects_section_toggles() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let out_a = OutputId(1);
    let out_b = OutputId(2);
    let seat = SeatId(10);
    let cfg = BarConfig::default();
    let pad = cfg.section_padding_x;

    let mut engine = BarEngine::new(cfg.clone());
    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_a });
    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_b });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: out_a,
        name: Some("rivertile".to_string()),
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: out_b,
        name: Some("rivertile".to_string()),
    });

    // Seat 聚焦 out_a，并推送 Mode 与焦点窗口标题
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out_a,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "normal".to_string(),
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Alacritty".to_string(),
    });

    let frame_a = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("out_a frame should exist");
    let frame_b = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame should exist");

    assert!(frame_a.focused);
    let layout_a = frame_a.layout.expect("layout on out_a");
    let mode_a = frame_a.mode.expect("mode on focused out_a");
    let title_a = frame_a.title.expect("title on focused out_a");
    assert_eq!(mode_a.text, "normal");
    assert_eq!(title_a.text, "Alacritty");
    assert_eq!(
        mode_a.bounds.x,
        layout_a.bounds.x + layout_a.bounds.width as i32
    );
    assert_eq!(mode_a.bounds.width, 6 * 8 + pad * 2);
    assert_eq!(
        title_a.bounds.x,
        mode_a.bounds.x + mode_a.bounds.width as i32
    );
    assert_eq!(title_a.bounds.width, 9 * 8 + pad * 2);

    // 未聚焦的 out_b 不展示 Mode 与焦点标题
    assert!(!frame_b.focused);
    assert!(frame_b.mode.is_none());
    assert!(frame_b.title.is_none());

    // 切换 Mode 并迁移焦点到 out_b（含乱序到达的 unfocused_output）
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "resize".to_string(),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out_b,
    });
    engine.apply_event(CompositorEvent::SeatUnfocusedOutput {
        seat_id: seat,
        output_id: out_a,
    });

    let after_a = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("out_a frame");
    let after_b = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame");
    assert!(!after_a.focused);
    assert!(after_a.mode.is_none());
    assert!(after_a.title.is_none());
    assert!(after_b.focused);
    assert_eq!(
        after_b.mode.as_ref().map(|m| m.text.as_str()),
        Some("resize")
    );
    assert_eq!(
        after_b.title.as_ref().map(|t| t.text.as_str()),
        Some("Alacritty")
    );

    // 配置隐藏 Mode 后仅保留标题，且标题紧接 Layout
    let mut no_mode_cfg = cfg.clone();
    no_mode_cfg.sections.mode = false;
    engine.update_config(no_mode_cfg);
    let no_mode_frame = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame");
    assert!(no_mode_frame.focused);
    assert!(no_mode_frame.mode.is_none());
    let layout_b = no_mode_frame.layout.expect("layout");
    let title_b = no_mode_frame.title.expect("title");
    assert_eq!(
        title_b.bounds.x,
        layout_b.bounds.x + layout_b.bounds.width as i32
    );

    // 配置隐藏 Title 后仅保留 Mode
    let mut no_title_cfg = cfg;
    no_title_cfg.sections.title = false;
    engine.update_config(no_title_cfg);
    let no_title_frame = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame");
    assert_eq!(
        no_title_frame.mode.as_ref().map(|m| m.text.as_str()),
        Some("resize")
    );
    assert!(no_title_frame.title.is_none());

    // 空标题/空 Mode 不生成空占位区块
    engine.update_config(BarConfig::default());
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: String::new(),
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: String::new(),
    });
    let empty_seat_frame = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame");
    assert!(empty_seat_frame.focused);
    assert!(empty_seat_frame.mode.is_none());
    assert!(empty_seat_frame.title.is_none());
}

#[test]
fn truncates_long_ascii_and_cjk_unicode_titles_within_remaining_budget() {
    let mut measurer = MixedWidthMeasurer {
        ascii_width: 8,
        wide_width: 16,
    };
    let output = OutputId(1);
    let seat = SeatId(1);
    let cfg = BarConfig {
        tag_labels: vec!["1".into(), "2".into()],
        tag_padding_x: 6,
        section_padding_x: 10,
        ..BarConfig::default()
    };
    // 2 个 Tag: 每个 8 + 12 = 20px -> 共 40px
    // Layout "tile": 4*8 + 20 = 52px -> 右边界 92px
    // Mode "normal": 6*8 + 20 = 68px -> 右边界 160px
    // Status "CPU 99%": 7*8 + 20 = 76px -> 占 324..400 (当总宽 400 时)
    // 剩余给 Title 总预算 = 324 - 160 = 164px，扣除左右 padding 20px -> 文本可用 144px
    let mut engine = BarEngine::new(cfg.clone());
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("tile".to_string()),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: output,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "normal".to_string(),
    });
    engine.update_status_line("CPU 99%");

    // 1. 混合 CJK 与 Emoji 超长标题：必须合法 UTF-8 截断且以 "..." 结尾，不侵入 Status
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "🦀终端项目设计文档与架构说明长标题".to_string(),
    });
    let frame = engine
        .build_frame(output, 400, 26, &mut measurer)
        .expect("frame should exist");
    let mode = frame.mode.as_ref().expect("mode should remain intact");
    let status = frame.status.as_ref().expect("status should remain intact");
    let title = frame.title.as_ref().expect("title should be present");

    assert_eq!(mode.bounds.x + mode.bounds.width as i32, 160);
    assert_eq!(status.bounds.x, 324);
    assert_eq!(title.bounds.x, 160);
    assert!(title.bounds.x + title.bounds.width as i32 <= status.bounds.x);
    assert!(title.text.ends_with("..."));
    // "..." 占 24px，剩余 120px 最多容纳 7 个宽字符 (7*16=112, 112+24=136 <= 144; 8*16+24=152 > 144)
    assert_eq!(title.text, "🦀终端项目设计...");
    assert!(measurer.measure_text_width(&title.text, &cfg) <= 144);

    // 2. 纯 ASCII 超长标题同样精确填满 144px（15 个 8px 字符 + "..." 24px = 144px）
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "0123456789abcdefghijklmnopqrstuvwxyz".to_string(),
    });
    let ascii_frame = engine
        .build_frame(output, 400, 26, &mut measurer)
        .expect("ascii frame");
    let ascii_title = ascii_frame.title.as_ref().expect("ascii title");
    assert_eq!(ascii_title.text, "0123456789abcde...");
    assert_eq!(measurer.measure_text_width(&ascii_title.text, &cfg), 144);

    // 2. 当剩余空间连 "..."（24px）+ padding（20px）= 44px 都放不下时，隐藏 Title 而不溢出
    // 左区 160px + 右区 76px = 236px，总宽 270px 时剩余 34px (< 44px)
    let tight_frame = engine
        .build_frame(output, 270, 26, &mut measurer)
        .expect("tight frame should exist");
    assert!(tight_frame.mode.is_some());
    assert!(tight_frame.status.is_some());
    assert!(tight_frame.title.is_none());
}

#[test]
fn preserves_tags_and_avoids_overlap_or_overflow_on_extreme_narrow_bars() {
    let mut measurer = FixedWidthMeasurer { char_width: 10 };
    let output = OutputId(1);
    let seat = SeatId(1);
    let cfg = BarConfig {
        tag_labels: vec!["1".into(), "2".into(), "3".into()],
        tag_padding_x: 5,
        section_padding_x: 5,
        ..BarConfig::default()
    };
    // 3 个 Tag 各宽 20px -> 0..60
    let mut engine = BarEngine::new(cfg);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("rivertile".to_string()),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: output,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "resize".to_string(),
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Long Window Title".to_string(),
    });
    engine.update_status_line("STATUS-LONG");

    // 场景 A：总宽 100px，Tags 占 60px，Status 占 40px（60..100），Layout/Mode/Title 不得覆盖 Tags 或 Status
    let narrow = engine
        .build_frame(output, 100, 24, &mut measurer)
        .expect("narrow frame");
    let tags_right = narrow
        .tags
        .last()
        .map_or(0, |t| t.bounds.x + t.bounds.width as i32);
    assert_eq!(tags_right, 60);
    let status = narrow.status.expect("status should occupy 60..100");
    assert_eq!(status.bounds.x, 60);
    assert_eq!(status.bounds.x + status.bounds.width as i32, 100);
    assert!(narrow.layout.is_none());
    assert!(narrow.mode.is_none());
    assert!(narrow.title.is_none());

    // 场景 B：总宽 130px，Tags 0..60，Status 120px 裁剪到 70px（60..130）或若 Status 更短（如 "OK" = 30px -> 100..130）
    // Layout 100px 与 Mode 70px 共同竞争 60..100，Mode 起点已在 100 之外应被安全裁剪掉
    engine.update_status_line("OK"); // 2*10 + 10 = 30px -> 100..130
    let partial = engine
        .build_frame(output, 130, 24, &mut measurer)
        .expect("partial frame");
    let partial_status = partial.status.expect("status at 100..130");
    assert_eq!(partial_status.bounds.x, 100);
    if let Some(layout) = partial.layout {
        assert_eq!(layout.bounds.x, 60);
        assert!(layout.bounds.x + layout.bounds.width as i32 <= partial_status.bounds.x);
    }
    if let Some(mode) = partial.mode {
        assert!(mode.bounds.x + mode.bounds.width as i32 <= partial_status.bounds.x);
    }
    assert!(partial.title.is_none());

    // 场景 C：总宽 45px，连 Tags 自身（60px）都超出 Bar 宽度：所有区块不得溢出 45px
    let ultra_narrow = engine
        .build_frame(output, 45, 24, &mut measurer)
        .expect("ultra narrow frame");
    for tag in &ultra_narrow.tags {
        assert!(tag.bounds.x >= 0);
        assert!(tag.bounds.x + tag.bounds.width as i32 <= 45);
    }
    assert!(ultra_narrow.layout.is_none());
    assert!(ultra_narrow.mode.is_none());
    assert!(ultra_narrow.title.is_none());
    assert!(ultra_narrow.status.is_none());
}

#[test]
fn filters_outputs_by_allowlist_denylist_and_cli_override() {
    use weir::model::OutputFilterConfig;

    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let out_dp = OutputId(1);
    let out_hdmi = OutputId(2);
    let out_edp = OutputId(3);
    let out_unnamed = OutputId(4);

    // 1. 配置白名单 + 黑名单：黑名单优先级高于白名单；未命名 Output 不匹配白名单
    let cfg = BarConfig {
        outputs: OutputFilterConfig {
            include: vec!["DP-1".into(), "HDMI-A-1".into()],
            exclude: vec!["HDMI-A-1".into()],
        },
        ..BarConfig::default()
    };

    let mut engine = BarEngine::new(cfg);
    for id in [out_dp, out_hdmi, out_edp, out_unnamed] {
        engine.apply_event(CompositorEvent::OutputAdded { output_id: id });
    }
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_dp,
        name: Some("DP-1".into()),
    });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_hdmi,
        name: Some("HDMI-A-1".into()),
    });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_edp,
        name: Some("eDP-1".into()),
    });

    assert!(engine.is_output_allowed(out_dp));
    assert!(!engine.is_output_allowed(out_hdmi));
    assert!(!engine.is_output_allowed(out_edp));
    assert!(!engine.is_output_allowed(out_unnamed));

    assert!(engine.build_frame(out_dp, 800, 26, &mut measurer).is_some());
    assert!(
        engine
            .build_frame(out_hdmi, 800, 26, &mut measurer)
            .is_none()
    );
    assert!(
        engine
            .build_frame(out_edp, 800, 26, &mut measurer)
            .is_none()
    );
    assert!(
        engine
            .build_frame(out_unnamed, 800, 26, &mut measurer)
            .is_none()
    );

    // 2. 运行期热更新 OutputName 后应立即重新允许或过滤
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_unnamed,
        name: Some("DP-1".into()),
    });
    assert!(engine.is_output_allowed(out_unnamed));
    assert!(
        engine
            .build_frame(out_unnamed, 800, 26, &mut measurer)
            .is_some()
    );

    // 3. CLI --output 覆写配置过滤（即使配置了黑名单也按 CLI 白名单生效）
    engine.set_output_override(vec!["HDMI-A-1".into(), "eDP-1".into()]);
    assert!(!engine.is_output_allowed(out_dp));
    assert!(engine.is_output_allowed(out_hdmi));
    assert!(engine.is_output_allowed(out_edp));
    assert!(engine.build_frame(out_dp, 800, 26, &mut measurer).is_none());
    assert!(
        engine
            .build_frame(out_hdmi, 800, 26, &mut measurer)
            .is_some()
    );
    assert!(
        engine
            .build_frame(out_edp, 800, 26, &mut measurer)
            .is_some()
    );

    // 4. 清空 CLI 覆写并热重载为仅黑名单配置：未命名与非黑名单 Output 均允许
    engine.set_output_override(Vec::new());
    let deny_only_cfg = BarConfig {
        outputs: OutputFilterConfig {
            include: Vec::new(),
            exclude: vec!["eDP-1".into()],
        },
        ..BarConfig::default()
    };
    engine.update_config(deny_only_cfg);
    assert!(engine.is_output_allowed(out_dp));
    assert!(engine.is_output_allowed(out_hdmi));
    assert!(!engine.is_output_allowed(out_edp));
}

#[test]
fn differentiates_multi_output_multi_seat_focus_supports_mirror_and_cleans_hotplug() {
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let out_a = OutputId(1);
    let out_b = OutputId(2);
    let out_c = OutputId(3);
    let out_d = OutputId(4);
    let seat_1 = SeatId(10);
    let seat_2 = SeatId(20);

    let mut engine = BarEngine::new(BarConfig::default());
    for (id, name, tag_idx, layout) in [
        (out_a, "DP-1", 0u8, "rivertile"),
        (out_b, "HDMI-A-1", 2u8, "rivercarro"),
        (out_c, "eDP-1", 4u8, "monocle"),
    ] {
        engine.apply_event(CompositorEvent::OutputAdded { output_id: id });
        engine.apply_event(CompositorEvent::OutputName {
            output_id: id,
            name: Some(name.into()),
        });
        engine.apply_event(CompositorEvent::OutputFocusedTags {
            output_id: id,
            tags: TagMask(1 << tag_idx),
        });
        engine.apply_event(CompositorEvent::OutputLayoutName {
            output_id: id,
            name: Some(layout.into()),
        });
    }
    engine.update_status_line("CPU 42%");

    // Seat 1 聚焦 out_a，Seat 2 聚焦 out_b，out_c 无焦点
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat_1,
        output_id: out_a,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat_1,
        name: "normal".into(),
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat_1,
        title: "Alacritty".into(),
    });

    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat_2,
        output_id: out_b,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat_2,
        name: "resize".into(),
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat_2,
        title: "Neovim".into(),
    });

    // 1. 默认关闭 mirror_focus：各 Bar 展示自身 Tag/Layout 并镜像 StatusLine，仅焦点 Output 展示对应 Seat 的 Mode 与标题
    let fa = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("out_a frame");
    let fb = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame");
    let fc = engine
        .build_frame(out_c, 1280, 26, &mut measurer)
        .expect("out_c frame");

    assert!(fa.focused);
    assert_eq!(fa.tags[0].state, TagVisualState::Focused);
    assert_eq!(
        fa.layout.as_ref().map(|l| l.text.as_str()),
        Some("rivertile")
    );
    assert_eq!(fa.mode.as_ref().map(|m| m.text.as_str()), Some("normal"));
    assert_eq!(
        fa.title.as_ref().map(|t| t.text.as_str()),
        Some("Alacritty")
    );
    assert_eq!(fa.status.as_ref().map(|s| s.text.as_str()), Some("CPU 42%"));

    assert!(fb.focused);
    assert_eq!(fb.tags[2].state, TagVisualState::Focused);
    assert_eq!(
        fb.layout.as_ref().map(|l| l.text.as_str()),
        Some("rivercarro")
    );
    assert_eq!(fb.mode.as_ref().map(|m| m.text.as_str()), Some("resize"));
    assert_eq!(fb.title.as_ref().map(|t| t.text.as_str()), Some("Neovim"));
    assert_eq!(fb.status.as_ref().map(|s| s.text.as_str()), Some("CPU 42%"));

    assert!(!fc.focused);
    assert_eq!(fc.tags[4].state, TagVisualState::Focused);
    assert_eq!(fc.layout.as_ref().map(|l| l.text.as_str()), Some("monocle"));
    assert!(fc.mode.is_none());
    assert!(fc.title.is_none());
    assert_eq!(fc.status.as_ref().map(|s| s.text.as_str()), Some("CPU 42%"));

    // 2. 开启 mirror_focus：非焦点 out_c 保持 focused=false 与自身 Tag/Layout，同时镜像当前活动 Seat 的 Mode 与标题
    let mirror_cfg = BarConfig {
        mirror_focus: true,
        ..BarConfig::default()
    };
    engine.update_config(mirror_cfg);

    let ma = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("mirrored out_a");
    let mb = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("mirrored out_b");
    let mc = engine
        .build_frame(out_c, 1280, 26, &mut measurer)
        .expect("mirrored out_c");

    assert!(ma.focused);
    assert_eq!(ma.mode.as_ref().map(|m| m.text.as_str()), Some("normal"));
    assert_eq!(
        ma.title.as_ref().map(|t| t.text.as_str()),
        Some("Alacritty")
    );

    assert!(mb.focused);
    assert_eq!(mb.mode.as_ref().map(|m| m.text.as_str()), Some("resize"));
    assert_eq!(mb.title.as_ref().map(|t| t.text.as_str()), Some("Neovim"));

    assert!(!mc.focused);
    assert_eq!(mc.tags[4].state, TagVisualState::Focused);
    assert_eq!(mc.layout.as_ref().map(|l| l.text.as_str()), Some("monocle"));
    assert_eq!(mc.mode.as_ref().map(|m| m.text.as_str()), Some("resize"));
    assert_eq!(mc.title.as_ref().map(|t| t.text.as_str()), Some("Neovim"));

    // 3. 热拔出 out_b 后清理其状态与 Seat 2 焦点归属；镜像回退至仍持有焦点的 Seat 1
    engine.apply_event(CompositorEvent::OutputRemoved { output_id: out_b });
    assert!(engine.build_frame(out_b, 1280, 26, &mut measurer).is_none());

    let mc_after_unplug = engine
        .build_frame(out_c, 1280, 26, &mut measurer)
        .expect("out_c after out_b unplug");
    assert!(!mc_after_unplug.focused);
    assert_eq!(
        mc_after_unplug.mode.as_ref().map(|m| m.text.as_str()),
        Some("normal")
    );
    assert_eq!(
        mc_after_unplug.title.as_ref().map(|t| t.text.as_str()),
        Some("Alacritty")
    );

    // 4. 热插入新 Output out_d：立即共享 StatusLine 并可接收焦点迁移
    engine.update_config(BarConfig::default());
    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_d });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_d,
        name: Some("DP-2".into()),
    });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_d,
        tags: TagMask(1 << 1),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat_2,
        output_id: out_d,
    });

    let fd = engine
        .build_frame(out_d, 1280, 26, &mut measurer)
        .expect("hotplugged out_d frame");
    assert!(fd.focused);
    assert_eq!(fd.tags[1].state, TagVisualState::Focused);
    assert_eq!(fd.mode.as_ref().map(|m| m.text.as_str()), Some("resize"));
    assert_eq!(fd.title.as_ref().map(|t| t.text.as_str()), Some("Neovim"));
    assert_eq!(fd.status.as_ref().map(|s| s.text.as_str()), Some("CPU 42%"));
}

#[test]
fn maps_hit_bounds_and_default_tag_pointer_actions_across_outputs() {
    let mut engine = BarEngine::new(BarConfig::default());
    let out_a = OutputId(1);
    let out_b = OutputId(2);
    let seat_1 = SeatId(10);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };

    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_a });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_a,
        name: Some("DP-1".into()),
    });
    engine.apply_event(CompositorEvent::OutputAdded { output_id: out_b });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out_b,
        name: Some("HDMI-A-1".into()),
    });

    engine.apply_event(CompositorEvent::SeatAdded { seat_id: seat_1 });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat_1,
        output_id: out_a,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat_1,
        name: "normal".into(),
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat_1,
        title: "Terminal".into(),
    });

    // out_a 上包含默认 1–9 与高位动态 Tag 12，当前聚焦 Tag 9
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_a,
        tags: TagMask(1 << 8),
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: out_a,
        view_tags: vec![TagMask(1 << 11)],
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: out_a,
        name: Some("rivertile".into()),
    });
    engine.update_status_line("RAM 4G");

    let frame_a = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("out_a frame");

    // 1. 验证各分区精确命中矩形及空白间隙/越界不命中
    assert_eq!(frame_a.tags.len(), 10);
    let tag3_bounds = frame_a.tags[2].bounds;
    let tag12_slot = frame_a.tags.last().expect("high tag 12");
    assert_eq!(tag12_slot.number, TagNumber::new(12).expect("tag 12"));

    assert_eq!(
        frame_a.hit_test(tag3_bounds.x, 0),
        Some(BarHitTarget::Tag(TagNumber::new(3).expect("tag 3")))
    );
    // 半开区间边界：右边界点 x + width 属于相邻区块而非当前区块
    assert_eq!(
        frame_a.hit_test(tag3_bounds.x + tag3_bounds.width as i32, 0),
        Some(BarHitTarget::Tag(TagNumber::new(4).expect("tag 4")))
    );
    assert_eq!(
        frame_a.hit_test(tag12_slot.bounds.x + 1, 12),
        Some(BarHitTarget::Tag(TagNumber::new(12).expect("tag 12")))
    );

    let layout_bounds = frame_a.layout.as_ref().expect("layout").bounds;
    let mode_bounds = frame_a.mode.as_ref().expect("mode").bounds;
    let title_bounds = frame_a.title.as_ref().expect("title").bounds;
    let status_bounds = frame_a.status.as_ref().expect("status").bounds;

    assert_eq!(
        frame_a.hit_test(layout_bounds.x + 2, 10),
        Some(BarHitTarget::Layout)
    );
    assert_eq!(
        frame_a.hit_test(mode_bounds.x + 2, 10),
        Some(BarHitTarget::Mode)
    );
    assert_eq!(
        frame_a.hit_test(title_bounds.x + 2, 10),
        Some(BarHitTarget::Title)
    );
    assert_eq!(
        frame_a.hit_test(status_bounds.x + 2, 10),
        Some(BarHitTarget::Status)
    );

    // 标题与右侧 StatusLine 之间的留白命中 Empty 分区；表面外坐标不命中任何分区
    let gap_x = title_bounds.x + title_bounds.width as i32 + 5;
    assert!(gap_x < status_bounds.x);
    assert_eq!(frame_a.hit_test(gap_x, 10), Some(BarHitTarget::Empty));
    assert_eq!(frame_a.hit_test(-1, 10), None);
    assert_eq!(frame_a.hit_test(10, 26), None);
    assert_eq!(frame_a.hit_test(1280, 10), None);

    // 2. 默认 Tag 左键聚焦、右键反选、中键无操作
    assert_eq!(
        engine.handle_pointer(&frame_a, seat_1, tag3_bounds.x + 1, 5, PointerButton::Left),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-focused-tags".into(), "4".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(
            &frame_a,
            seat_1,
            tag12_slot.bounds.x + 1,
            5,
            PointerButton::Left
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-focused-tags".into(), "2048".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame_a, seat_1, tag3_bounds.x + 1, 5, PointerButton::Right),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["toggle-focused-tags".into(), "4".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(
            &frame_a,
            seat_1,
            tag3_bounds.x + 1,
            5,
            PointerButton::Middle
        ),
        None
    );

    // 3. 滚轮前后轮询（包含高位动态 Tag 与首尾回绕）
    assert_eq!(
        engine.handle_pointer(
            &frame_a,
            seat_1,
            tag3_bounds.x + 1,
            5,
            PointerButton::ScrollDown
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-focused-tags".into(), "2048".into()],
        }]))
    );

    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_a,
        tags: TagMask(1 << 11),
    });
    let frame_a_tag12 = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("out_a tag12 frame");
    assert_eq!(
        engine.handle_pointer(
            &frame_a_tag12,
            seat_1,
            tag3_bounds.x + 1,
            5,
            PointerButton::ScrollDown
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-focused-tags".into(), "1".into()],
        }]))
    );

    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_a,
        tags: TagMask(1 << 0),
    });
    let frame_a_tag1 = engine
        .build_frame(out_a, 1280, 26, &mut measurer)
        .expect("out_a tag1 frame");
    assert_eq!(
        engine.handle_pointer(
            &frame_a_tag1,
            seat_1,
            tag3_bounds.x + 1,
            5,
            PointerButton::ScrollUp
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-focused-tags".into(), "2048".into()],
        }]))
    );

    // 4. 默认 Empty 左键触发 zoom（其它按键无操作）；多屏跨屏点击同样先 focus-output
    assert_eq!(
        engine.handle_pointer(&frame_a, seat_1, gap_x, 10, PointerButton::Left),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["zoom".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame_a, seat_1, gap_x, 10, PointerButton::Right),
        None
    );
    assert_eq!(
        engine.handle_pointer(&frame_a, seat_1, gap_x, 10, PointerButton::Middle),
        None
    );

    // 5. 多 Output 跨屏点击：Seat 1 当前聚焦 out_a，点击 out_b 时先 focus-output 再切换 Tag 或 zoom
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out_b,
        tags: TagMask(1 << 0),
    });
    let frame_b = engine
        .build_frame(out_b, 1280, 26, &mut measurer)
        .expect("out_b frame");
    let tag2_b = frame_b.tags[1].bounds;
    assert_eq!(
        engine.handle_pointer(&frame_b, seat_1, tag2_b.x + 1, 5, PointerButton::Left),
        Some(PointerAction::River(vec![
            RiverCommand {
                args: vec!["focus-output".into(), "HDMI-A-1".into()],
            },
            RiverCommand {
                args: vec!["set-focused-tags".into(), "2".into()],
            },
        ]))
    );
    let empty_x_b = frame_b.tags.last().expect("tag 9").bounds.x + 60;
    assert_eq!(
        engine.handle_pointer(&frame_b, seat_1, empty_x_b, 5, PointerButton::Left),
        Some(PointerAction::River(vec![
            RiverCommand {
                args: vec!["focus-output".into(), "HDMI-A-1".into()],
            },
            RiverCommand {
                args: vec!["zoom".into()],
            },
        ]))
    );
}

#[test]
fn resolves_custom_zone_bindings_none_overrides_and_single_pass_placeholders() {
    let toml = r##"
hide_empty_tags = true
tag_labels = ["󰣇", "󰈹", ""]

[pointer.tags]
left = { river = ["set-view-tags", "{tag_mask}"] }
right = "none"
middle = { exec = ["notify-send", "Tag {tag} ({tag_label})", "{output}:{seat_id}:{button}"] }

[pointer.layout]
left = { river = ["send-layout-cmd", "{layout}", "main-location next"] }
scroll_up = { river = ["send-layout-cmd", "{layout}", "main-ratio +0.05"] }

[pointer.mode]
right = { river = ["enter-mode", "normal"] }

[pointer.title]
left = { exec = ["echo-title", "{title}", "{unknown_brace}"] }

[pointer.status]
left = { exec = "awk '{print $1}'" }
right = { exec = ["sh", "-c", "notify-send \"$1\" \"$2\"", "_", "{status}", "{output}"] }
scroll_down = { river = ["spawn", "foot"] }

[pointer.empty]
left = { river = ["focus-view", "next"] }
scroll_up = { river = ["focus-view", "previous"] }
right = "none"
"##;

    let config = parse_config_str(toml).expect("valid config");
    let mut engine = BarEngine::new(config);
    let out = OutputId(7);
    let seat = SeatId(42);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };

    engine.apply_event(CompositorEvent::OutputAdded { output_id: out });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: out,
        name: Some("DP-3".into()),
    });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: out,
        tags: TagMask(1 << 0),
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: out,
        view_tags: vec![TagMask(1 << 2), TagMask(1 << 10)], // Tag 1, Tag 3, Tag 11 可见
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: out,
        name: Some("rivertile".into()),
    });
    engine.apply_event(CompositorEvent::SeatAdded { seat_id: seat });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "resize".into(),
    });
    // 故意在标题中嵌入 "{output}" 字样，验证单遍替换不会发生二次展开
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Editor {output} very long title that will be truncated in narrow bar".into(),
    });
    engine.update_status_line("VOL 80%");

    let frame = engine
        .build_frame(out, 640, 26, &mut measurer)
        .expect("frame should build");
    assert_eq!(frame.tags.len(), 3); // Tag 1, Tag 3, Tag 11

    let tag3 = &frame.tags[1];
    assert_eq!(tag3.number, TagNumber::new(3).expect("tag 3"));
    let layout_bounds = frame.layout.as_ref().expect("layout").bounds;
    let mode_bounds = frame.mode.as_ref().expect("mode").bounds;
    let title_bounds = frame.title.as_ref().expect("title").bounds;
    let status_bounds = frame.status.as_ref().expect("status").bounds;

    // 1. Tag 区覆写：left 改为 set-view-tags；right 为 "none" 禁用默认反选；middle 替换为 Tag/Output/Seat/Button；未覆写的 scroll_down 仍按 hide_empty_tags 可见列表轮询（1 -> 3）
    assert_eq!(
        engine.handle_pointer(&frame, seat, tag3.bounds.x + 1, 5, PointerButton::Left),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-view-tags".into(), "4".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, tag3.bounds.x + 1, 5, PointerButton::Right),
        None
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, tag3.bounds.x + 1, 5, PointerButton::Middle),
        Some(PointerAction::Exec(ExecCommand::Argv(vec![
            "notify-send".into(),
            "Tag 3 ()".into(),
            "DP-3:42:middle".into(),
        ])))
    );
    assert_eq!(
        engine.handle_pointer(
            &frame,
            seat,
            tag3.bounds.x + 1,
            5,
            PointerButton::ScrollDown
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["set-focused-tags".into(), "4".into()],
        }]))
    );

    // 2. Layout、Mode、Title、Status 各分区命中与占位替换
    assert_eq!(
        engine.handle_pointer(
            &frame,
            seat,
            layout_bounds.x + 1,
            5,
            PointerButton::ScrollUp
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec![
                "send-layout-cmd".into(),
                "rivertile".into(),
                "main-ratio +0.05".into(),
            ],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, mode_bounds.x + 1, 5, PointerButton::Right),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["enter-mode".into(), "normal".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, title_bounds.x + 1, 5, PointerButton::Left),
        Some(PointerAction::Exec(ExecCommand::Argv(vec![
            "echo-title".into(),
            "Editor {output} very long title that will be truncated in narrow bar".into(),
            "{unknown_brace}".into(),
        ])))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, status_bounds.x + 1, 5, PointerButton::Left),
        Some(PointerAction::Exec(ExecCommand::Shell(
            "awk '{print $1}'".into(),
        )))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, status_bounds.x + 1, 5, PointerButton::Right),
        Some(PointerAction::Exec(ExecCommand::Argv(vec![
            "sh".into(),
            "-c".into(),
            "notify-send \"$1\" \"$2\"".into(),
            "_".into(),
            "VOL 80%".into(),
            "DP-3".into(),
        ])))
    );
    assert_eq!(
        engine.handle_pointer(
            &frame,
            seat,
            status_bounds.x + 1,
            5,
            PointerButton::ScrollDown
        ),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["spawn".into(), "foot".into()],
        }]))
    );

    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Vim".into(),
    });
    let frame_with_gap = engine
        .build_frame(out, 640, 26, &mut measurer)
        .expect("frame with gap");
    let short_title_bounds = frame_with_gap.title.as_ref().expect("short title").bounds;
    let short_status_bounds = frame_with_gap.status.as_ref().expect("status").bounds;
    let gap_x = short_title_bounds.x + short_title_bounds.width as i32 + 5;
    assert!(gap_x < short_status_bounds.x);
    assert_eq!(
        engine.handle_pointer(&frame_with_gap, seat, gap_x, 5, PointerButton::Left),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["focus-view".into(), "next".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame_with_gap, seat, gap_x, 5, PointerButton::ScrollUp),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["focus-view".into(), "previous".into()],
        }]))
    );
    assert_eq!(
        engine.handle_pointer(&frame_with_gap, seat, gap_x, 5, PointerButton::Right),
        None
    );
}

#[test]
fn empty_zone_works_when_title_section_is_disabled_and_can_be_disabled_by_none() {
    let toml = r##"
[sections]
title = false

[pointer.empty]
left = "none"
right = { river = ["zoom"] }
"##;
    let config = parse_config_str(toml).expect("valid empty pointer config");
    let mut engine = BarEngine::new(config);
    let out = OutputId(1);
    let seat = SeatId(1);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };

    engine.apply_event(CompositorEvent::OutputAdded { output_id: out });
    engine.apply_event(CompositorEvent::SeatAdded { seat_id: seat });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out,
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Firefox".into(),
    });

    let frame = engine
        .build_frame(out, 640, 24, &mut measurer)
        .expect("frame should build");
    assert!(frame.title.is_none());

    let empty_x = frame.tags.last().expect("tag 9").bounds.x + 80;
    assert_eq!(frame.hit_test(empty_x, 12), Some(BarHitTarget::Empty));
    assert_eq!(
        engine.handle_pointer(&frame, seat, empty_x, 12, PointerButton::Left),
        None
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, empty_x, 12, PointerButton::Right),
        Some(PointerAction::River(vec![RiverCommand {
            args: vec!["zoom".into()],
        }]))
    );
}

#[test]
fn maps_layout_and_mode_aliases_hides_empty_and_keeps_raw_placeholders() {
    let mut measurer = FixedWidthMeasurer { char_width: 10 };
    let output = OutputId(1);
    let seat = SeatId(1);

    let mut cfg = BarConfig {
        tag_labels: vec!["1".into()],
        tag_padding_x: 5,
        section_padding_x: 5,
        ..BarConfig::default()
    };
    cfg.layout_aliases
        .insert("left".to_string(), "[]=".to_string());
    cfg.layout_aliases
        .insert("right".to_string(), "=[]".to_string());
    cfg.mode_aliases.insert("normal".to_string(), String::new());
    cfg.mode_aliases
        .insert("passthrough".to_string(), "[P]".to_string());
    cfg.pointer.layout.left = PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Argv(vec![
        "echo".into(),
        "{layout}:{mode}".into(),
    ])));

    let mut engine = BarEngine::new(cfg);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("right".to_string()),
    });
    engine.apply_event(CompositorEvent::SeatAdded { seat_id: seat });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: output,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "normal".to_string(),
    });

    // "right" -> "=[]", "normal" -> "" (隐藏)
    let normal_frame = engine
        .build_frame(output, 400, 24, &mut measurer)
        .expect("normal frame");
    let layout_sec = normal_frame.layout.as_ref().expect("mapped layout");
    assert_eq!(layout_sec.text, "=[]");
    assert!(normal_frame.mode.is_none());

    // 占位符仍透传原始 layout/mode 名称，不因显示别名失真
    assert_eq!(
        engine.handle_pointer(
            &normal_frame,
            seat,
            layout_sec.bounds.x + 1,
            5,
            PointerButton::Left,
        ),
        Some(PointerAction::Exec(ExecCommand::Argv(vec![
            "echo".into(),
            "right:normal".into(),
        ])))
    );

    // 切换到 "passthrough" -> "[P]"，未映射布局名回退原值
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "passthrough".to_string(),
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("wide".to_string()),
    });
    let pass_frame = engine
        .build_frame(output, 400, 24, &mut measurer)
        .expect("passthrough frame");
    assert_eq!(
        pass_frame.layout.as_ref().map(|sec| sec.text.as_str()),
        Some("wide")
    );
    assert_eq!(
        pass_frame.mode.as_ref().map(|sec| sec.text.as_str()),
        Some("[P]")
    );
}

#[test]
fn preserves_shell_injection_payloads_verbatim_in_argv_and_never_expands_shell_exec() {
    let toml = r##"
[pointer.title]
left = { exec = ["notify-send", "{title}"] }

[pointer.status]
left = { exec = ["sh", "-c", "printf '%s' \"$1\" | wl-copy", "_", "{status}"] }
"##;
    let mut cfg = parse_config_str(toml).expect("valid argv pointer config");
    // 绕过配置解析直接构造 ExecCommand::Shell，验证引擎执行侧纵深防御不展开占位符
    cfg.pointer.title.right = PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Shell(
        "notify-send '{title}' '{status}'".to_string(),
    )));

    let mut engine = BarEngine::new(cfg);
    let out = OutputId(1);
    let seat = SeatId(1);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };

    engine.apply_event(CompositorEvent::OutputAdded { output_id: out });
    engine.apply_event(CompositorEvent::SeatAdded { seat_id: seat });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out,
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "$(touch /tmp/pwned)".into(),
    });
    engine.update_status_line("'; touch /tmp/pwned; #");

    let frame = engine
        .build_frame(out, 640, 24, &mut measurer)
        .expect("frame should build");
    let title_bounds = frame.title.as_ref().expect("title bounds").bounds;
    let status_bounds = frame.status.as_ref().expect("status bounds").bounds;

    assert_eq!(
        engine.handle_pointer(&frame, seat, title_bounds.x + 1, 5, PointerButton::Left),
        Some(PointerAction::Exec(ExecCommand::Argv(vec![
            "notify-send".into(),
            "$(touch /tmp/pwned)".into(),
        ])))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, status_bounds.x + 1, 5, PointerButton::Left),
        Some(PointerAction::Exec(ExecCommand::Argv(vec![
            "sh".into(),
            "-c".into(),
            "printf '%s' \"$1\" | wl-copy".into(),
            "_".into(),
            "'; touch /tmp/pwned; #".into(),
        ])))
    );
    assert_eq!(
        engine.handle_pointer(&frame, seat, title_bounds.x + 1, 5, PointerButton::Right),
        Some(PointerAction::Exec(ExecCommand::Shell(
            "notify-send '{title}' '{status}'".into(),
        )))
    );
}

#[test]
fn output_swap_clears_removed_focus_and_restores_focused_frame_after_seat_resync() {
    let cfg = BarConfig {
        tag_labels: vec!["1".into(), "2".into()],
        ..BarConfig::default()
    };

    let mut engine = BarEngine::new(cfg);
    let mut measurer = FixedWidthMeasurer { char_width: 8 };
    let edp = OutputId(1);
    let hdmi = OutputId(2);
    let seat = SeatId(1);
    let t1 = TagNumber::new(1).expect("tag 1");

    engine.apply_event(CompositorEvent::OutputAdded { output_id: edp });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: edp,
        name: Some("eDP-1".into()),
    });
    engine.apply_event(CompositorEvent::SeatAdded { seat_id: seat });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: edp,
    });
    assert!(
        engine
            .build_frame(edp, 640, 24, &mut measurer)
            .expect("edp frame should build")
            .focused
    );

    // 模拟 kanshi 禁用旧输出并接入新输出：移除旧输出后引擎不再残留失效焦点
    engine.apply_event(CompositorEvent::OutputRemoved { output_id: edp });
    engine.apply_event(CompositorEvent::OutputAdded { output_id: hdmi });
    engine.apply_event(CompositorEvent::OutputName {
        output_id: hdmi,
        name: Some("HDMI-A-1".into()),
    });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: hdmi,
        tags: TagMask::from_tag(t1),
    });

    let before_resync = engine
        .build_frame(hdmi, 640, 24, &mut measurer)
        .expect("hdmi frame should build");
    assert!(!before_resync.focused);

    // 新输出就绪后重建 Seat 状态监听，合成器补发 FocusedOutput 后恢复高亮聚焦状态
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: hdmi,
    });
    let after_resync = engine
        .build_frame(hdmi, 640, 24, &mut measurer)
        .expect("hdmi frame should build");
    assert!(after_resync.focused);
    assert_eq!(after_resync.tags[0].state, TagVisualState::Focused);
}
