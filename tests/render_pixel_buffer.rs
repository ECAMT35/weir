//! 纯 Rust 像素光栅化公共接缝集成测试（不依赖 Wayland 合成器）。

use weir::engine::BarEngine;
use weir::model::{
    BarConfig, BarHitTarget, Color, CompositorEvent, OutputId, ScaleFactor, SeatId, SectionStyle,
    TagMask, TagNumber,
};
use weir::render::BarRenderer;

fn argb_le_bytes(color: Color) -> [u8; 4] {
    [color.b, color.g, color.r, color.a]
}

fn rect_has_pixel_matching(
    buf: &[u8],
    stride_width: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    mut pred: impl FnMut([u8; 4]) -> bool,
) -> bool {
    for py in y..(y + h) {
        for px in x..(x + w) {
            let idx = ((py * stride_width + px) * 4) as usize;
            if pred([buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]) {
                return true;
            }
        }
    }
    false
}

fn rect_has_non_uniform_or_different_pixels(
    buf: &[u8],
    stride_width: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    bg: [u8; 4],
) -> bool {
    rect_has_pixel_matching(buf, stride_width, x, y, w, h, |px| px != bg)
}

#[test]
fn derives_bar_height_from_font_metrics_and_vertical_padding() {
    let mut renderer = BarRenderer::new();
    let base_config = BarConfig::default();
    let base_height = renderer.bar_height(&base_config);

    assert!(
        base_height >= base_config.font_size.ceil() as u32 + base_config.vertical_padding * 2,
        "bar height {base_height} should cover font size and vertical padding"
    );

    let mut padded_config = base_config.clone();
    padded_config.vertical_padding += 3;
    let padded_height = renderer.bar_height(&padded_config);
    assert_eq!(padded_height, base_height + 6);
}

#[test]
fn renders_non_empty_argb8888_pixel_buffer_with_tags_and_layout() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: output,
        tags: TagMask(1 << 0),
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: output,
        view_tags: vec![TagMask(1 << 2)],
    });
    engine.apply_event(CompositorEvent::OutputUrgentTags {
        output_id: output,
        tags: TagMask(1 << 4),
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("rivertile".to_string()),
    });

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should be built");
    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");

    assert_eq!(pixels.len(), (width * height * 4) as usize);

    let bar_bg = argb_le_bytes(config.theme.bar_bg);
    // Tag 1 (Focused) 应当存在非 bar_bg 像素（背景与文字）
    let tag1 = &frame.tags[0].bounds;
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        tag1.x as u32,
        tag1.y as u32,
        tag1.width,
        tag1.height,
        bar_bg,
    ));

    // Tag 2 (Empty) 虽然与 bar_bg 相同背景，但应当绘制了前景色文字 "2"
    let tag2 = &frame.tags[1].bounds;
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        tag2.x as u32,
        tag2.y as u32,
        tag2.width,
        tag2.height,
        bar_bg,
    ));

    // Tag 3 (Occupied) 应当绘制了前景色/背景色
    let tag3 = &frame.tags[2].bounds;
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        tag3.x as u32,
        tag3.y as u32,
        tag3.width,
        tag3.height,
        bar_bg,
    ));

    // Tag 5 (Urgent) 应当绘制了前景色/背景色
    let tag5 = &frame.tags[4].bounds;
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        tag5.x as u32,
        tag5.y as u32,
        tag5.width,
        tag5.height,
        bar_bg,
    ));

    // Layout 区域应当绘制了文字像素
    let layout = frame.layout.as_ref().expect("layout should be present");
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        layout.bounds.x as u32,
        layout.bounds.y as u32,
        layout.bounds.width,
        layout.bounds.height,
        bar_bg,
    ));
}

#[test]
fn renders_right_aligned_status_line_pixels() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.update_status_line("CPU 24% | 12:34");

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should be built");
    let status = frame.status.as_ref().expect("status section should exist");
    assert_eq!(status.bounds.x + status.bounds.width as i32, width as i32);

    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");
    let bar_bg = argb_le_bytes(config.theme.bar_bg);
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        status.bounds.x as u32,
        status.bounds.y as u32,
        status.bounds.width,
        status.bounds.height,
        bar_bg,
    ));
}

