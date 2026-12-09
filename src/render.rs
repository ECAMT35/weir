//! 纯 Rust 像素光栅化器（`cosmic-text` + `tiny-skia` -> ARGB8888）。

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent, SwashImage,
    Weight, Wrap, fontdb,
};
use tiny_skia::{BlendMode, Color as SkiaColor, Paint, Pixmap, Rect as SkiaRect, Transform};
use tracing::debug;

use crate::engine::TextMeasurer;
use crate::error::WeirError;
use crate::model::{
    BarConfig, BarFrame, Color, Rect, ScaleFactor, StatusSection, StylePair, TagVisualState,
};

/// 基于 `cosmic-text` 与 `tiny-skia` 的纯 CPU 状态栏渲染器。
///
/// 默认通过 `fc-match` 按需懒加载主字体与缺失字符回退字体，避免启动时全盘扫描系统字体库；
/// 若运行环境未安装 `fc-match`，自动回退至 `fontdb` 全量系统字体发现。
pub struct BarRenderer {
    locale: String,
    font_system: FontSystem,
    swash_cache: SwashCache,
    loaded_font_files: HashSet<PathBuf>,
    loaded_faces: Vec<(fontdb::ID, Weight)>,
    resolved_families: HashMap<String, Option<String>>,
    covered_chars: HashSet<char>,
    system_fonts_loaded: bool,
}

impl std::fmt::Debug for BarRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BarRenderer")
            .field("loaded_font_files", &self.loaded_font_files.len())
            .field("system_fonts_loaded", &self.system_fonts_loaded)
            .finish_non_exhaustive()
    }
}

impl Default for BarRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl BarRenderer {
    /// 初始化按需字体解析器与字形光栅化缓存。
    #[must_use]
    pub fn new() -> Self {
        let locale = detect_locale();
        let db = fontdb::Database::new();
        Self {
            font_system: FontSystem::new_with_locale_and_db(locale.clone(), db),
            locale,
            swash_cache: SwashCache::new(),
            loaded_font_files: HashSet::new(),
            loaded_faces: Vec::new(),
            resolved_families: HashMap::new(),
            covered_chars: HashSet::new(),
            system_fonts_loaded: false,
        }
    }

    /// 返回当前已按需装载进渲染器的字体文件数量（若已回退全量系统字体扫描则为文件集合大小）。
    #[must_use]
    pub fn loaded_font_file_count(&self) -> usize {
        self.loaded_font_files.len()
    }

    /// 根据配置显式高度或主字体行高与上下边距计算 **Bar** 逻辑高度（单位 px）。
    pub fn bar_height(&mut self, config: &BarConfig) -> u32 {
        if let Some(explicit_height) = config.height {
            return explicit_height.max(1);
        }
        let line_height = self.primary_line_height(config);
        let text_height = line_height.ceil().max(config.font_size.ceil()) as u32;
        text_height.saturating_add(config.vertical_padding.saturating_mul(2))
    }

    /// 将布局帧以 `1.0x` 缩放光栅化为新分配的 ARGB8888 字节缓冲（小端 `[B, G, R, A]` 预乘 Alpha）。
    pub fn render_argb8888(
        &mut self,
        frame: &BarFrame,
        config: &BarConfig,
    ) -> Result<Vec<u8>, WeirError> {
        self.render_argb8888_scaled(frame, config, ScaleFactor::ONE)
    }

    /// 将布局帧按指定缩放因子光栅化为新分配的 ARGB8888 字节缓冲（小端 `[B, G, R, A]` 预乘 Alpha）。
    pub fn render_argb8888_scaled(
        &mut self,
        frame: &BarFrame,
        config: &BarConfig,
        scale: ScaleFactor,
    ) -> Result<Vec<u8>, WeirError> {
        let (_, _, byte_len) = scaled_surface_layout(frame, scale)?;
        let mut out = vec![0u8; byte_len];
        self.render_into_argb8888_scaled(frame, config, scale, &mut out)?;
        Ok(out)
    }

