//! 纯 Rust 像素光栅化公共接缝集成测试（不依赖 Wayland 合成器）。

use weir::engine::BarEngine;
use weir::model::{BarConfig, Color, CompositorEvent, OutputId, TagMask};
use weir::render::BarRenderer;

fn argb_le_bytes(color: Color) -> [u8; 4] {
    [color.b, color.g, color.r, color.a]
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
    for py in y..(y + h) {
        for px in x..(x + w) {
            let idx = ((py * stride_width + px) * 4) as usize;
            if buf[idx..idx + 4] != bg {
                return true;
            }
        }
    }
    false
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