#[test]
fn rejects_invalid_surface_size_and_undersized_target_buffer() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });

    let zero_frame = engine
        .build_frame(output, 0, 24, &mut renderer)
        .expect("zero width frame");
    assert!(matches!(
        renderer.render_argb8888(&zero_frame, &config),
        Err(weir::error::WeirError::InvalidSurfaceSize {
            width: 0,
            height: 24
        })
    ));

    let valid_frame = engine
        .build_frame(output, 100, 20, &mut renderer)
        .expect("valid frame");
    let mut too_small = vec![0u8; 100 * 20 * 4 - 4];
    assert!(matches!(
        renderer.render_into_argb8888(&valid_frame, &config, &mut too_small),
        Err(weir::error::WeirError::BufferTooSmall { .. })
    ));
}

#[test]
fn respects_explicit_bar_height_over_font_metrics() {
    let mut renderer = BarRenderer::new();
    let config = BarConfig {
        height: Some(42),
        font_size: 12.0,
        vertical_padding: 2,
        ..BarConfig::default()
    };
    assert_eq!(renderer.bar_height(&config), 42);
}

#[test]
fn renders_inline_markup_segments_with_fg_and_local_bg_blocks() {
    use weir::engine::TextMeasurer;

    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.update_status_line("^fg(#00ff00)OK^d ^bg(#ff0000)^fg(#ffffff)ERR^d");

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should be built");
    let status = frame.status.as_ref().expect("status should exist");
    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");

    let bar_bg = argb_le_bytes(config.theme.bar_bg);
    let local_bg = argb_le_bytes(Color::rgb(0xff, 0x00, 0x00));

    let content_x = status.bounds.x as u32 + config.section_padding_x;
    let ok_w = renderer.measure_text_width("OK", &config);
    let space_w = renderer.measure_text_width(" ", &config);
    let err_start_x = content_x + ok_w + space_w;
    let err_w = renderer.measure_text_width("ERR", &config);

    // 1. "OK" 区域没有局部背景，顶边像素（y = 0）保持 bar_bg，字形像素呈现绿色前景
    let ok_top_idx = ((content_x + ok_w / 2) * 4) as usize;
    assert_eq!(&pixels[ok_top_idx..ok_top_idx + 4], &bar_bg);

    let saw_green_fg = rect_has_pixel_matching(
        &pixels,
        width,
        content_x,
        0,
        ok_w,
        height,
        |[b, g, r, _]| g > r && g > b,
    );
    assert!(
        saw_green_fg,
        "OK segment should rasterize green foreground pixels"
    );

    // 2. "ERR" 区域存在局部红色背景色块（y = 0 行应为纯红）与白色字形像素
    let err_mid_x = err_start_x + err_w / 2;
    let err_top_idx = (err_mid_x * 4) as usize;
    assert_eq!(&pixels[err_top_idx..err_top_idx + 4], &local_bg);

    let saw_white_fg_on_red_bg = rect_has_pixel_matching(
        &pixels,
        width,
        err_start_x,
        0,
        err_w,
        height,
        |[b, g, r, _]| r > 200 && g > 100 && b > 100,
    );
    assert!(
        saw_white_fg_on_red_bg,
        "ERR segment should rasterize white glyphs on local red background"
    );
}

#[test]
fn disables_markup_rendering_when_status_markup_is_false() {
    let config = BarConfig {
        status_markup: false,
        ..BarConfig::default()
    };
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.update_status_line("^bg(#ff0000)^fg(#00ff00)RAW^d");

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should be built");
    let status = frame.status.as_ref().expect("status should exist");
    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");

    // 关闭标记解析后不应出现局部纯红背景色块
    let local_bg = argb_le_bytes(Color::rgb(0xff, 0x00, 0x00));
    let mut found_pure_red_bg = false;
    for px in (status.bounds.x as u32)..(status.bounds.x as u32 + status.bounds.width) {
        let idx = (px * 4) as usize;
        if pixels[idx..idx + 4] == local_bg {
            found_pure_red_bg = true;
        }
    }
    assert!(!found_pure_red_bg);
}