    /// 将布局帧以 `1.0x` 缩放直接光栅化到调用方提供的 ARGB8888 目标切片。
    pub fn render_into_argb8888(
        &mut self,
        frame: &BarFrame,
        config: &BarConfig,
        target: &mut [u8],
    ) -> Result<(), WeirError> {
        self.render_into_argb8888_scaled(frame, config, ScaleFactor::ONE, target)
    }

    /// 将布局帧按指定缩放因子直接光栅化到调用方提供的 ARGB8888 目标切片。
    pub fn render_into_argb8888_scaled(
        &mut self,
        frame: &BarFrame,
        config: &BarConfig,
        scale: ScaleFactor,
        target: &mut [u8],
    ) -> Result<(), WeirError> {
        let (phys_width, phys_height, expected) = scaled_surface_layout(frame, scale)?;
        if target.len() < expected {
            return Err(WeirError::BufferTooSmall {
                expected,
                actual: target.len(),
            });
        }

        let mut pixmap =
            Pixmap::new(phys_width, phys_height).ok_or(WeirError::InvalidSurfaceSize {
                width: phys_width,
                height: phys_height,
            })?;

        let bar_bg = config.theme.effective_bar_bg(frame.focused);
        pixmap.fill(to_skia_color(bar_bg));

        let line_height = self.primary_line_height(config);

        for slot in &frame.tags {
            let style = tag_style(slot.state, frame.focused, config);
            let phys_bounds = scale.scale_rect(slot.bounds);
            fill_rect(&mut pixmap, phys_bounds, style.bg, BlendMode::Source);
            self.draw_text(
                &mut pixmap,
                TextDrawRequest {
                    text: &slot.label,
                    logical_bounds: slot.bounds,
                    phys_bounds,
                    fg: style.fg,
                    config,
                    line_height,
                    scale,
                    align: TextAlign::Center,
                },
            );
        }

        let text_sections = [
            frame
                .layout
                .as_ref()
                .map(|sec| (sec.text.as_str(), sec.bounds, config.theme.layout)),
            frame
                .mode
                .as_ref()
                .map(|sec| (sec.text.as_str(), sec.bounds, config.theme.mode)),
            frame
                .title
                .as_ref()
                .map(|sec| (sec.text.as_str(), sec.bounds, config.theme.title)),
        ];
        for (text, bounds, style) in text_sections.into_iter().flatten() {
            if let Some(bg) = style.bg {
                let phys_bounds = scale.scale_rect(bounds);
                fill_rect(&mut pixmap, phys_bounds, bg, BlendMode::Source);
            }
            let logical_inset = inset_section_bounds(bounds, config.section_padding_x);
            let phys_inset = scale.scale_rect(logical_inset);
            let fg = config.theme.effective_section_fg(style, frame.focused);
            self.draw_text(
                &mut pixmap,
                TextDrawRequest {
                    text,
                    logical_bounds: logical_inset,
                    phys_bounds: phys_inset,
                    fg,
                    config,
                    line_height,
                    scale,
                    align: TextAlign::Left,
                },
            );
        }

        if let Some(status) = &frame.status {
            if let Some(bg) = config.theme.status.bg {
                let phys_bounds = scale.scale_rect(status.bounds);
                fill_rect(&mut pixmap, phys_bounds, bg, BlendMode::Source);
            }
            self.draw_status_section(&mut pixmap, status, config, line_height, scale);
        }

        copy_rgba_premultiplied_to_argb8888(pixmap.data(), &mut target[..expected]);
        Ok(())
    }