#[test]
fn renders_translucent_local_bg_and_escaped_double_caret_pixels() {
    use weir::engine::TextMeasurer;

    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.update_status_line("100^^% ^bg(#00ff0080)MEM^d");

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should be built");
    let status = frame.status.as_ref().expect("status should exist");
    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");

    let bar_bg = argb_le_bytes(config.theme.bar_bg);
    let content_x = status.bounds.x as u32 + config.section_padding_x;
    let first_w = renderer.measure_text_width("100^", &config);
    let second_w = renderer.measure_text_width("% ", &config);
    let mem_start_x = content_x + first_w + second_w;
    let mem_w = renderer.measure_text_width("MEM", &config);

    // "100^% " 区域无局部背景且有字形输出
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        content_x,
        0,
        first_w + second_w,
        height,
        bar_bg,
    ));

    // 半透明 #00ff0080 与 bar_bg 混合：顶边像素 alpha 保持 255 且绿色通道显著提升
    let mem_top_idx = ((mem_start_x + mem_w / 2) * 4) as usize;
    let [b, g, r, a] = [
        pixels[mem_top_idx],
        pixels[mem_top_idx + 1],
        pixels[mem_top_idx + 2],
        pixels[mem_top_idx + 3],
    ];
    assert_eq!(a, 255);
    assert!(g > config.theme.bar_bg.g);
    assert!(r < config.theme.bar_bg.r);
    assert!(b < config.theme.bar_bg.b);
}

#[test]
fn renders_seat_mode_and_truncated_unicode_title_without_overwriting_status() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    let seat = SeatId(1);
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
        title: "Weir 状态栏超长焦点窗口标题测试 — 1234567890ABCDEFGHIJKLMNOPQRSTUVWXYZ".to_string(),
    });
    engine.update_status_line("CPU 12%");

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should be built");
    let mode = frame.mode.as_ref().expect("mode section should exist");
    let title = frame.title.as_ref().expect("title section should exist");
    let status = frame.status.as_ref().expect("status section should exist");

    assert_eq!(mode.text, "resize");
    assert!(title.text.ends_with("..."));
    assert!(title.bounds.x >= mode.bounds.x + mode.bounds.width as i32);
    assert!(title.bounds.x + title.bounds.width as i32 <= status.bounds.x);
    assert_eq!(status.bounds.x + status.bounds.width as i32, width as i32);

    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");
    let bar_bg = argb_le_bytes(config.theme.bar_bg);

    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        mode.bounds.x as u32,
        mode.bounds.y as u32,
        mode.bounds.width,
        mode.bounds.height,
        bar_bg,
    ));
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        title.bounds.x as u32,
        title.bounds.y as u32,
        title.bounds.width,
        title.bounds.height,
        bar_bg,
    ));
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        width,
        status.bounds.x as u32,
        status.bounds.y as u32,
        status.bounds.width,
        status.bounds.height,
        bar_bg,
    ));
}

#[test]
fn differentiates_focused_and_unfocused_bar_pixels_and_applies_theme_overrides() {
    let mut config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 640u32;

    let out_focused = OutputId(1);
    let out_unfocused = OutputId(2);
    let seat = SeatId(1);

    let mut engine = BarEngine::new(config.clone());
    for output_id in [out_focused, out_unfocused] {
        engine.apply_event(CompositorEvent::OutputAdded { output_id });
        engine.apply_event(CompositorEvent::OutputFocusedTags {
            output_id,
            tags: TagMask(1 << 0),
        });
    }
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out_focused,
    });

    // 1. 默认主题：焦点 Output 的激活 Tag 使用 tag_focused，非焦点 Output 使用 tag_unfocused
    let focused_frame = engine
        .build_frame(out_focused, width, height, &mut renderer)
        .expect("focused frame");
    let unfocused_frame = engine
        .build_frame(out_unfocused, width, height, &mut renderer)
        .expect("unfocused frame");
    assert!(focused_frame.focused);
    assert!(!unfocused_frame.focused);

    let focused_pixels = renderer
        .render_argb8888(&focused_frame, &config)
        .expect("render focused");
    let unfocused_pixels = renderer
        .render_argb8888(&unfocused_frame, &config)
        .expect("render unfocused");

    let focused_tag1 = &focused_frame.tags[0].bounds;
    let unfocused_tag1 = &unfocused_frame.tags[0].bounds;
    assert_eq!(
        &focused_pixels[0..4],
        &argb_le_bytes(config.theme.tag_focused.bg)
    );
    assert_eq!(
        &unfocused_pixels[0..4],
        &argb_le_bytes(config.theme.tag_unfocused.bg)
    );
    assert_ne!(
        &focused_pixels[0..4],
        &unfocused_pixels[0..4],
        "focused and unfocused bars should distinguish active tag pixels"
    );
    assert!(rect_has_non_uniform_or_different_pixels(
        &unfocused_pixels,
        width,
        unfocused_tag1.x as u32,
        unfocused_tag1.y as u32,
        unfocused_tag1.width,
        unfocused_tag1.height,
        argb_le_bytes(config.theme.bar_bg),
    ));
    let _ = focused_tag1;

    // 2. 自定义 bar_focused_bg / bar_unfocused_bg 时，各自空白背景区域按对应主题着色
    config.theme.bar_focused_bg = Some(Color::rgb(0x20, 0x30, 0x40));
    config.theme.bar_unfocused_bg = Some(Color::rgb(0x10, 0x12, 0x18));
    let custom_focused = renderer
        .render_argb8888(&focused_frame, &config)
        .expect("render custom focused");
    let custom_unfocused = renderer
        .render_argb8888(&unfocused_frame, &config)
        .expect("render custom unfocused");

    let right_edge_idx = ((width - 1) * 4) as usize;
    assert_eq!(
        &custom_focused[right_edge_idx..right_edge_idx + 4],
        &argb_le_bytes(Color::rgb(0x20, 0x30, 0x40))
    );
    assert_eq!(
        &custom_unfocused[right_edge_idx..right_edge_idx + 4],
        &argb_le_bytes(Color::rgb(0x10, 0x12, 0x18))
    );
}

fn glyph_bounding_box_in_rect(
    buf: &[u8],
    stride_width: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    bg: [u8; 4],
) -> Option<(u32, u32, u32, u32)> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for py in y..(y + h) {
        for px in x..(x + w) {
            let idx = ((py * stride_width + px) * 4) as usize;
            if buf[idx..idx + 4] != bg {
                found = true;
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
            }
        }
    }

    found.then_some((min_x, min_y, max_x, max_y))
}