    /// 逐片段绘制 **StatusLine**（支持局部前景与局部背景色块，越界自动裁剪）。
    fn draw_status_section(
        &mut self,
        pixmap: &mut Pixmap,
        status: &StatusSection,
        config: &BarConfig,
        line_height: f32,
        scale: ScaleFactor,
    ) {
        let logical_inset = inset_section_bounds(status.bounds, config.section_padding_x);
        let phys_inset = scale.scale_rect(logical_inset);
        if phys_inset.width == 0 || phys_inset.height == 0 {
            return;
        }

        let scale_f32 = scale.as_f32();
        let phys_line_height = line_height * scale_f32;
        let y_offset =
            phys_inset.y as f32 + ((phys_inset.height as f32 - phys_line_height) * 0.5).max(0.0);
        let phys_inset_right = phys_inset
            .x
            .saturating_add(i32::try_from(phys_inset.width).unwrap_or(i32::MAX));
        let mut logical_cursor_x = logical_inset.x;

        for segment in status.segments() {
            let phys_x0 = scale.scale_coord(logical_cursor_x).max(phys_inset.x);
            if phys_x0 >= phys_inset_right {
                break;
            }
            let buffer = self.shape_single_line(segment.text, config, line_height, None);
            let seg_logical_w = buffer_max_line_width(&buffer);
            let next_logical_x =
                logical_cursor_x.saturating_add(i32::try_from(seg_logical_w).unwrap_or(i32::MAX));
            let phys_x1 = scale.scale_coord(next_logical_x).min(phys_inset_right);
            let bg_w = u32::try_from(phys_x1.saturating_sub(phys_x0)).unwrap_or(0);
            if let Some(bg_color) = segment.bg
                && bg_w > 0
            {
                fill_rect(
                    pixmap,
                    Rect {
                        x: phys_x0,
                        y: phys_inset.y,
                        width: bg_w,
                        height: phys_inset.height,
                    },
                    bg_color,
                    BlendMode::SourceOver,
                );
            }
            self.draw_buffer_glyphs(
                pixmap,
                &buffer,
                GlyphDrawTarget {
                    clip_bounds: phys_inset,
                    scale_f32,
                    y_offset,
                    fg: segment.fg,
                },
                |_line_w| phys_x0 as f32,
            );
            logical_cursor_x = next_logical_x;
        }
    }