#[test]
fn renders_scaled_buffers_at_100_125_150_200_with_centered_glyphs_and_seamless_bounds() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let logical_height = renderer.bar_height(&config);
    let logical_width = 640u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    let seat = SeatId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: output,
        tags: TagMask(1 << 0),
    });
    engine.apply_event(CompositorEvent::OutputViewTags {
        output_id: output,
        view_tags: vec![TagMask(1 << 1)],
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("rivertile".to_string()),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: output,
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Terminal".to_string(),
    });
    engine.update_status_line("^bg(#ff0000)CPU 24%^d");

    let frame = engine
        .build_frame(output, logical_width, logical_height, &mut renderer)
        .expect("frame should be built");

    let scales = [
        ScaleFactor::ONE,
        ScaleFactor::from_120ths(150), // 1.25x
        ScaleFactor::from_120ths(180), // 1.5x
        ScaleFactor::from_integer(2),  // 2.0x
    ];

    let mut glyph_heights = Vec::new();
    let tag1_bg = argb_le_bytes(config.theme.tag_focused.bg);
    let tag2_bg = argb_le_bytes(config.theme.tag_occupied.bg);
    let status_local_bg = argb_le_bytes(Color::rgb(0xff, 0x00, 0x00));

    for scale in scales {
        let phys_w = scale.scale_size(logical_width);
        let phys_h = scale.scale_size(logical_height);
        let pixels = renderer
            .render_argb8888_scaled(&frame, &config, scale)
            .expect("scaled render should succeed");
        assert_eq!(pixels.len(), (phys_w * phys_h * 4) as usize);

        // 1. 相邻 Tag 背景在物理像素上无缝隙且不重叠
        let p_tag1 = scale.scale_rect(frame.tags[0].bounds);
        let p_tag2 = scale.scale_rect(frame.tags[1].bounds);
        assert_eq!(p_tag1.x + p_tag1.width as i32, p_tag2.x);
        let seam_left_idx = ((p_tag1.x as u32 + p_tag1.width - 1) * 4) as usize;
        let seam_right_idx = (p_tag2.x as u32 * 4) as usize;
        assert_eq!(&pixels[seam_left_idx..seam_left_idx + 4], &tag1_bg);
        assert_eq!(&pixels[seam_right_idx..seam_right_idx + 4], &tag2_bg);

        // 2. Tag 1 字形在物理区域内存在且水平/垂直居中
        let (min_gx, min_gy, max_gx, max_gy) = glyph_bounding_box_in_rect(
            &pixels,
            phys_w,
            p_tag1.x as u32,
            p_tag1.y as u32,
            p_tag1.width,
            p_tag1.height,
            tag1_bg,
        )
        .expect("Tag 1 should contain rasterized glyph pixels");

        let left_margin = min_gx - p_tag1.x as u32;
        let right_margin = (p_tag1.x as u32 + p_tag1.width - 1) - max_gx;
        let top_margin = min_gy - p_tag1.y as u32;
        let bottom_margin = (p_tag1.y as u32 + p_tag1.height - 1) - max_gy;
        let tolerance = (3.0 * scale.as_f32()).ceil() as u32;
        assert!(
            left_margin.abs_diff(right_margin) <= tolerance,
            "scale {}: horizontal margins unbalanced ({left_margin} vs {right_margin})",
            scale.as_f32()
        );
        assert!(
            top_margin > 0 && bottom_margin > 0,
            "scale {}: glyph should have top and bottom padding ({top_margin}, {bottom_margin})",
            scale.as_f32()
        );
        glyph_heights.push(max_gy - min_gy + 1);

        // 3. 右侧 StatusLine 贴齐物理右边界，局部背景正确填充
        let status = frame.status.as_ref().expect("status should exist");
        let p_status = scale.scale_rect(status.bounds);
        assert_eq!(p_status.x + p_status.width as i32, phys_w as i32);
        assert!(rect_has_pixel_matching(
            &pixels,
            phys_w,
            p_status.x as u32,
            p_status.y as u32,
            p_status.width,
            p_status.height,
            |px| px == status_local_bg,
        ));

        // 4. 指针逻辑坐标命中不受物理倍增影响
        for slot in &frame.tags {
            let lx = slot.bounds.x + slot.bounds.width as i32 / 2;
            let ly = slot.bounds.y + slot.bounds.height as i32 / 2;
            assert_eq!(frame.hit_test(lx, ly), Some(BarHitTarget::Tag(slot.number)));
        }
        let t2 = TagNumber::new(2).expect("tag 2");
        let tag2_bounds = frame.tags[1].bounds;
        assert_eq!(
            frame.hit_test(tag2_bounds.x, tag2_bounds.y),
            Some(BarHitTarget::Tag(t2))
        );
    }

    // 2.0x 光栅化字形高度应显著大于 1.0x（证明重算了物理字形大小）
    assert!(
        glyph_heights[3] as f32 >= glyph_heights[0] as f32 * 1.7,
        "expected 2.0x glyph height ({}) >= 1.7x of 1.0x ({})",
        glyph_heights[3],
        glyph_heights[0]
    );
    assert!(
        glyph_heights[2] > glyph_heights[0],
        "expected 1.5x glyph height ({}) > 1.0x ({})",
        glyph_heights[2],
        glyph_heights[0]
    );
}