    /// 共享单行文本整形辅助函数（先按需加载主字体与缺失字符回退字体）。
    fn shape_single_line(
        &mut self,
        text: &str,
        config: &BarConfig,
        line_height: f32,
        max_size: Option<(f32, f32)>,
    ) -> Buffer {
        self.ensure_fonts_for_text(text, config);
        let metrics = Metrics::new(config.font_size, line_height);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        let attrs = build_attrs(config, &self.resolved_families);

        {
            let mut borrowed = buffer.borrow_with(&mut self.font_system);
            borrowed.set_wrap(Wrap::None);
            if let Some((w, h)) = max_size {
                borrowed.set_size(Some(w), Some(h));
            } else {
                borrowed.set_size(None, None);
            }
            borrowed.set_text(text, &attrs, Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }

        buffer
    }

    /// 确保当前配置的主字体与文本涉及的字符回退字体均已装载。
    fn ensure_fonts_for_text(&mut self, text: &str, config: &BarConfig) {
        self.ensure_primary_font(config);
        if self.system_fonts_loaded {
            return;
        }

        let mut db_changed = false;
        for ch in text.chars() {
            if ch.is_control() || self.covered_chars.contains(&ch) {
                continue;
            }
            if self.loaded_face_has_char(ch) {
                self.covered_chars.insert(ch);
                continue;
            }

            let pattern = format!(":charset={:x}", ch as u32);
            match query_fc_match(&pattern) {
                FcMatchOutcome::Matched { path, .. } => {
                    if self.load_font_file_once(&path) {
                        db_changed = true;
                    }
                    self.covered_chars.insert(ch);
                }
                FcMatchOutcome::NoResult => {
                    self.covered_chars.insert(ch);
                }
                FcMatchOutcome::Unavailable => {
                    self.fallback_to_system_fonts();
                    return;
                }
            }
        }

        if db_changed {
            self.refresh_font_system();
        }
    }

    /// 按配置主字体名（默认 `"monospace"`）解析并按需装载单个主字体文件。
    fn ensure_primary_font(&mut self, config: &BarConfig) {
        if self.system_fonts_loaded {
            return;
        }
        let requested = config
            .font_family
            .as_deref()
            .filter(|family| !family.trim().is_empty())
            .unwrap_or("monospace");
        if self.resolved_families.contains_key(requested) {
            return;
        }

        match query_fc_match(requested) {
            FcMatchOutcome::Matched { family, path } => {
                let mut db_changed = self.load_font_file_once(&path);
                if requested == "monospace" && !family.is_empty() {
                    self.font_system.db_mut().set_monospace_family(&family);
                    db_changed = true;
                }
                let resolved = (!family.is_empty()).then_some(family);
                self.resolved_families
                    .insert(requested.to_string(), resolved);
                if db_changed {
                    self.refresh_font_system();
                }
            }
            FcMatchOutcome::NoResult => {
                self.resolved_families.insert(requested.to_string(), None);
            }
            FcMatchOutcome::Unavailable => {
                self.fallback_to_system_fonts();
            }
        }
    }

    fn loaded_face_has_char(&mut self, ch: char) -> bool {
        for &(face_id, weight) in &self.loaded_faces {
            if let Some(font) = self.font_system.get_font(face_id, weight)
                && font.as_swash().charmap().map(ch) != 0
            {
                return true;
            }
        }
        false
    }

    fn load_font_file_once(&mut self, path: &Path) -> bool {
        if self.loaded_font_files.contains(path) {
            return false;
        }
        let before = self.font_system.db().len();
        if let Err(err) = self.font_system.db_mut().load_font_file(path) {
            debug!(path = %path.display(), error = %err, "按需加载字体文件失败");
            return false;
        }
        self.loaded_font_files.insert(path.to_path_buf());
        if self.font_system.db().len() > before {
            self.sync_loaded_faces();
            return true;
        }
        false
    }

    fn sync_loaded_faces(&mut self) {
        self.loaded_faces = self
            .font_system
            .db()
            .faces()
            .map(|face| (face.id, Weight(face.weight.0)))
            .collect();
    }

    fn refresh_font_system(&mut self) {
        let db = std::mem::replace(self.font_system.db_mut(), fontdb::Database::new());
        self.font_system = FontSystem::new_with_locale_and_db(self.locale.clone(), db);
    }

    fn fallback_to_system_fonts(&mut self) {
        if self.system_fonts_loaded {
            return;
        }
        debug!("fc-match 不可用，回退至全系统字体扫描");
        self.font_system.db_mut().load_system_fonts();
        self.sync_loaded_faces();
        self.system_fonts_loaded = true;
        self.refresh_font_system();
    }

    /// 基于主字体（或默认系统字体）度量计算逻辑行高。
    fn primary_line_height(&mut self, config: &BarConfig) -> f32 {
        let fallback = (config.font_size * 1.25).ceil().max(config.font_size);
        let buffer = self.shape_single_line("Ag", config, fallback, None);

        let Some((font_id, font_weight)) = buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .next()
            .map(|glyph| (glyph.font_id, glyph.font_weight))
        else {
            return fallback;
        };

        let Some(font) = self.font_system.get_font(font_id, font_weight) else {
            return fallback;
        };

        let metrics = font.metrics();
        let upem = f32::from(metrics.units_per_em);
        if upem <= 0.0 {
            return fallback;
        }
        let line_units = metrics.ascent - metrics.descent + metrics.leading.max(0.0);
        let computed = (line_units / upem * config.font_size).ceil();
        if computed.is_finite() && computed >= config.font_size {
            computed
        } else {
            fallback
        }
    }

    /// 使用 `cosmic-text` 对单行文本整形并光栅化到 `Pixmap`。
    fn draw_text(&mut self, pixmap: &mut Pixmap, req: TextDrawRequest<'_>) {
        if req.text.is_empty()
            || req.logical_bounds.width == 0
            || req.logical_bounds.height == 0
            || req.phys_bounds.width == 0
            || req.phys_bounds.height == 0
        {
            return;
        }

        let buffer = self.shape_single_line(
            req.text,
            req.config,
            req.line_height,
            Some((
                req.logical_bounds.width as f32,
                req.logical_bounds.height as f32,
            )),
        );

        let scale_f32 = req.scale.as_f32();
        let phys_line_height = req.line_height * scale_f32;
        let y_offset = req.phys_bounds.y as f32
            + ((req.phys_bounds.height as f32 - phys_line_height) * 0.5).max(0.0);

        self.draw_buffer_glyphs(
            pixmap,
            &buffer,
            GlyphDrawTarget {
                clip_bounds: req.phys_bounds,
                scale_f32,
                y_offset,
                fg: req.fg,
            },
            |line_w| match req.align {
                TextAlign::Left => req.phys_bounds.x as f32,
                TextAlign::Center => {
                    req.phys_bounds.x as f32
                        + ((req.phys_bounds.width as f32 - line_w * scale_f32) * 0.5).max(0.0)
                }
            },
        );
    }

    /// 将已整形 `Buffer` 的字形按物理缩放倍率光栅化并裁剪合成到 `Pixmap`。
    fn draw_buffer_glyphs(
        &mut self,
        pixmap: &mut Pixmap,
        buffer: &Buffer,
        target: GlyphDrawTarget,
        mut x_for_line: impl FnMut(f32) -> f32,
    ) {
        for run in buffer.layout_runs() {
            let x_offset = x_for_line(run.line_w);
            for glyph in run.glyphs {
                let physical = glyph.physical(
                    (x_offset, target.y_offset + run.line_y * target.scale_f32),
                    target.scale_f32,
                );
                let Some(image) = self
                    .swash_cache
                    .get_image(&mut self.font_system, physical.cache_key)
                else {
                    continue;
                };

                blend_swash_image(
                    pixmap,
                    target.clip_bounds,
                    physical.x,
                    physical.y,
                    image,
                    target.fg,
                );
            }
        }
    }
}

impl TextMeasurer for BarRenderer {
    fn measure_text_width(&mut self, text: &str, config: &BarConfig) -> u32 {
        if text.is_empty() {
            return 0;
        }
        let line_height = self.primary_line_height(config);
        let buffer = self.shape_single_line(text, config, line_height, None);
        buffer_max_line_width(&buffer)
    }
}

fn buffer_max_line_width(buffer: &Buffer) -> u32 {
    let max_w = buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0_f32, f32::max);
    max_w.ceil().max(0.0) as u32
}

fn inset_section_bounds(bounds: Rect, padding_x: u32) -> Rect {
    Rect {
        x: bounds
            .x
            .saturating_add(i32::try_from(padding_x).unwrap_or(0)),
        y: bounds.y,
        width: bounds.width.saturating_sub(padding_x.saturating_mul(2)),
        height: bounds.height,
    }
}

struct TextDrawRequest<'a> {
    text: &'a str,
    logical_bounds: Rect,
    phys_bounds: Rect,
    fg: Color,
    config: &'a BarConfig,
    line_height: f32,
    scale: ScaleFactor,
    align: TextAlign,
}

struct GlyphDrawTarget {
    clip_bounds: Rect,
    scale_f32: f32,
    y_offset: f32,
    fg: Color,
}

#[derive(Debug, Clone, Copy)]
enum TextAlign {
    Left,
    Center,
}

#[derive(Debug, Clone, Copy)]
struct ClipBounds {
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
}

fn build_attrs<'a>(
    config: &'a BarConfig,
    resolved_families: &'a HashMap<String, Option<String>>,
) -> Attrs<'a> {
    let base = Attrs::new();
    match config.font_family.as_deref() {
        Some(family) if !family.is_empty() => {
            let effective = resolved_families
                .get(family)
                .and_then(|opt| opt.as_deref())
                .unwrap_or(family);
            base.family(Family::Name(effective))
        }
        _ => base.family(Family::Monospace),
    }
}

fn detect_locale() -> String {
    for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.split('.').next().unwrap_or("").trim();
            if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                return trimmed.replace('_', "-");
            }
        }
    }
    "en-US".to_string()
}

enum FcMatchOutcome {
    Matched { family: String, path: PathBuf },
    NoResult,
    Unavailable,
}