#[test]
fn renders_heterogeneous_multi_output_scales_independently_without_cross_talk() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let logical_height = renderer.bar_height(&config);

    let out_main = OutputId(1);
    let out_sub = OutputId(2);
    let seat = SeatId(1);

    let mut engine = BarEngine::new(config.clone());
    for output_id in [out_main, out_sub] {
        engine.apply_event(CompositorEvent::OutputAdded { output_id });
        engine.apply_event(CompositorEvent::OutputFocusedTags {
            output_id,
            tags: TagMask(1 << 0),
        });
    }
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: out_main,
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "Editor".to_string(),
    });
    engine.update_status_line("10:00");

    let main_scale = ScaleFactor::from_120ths(180); // 主 Output 1.5x
    let sub_scale = ScaleFactor::ONE; // 副 Output 1.0x

    let main_frame = engine
        .build_frame(out_main, 640, logical_height, &mut renderer)
        .expect("main frame");
    let sub_frame = engine
        .build_frame(out_sub, 800, logical_height, &mut renderer)
        .expect("sub frame");

    let main_pixels_first = renderer
        .render_argb8888_scaled(&main_frame, &config, main_scale)
        .expect("main 1.5x render");
    let sub_pixels = renderer
        .render_argb8888_scaled(&sub_frame, &config, sub_scale)
        .expect("sub 1.0x render");
    let main_pixels_second = renderer
        .render_argb8888_scaled(&main_frame, &config, main_scale)
        .expect("main 1.5x re-render");

    assert_eq!(
        main_pixels_first.len(),
        (960 * main_scale.scale_size(logical_height) * 4) as usize
    );
    assert_eq!(sub_pixels.len(), (800 * logical_height * 4) as usize);
    assert_eq!(main_pixels_first, main_pixels_second);
    assert_eq!(
        &main_pixels_first[0..4],
        &argb_le_bytes(config.theme.tag_focused.bg)
    );
    assert_eq!(
        &sub_pixels[0..4],
        &argb_le_bytes(config.theme.tag_unfocused.bg)
    );
}

#[test]
fn rejects_undersized_buffer_for_scaled_render() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    let logical_height = renderer.bar_height(&config);
    let logical_width = 100u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    let frame = engine
        .build_frame(output, logical_width, logical_height, &mut renderer)
        .expect("frame");

    let scale_2x = ScaleFactor::from_integer(2);
    let mut logical_only_buf = vec![0u8; (logical_width * logical_height * 4) as usize];
    assert!(matches!(
        renderer.render_into_argb8888_scaled(&frame, &config, scale_2x, &mut logical_only_buf),
        Err(weir::error::WeirError::BufferTooSmall {
            expected,
            actual,
        }) if expected == (200 * (logical_height * 2) * 4) as usize
            && actual == (logical_width * logical_height * 4) as usize
    ));
}

#[test]
fn renders_transparent_bar_gap_while_preserving_per_section_backgrounds() {
    let mut config = BarConfig::default();
    config.sections.title = false;
    config.theme.bar_bg = Color::rgba(0x00, 0x00, 0x00, 0x00);
    config.theme.layout = SectionStyle {
        fg: None,
        bg: Some(Color::rgb(0x22, 0x22, 0x22)),
    };
    config.theme.mode = SectionStyle {
        fg: Some(Color::rgb(0x11, 0x11, 0x11)),
        bg: Some(Color::rgb(0x39, 0xc5, 0xbb)),
    };
    config.theme.status = SectionStyle {
        fg: Some(Color::rgb(0x00, 0xff, 0xaa)),
        bg: Some(Color::rgb(0x30, 0x34, 0x46)),
    };

    let mut renderer = BarRenderer::new();
    let height = renderer.bar_height(&config);
    let width = 800u32;

    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    let seat = SeatId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputFocusedTags {
        output_id: output,
        tags: TagMask(1),
    });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("[]=".to_string()),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: output,
    });
    engine.apply_event(CompositorEvent::SeatMode {
        seat_id: seat,
        name: "resize".to_string(),
    });
    engine.update_status_line("^fg(#ff5555)CPU^d 12%");

    let frame = engine
        .build_frame(output, width, height, &mut renderer)
        .expect("frame should build");
    let pixels = renderer
        .render_argb8888(&frame, &config)
        .expect("render should succeed");

    let layout = frame.layout.as_ref().expect("layout should exist");
    let mode = frame.mode.as_ref().expect("mode should exist");
    let status = frame.status.as_ref().expect("status should exist");
    assert!(frame.title.is_none());

    // Layout、Mode、Status 边缘内边距应为各自的实色背景
    let layout_bg = argb_le_bytes(Color::rgb(0x22, 0x22, 0x22));
    let mode_bg = argb_le_bytes(Color::rgb(0x39, 0xc5, 0xbb));
    let status_bg = argb_le_bytes(Color::rgb(0x30, 0x34, 0x46));
    let transparent = [0u8; 4];

    let layout_edge_idx = ((layout.bounds.x as u32 + 1) * 4) as usize;
    let mode_edge_idx = ((mode.bounds.x as u32 + 1) * 4) as usize;
    let status_edge_idx = ((status.bounds.x as u32 + 1) * 4) as usize;
    assert_eq!(&pixels[layout_edge_idx..layout_edge_idx + 4], &layout_bg);
    assert_eq!(&pixels[mode_edge_idx..mode_edge_idx + 4], &mode_bg);
    assert_eq!(&pixels[status_edge_idx..status_edge_idx + 4], &status_bg);

    // Status 内 ^d 重置应使用 theme.status.fg（#00ffaa）
    assert!(rect_has_pixel_matching(
        &pixels,
        width,
        status.bounds.x as u32,
        status.bounds.y as u32,
        status.bounds.width,
        status.bounds.height,
        |px| px == argb_le_bytes(Color::rgb(0x00, 0xff, 0xaa)),
    ));

    // Mode 与 Status 之间的空白画布区域必须保持全透明
    let gap_x = (mode.bounds.x as u32 + mode.bounds.width + status.bounds.x as u32) / 2;
    let gap_idx = ((height / 2 * width + gap_x) * 4) as usize;
    assert_eq!(&pixels[gap_idx..gap_idx + 4], &transparent);
}