fn query_fc_match(pattern: &str) -> FcMatchOutcome {
    let output = match Command::new("fc-match")
        .args(["-f", "%{family}\t%{file}\n", pattern])
        .output()
    {
        Ok(out) => out,
        Err(err) if err.kind() == ErrorKind::NotFound => return FcMatchOutcome::Unavailable,
        Err(_) => return FcMatchOutcome::NoResult,
    };
    if !output.status.success() {
        return FcMatchOutcome::NoResult;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(line) = stdout.lines().next() else {
        return FcMatchOutcome::NoResult;
    };
    let Some((families, path_str)) = line.split_once('\t') else {
        return FcMatchOutcome::NoResult;
    };
    let family = families.split(',').next().unwrap_or("").trim().to_string();
    let path = path_str.trim();
    if path.is_empty() {
        return FcMatchOutcome::NoResult;
    }
    FcMatchOutcome::Matched {
        family,
        path: PathBuf::from(path),
    }
}

fn tag_style(state: TagVisualState, focused_bar: bool, config: &BarConfig) -> StylePair {
    match state {
        TagVisualState::Focused => {
            if focused_bar {
                config.theme.tag_focused
            } else {
                config.theme.tag_unfocused
            }
        }
        TagVisualState::Occupied => config.theme.tag_occupied,
        TagVisualState::Urgent => config.theme.tag_urgent,
        TagVisualState::Empty => config.theme.tag_empty,
    }
}

fn to_skia_color(color: Color) -> SkiaColor {
    SkiaColor::from_rgba8(color.r, color.g, color.b, color.a)
}

/// 按指定混合模式填充矩形区域（`Source` 用于 **Tag** 整块替换，`SourceOver` 用于状态片段局部背景）。
fn fill_rect(pixmap: &mut Pixmap, rect: Rect, color: Color, blend_mode: BlendMode) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let Some(skia_rect) = SkiaRect::from_xywh(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    ) else {
        return;
    };
    let mut paint = Paint {
        blend_mode,
        anti_alias: false,
        ..Paint::default()
    };
    paint.set_color(to_skia_color(color));
    pixmap.fill_rect(skia_rect, &paint, Transform::identity(), None);
}

fn scaled_surface_layout(
    frame: &BarFrame,
    scale: ScaleFactor,
) -> Result<(u32, u32, usize), WeirError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(WeirError::InvalidSurfaceSize {
            width: frame.width,
            height: frame.height,
        });
    }
    let phys_width = scale.scale_size(frame.width);
    let phys_height = scale.scale_size(frame.height);
    let byte_len = expected_argb8888_len(phys_width, phys_height)?;
    Ok((phys_width, phys_height, byte_len))
}

fn expected_argb8888_len(width: u32, height: u32) -> Result<usize, WeirError> {
    if width == 0 || height == 0 {
        return Err(WeirError::InvalidSurfaceSize { width, height });
    }
    width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or(WeirError::InvalidSurfaceSize { width, height })
}

/// 将 `tiny-skia` 的预乘 RGBA8 像素转为 Wayland `wl_shm::Format::Argb8888`（小端 `[B, G, R, A]`）。
fn copy_rgba_premultiplied_to_argb8888(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

fn clip_bounds(bounds: Rect, pixmap: &Pixmap) -> ClipBounds {
    ClipBounds {
        min_x: bounds.x.max(0),
        min_y: bounds.y.max(0),
        max_x: bounds
            .x
            .saturating_add(i32::try_from(bounds.width).unwrap_or(i32::MAX))
            .min(i32::try_from(pixmap.width()).unwrap_or(i32::MAX)),
        max_y: bounds
            .y
            .saturating_add(i32::try_from(bounds.height).unwrap_or(i32::MAX))
            .min(i32::try_from(pixmap.height()).unwrap_or(i32::MAX)),
    }
}

/// 将 `cosmic-text` 光栅化后的单字形位图合成到 `Pixmap` 的裁剪区域内。
fn blend_swash_image(
    pixmap: &mut Pixmap,
    bounds: Rect,
    phys_x: i32,
    phys_y: i32,
    image: &SwashImage,
    fg: Color,
) {
    let gx = phys_x + image.placement.left;
    let gy = phys_y - image.placement.top;
    let gw = image.placement.width as usize;
    let gh = image.placement.height as usize;
    if gw == 0 || gh == 0 {
        return;
    }

    let clip = clip_bounds(bounds, pixmap);
    let y0 = gy.max(clip.min_y);
    let y1 = gy.saturating_add(gh as i32).min(clip.max_y);
    let x0 = gx.max(clip.min_x);
    let x1 = gx.saturating_add(gw as i32).min(clip.max_x);
    if y0 >= y1 || x0 >= x1 {
        return;
    }

    let src_y_skip = (y0 - gy) as usize;
    let src_x_skip = (x0 - gx) as usize;
    let row_count = (y1 - y0) as usize;
    let col_count = (x1 - x0) as usize;
    let stride = pixmap.width() as usize;
    let bytes_per_cell = match image.content {
        SwashContent::Mask => 1,
        SwashContent::SubpixelMask => 3,
        SwashContent::Color => 4,
    };

    let dst_rows = pixmap
        .data_mut()
        .chunks_exact_mut(stride * 4)
        .skip(y0 as usize)
        .take(row_count);
    let src_rows = image
        .data
        .chunks_exact(gw * bytes_per_cell)
        .skip(src_y_skip)
        .take(row_count);

    for (src_row, dst_row) in src_rows.zip(dst_rows) {
        let src_cells = src_row
            .chunks_exact(bytes_per_cell)
            .skip(src_x_skip)
            .take(col_count);
        let dst_pixels = dst_row
            .chunks_exact_mut(4)
            .skip(x0 as usize)
            .take(col_count);

        for (src_cell, dst_pixel) in src_cells.zip(dst_pixels) {
            let src_color = match image.content {
                SwashContent::Mask => {
                    let cov = src_cell[0];
                    if cov == 0 {
                        continue;
                    }
                    let alpha = ((u16::from(fg.a) * u16::from(cov)) / 255) as u8;
                    Color::rgba(fg.r, fg.g, fg.b, alpha)
                }
                SwashContent::Color => {
                    let alpha = src_cell[3];
                    if alpha == 0 {
                        continue;
                    }
                    Color::rgba(src_cell[0], src_cell[1], src_cell[2], alpha)
                }
                SwashContent::SubpixelMask => {
                    let avg_cov =
                        ((u16::from(src_cell[0]) + u16::from(src_cell[1]) + u16::from(src_cell[2]))
                            / 3) as u8;
                    if avg_cov == 0 {
                        continue;
                    }
                    let alpha = ((u16::from(fg.a) * u16::from(avg_cov)) / 255) as u8;
                    Color::rgba(fg.r, fg.g, fg.b, alpha)
                }
            };
            blend_src_over(dst_pixel, src_color);
        }
    }
}

/// 将非预乘前景色按 Porter-Duff `SrcOver` 合成到预乘 RGBA8 目标像素切片。
#[inline]
fn blend_src_over(dst: &mut [u8], src: Color) {
    if src.a == 255 {
        dst[0] = src.r;
        dst[1] = src.g;
        dst[2] = src.b;
        dst[3] = 255;
        return;
    }
    let a = u16::from(src.a);
    let inv_a = 255 - a;
    let src_r = (u16::from(src.r) * a) / 255;
    let src_g = (u16::from(src.g) * a) / 255;
    let src_b = (u16::from(src.b) * a) / 255;

    dst[0] = (src_r + (u16::from(dst[0]) * inv_a) / 255).min(255) as u8;
    dst[1] = (src_g + (u16::from(dst[1]) * inv_a) / 255).min(255) as u8;
    dst[2] = (src_b + (u16::from(dst[2]) * inv_a) / 255).min(255) as u8;
    dst[3] = (a + (u16::from(dst[3]) * inv_a) / 255).min(255) as u8;
}