#[test]
fn loads_primary_font_lazily_on_ascii_and_defers_cjk_fallback_until_needed() {
    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    assert_eq!(renderer.loaded_font_file_count(), 0);

    let height = renderer.bar_height(&config);
    let mut engine = BarEngine::new(config.clone());
    let output = OutputId(1);
    let seat = SeatId(1);
    engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
    engine.apply_event(CompositorEvent::OutputLayoutName {
        output_id: output,
        name: Some("[]=".to_string()),
    });
    engine.apply_event(CompositorEvent::SeatFocusedOutput {
        seat_id: seat,
        output_id: output,
    });
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "foot".to_string(),
    });
    engine.update_status_line("CPU 10%");

    let ascii_frame = engine
        .build_frame(output, 640, height, &mut renderer)
        .expect("ascii frame");
    let _ = renderer
        .render_argb8888(&ascii_frame, &config)
        .expect("ascii render");

    let ascii_loaded_files = renderer.loaded_font_file_count();
    assert!(
        ascii_loaded_files <= 1,
        "expected at most 1 primary font file for ASCII-only frame, got {ascii_loaded_files}"
    );

    // 切到包含中文字符的焦点标题，按需补加载回退字体并真实渲染字形
    engine.apply_event(CompositorEvent::SeatFocusedView {
        seat_id: seat,
        title: "中文标题测试".to_string(),
    });
    let cjk_frame = engine
        .build_frame(output, 640, height, &mut renderer)
        .expect("cjk frame");
    let pixels = renderer
        .render_argb8888(&cjk_frame, &config)
        .expect("cjk render");
    let title = cjk_frame.title.as_ref().expect("cjk title section");
    assert!(rect_has_non_uniform_or_different_pixels(
        &pixels,
        640,
        title.bounds.x as u32,
        title.bounds.y as u32,
        title.bounds.width,
        title.bounds.height,
        argb_le_bytes(config.theme.bar_bg),
    ));
}

#[test]
fn warm_font_index_preloads_primary_font_idempotently_before_render() {
    use weir::engine::TextMeasurer;

    let config = BarConfig::default();
    let mut renderer = BarRenderer::new();
    assert_eq!(renderer.loaded_font_file_count(), 0);

    renderer.warm_font_index(&config);
    let warmed_count = renderer.loaded_font_file_count();
    assert!(
        warmed_count <= 1,
        "expected at most 1 primary font file after warmup, got {warmed_count}"
    );
    assert!(renderer.measure_text_width("Hello", &config) > 0);
    assert_eq!(renderer.loaded_font_file_count(), warmed_count);

    renderer.warm_font_index(&config);
    assert_eq!(renderer.loaded_font_file_count(), warmed_count);
}
