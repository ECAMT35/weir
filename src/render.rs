//! 纯 Rust 像素光栅化器（`cosmic-text` + `tiny-skia` -> ARGB8888）。

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent, SwashImage,
    Weight, Wrap, fontdb,
};
use tiny_skia::{BlendMode, Color as SkiaColor, Paint, Pixmap, Rect as SkiaRect, Transform};
use tracing::{debug, error};

use crate::engine::TextMeasurer;
use crate::error::WeirError;
use crate::model::{
    BarConfig, BarFrame, Color, Rect, ScaleFactor, StatusSection, StylePair, TagVisualState,
};

/// 内部字体探针配置接缝（支持测试注入探针命令、超时上限与系统字体回退开关）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FontProbeConfig {
    /// 字体查询命令路径或可执行文件名（默认 `"fc-match"`）。
    pub(crate) command: PathBuf,
    /// 单次探针执行超时上限（默认 `2s`）。
    pub(crate) timeout: Duration,
    /// 当探针不可用、无结果或匹配字体无法产生可用字面时，是否允许回退至系统全量字体扫描。
    pub(crate) allow_system_fallback: bool,
}

impl Default for FontProbeConfig {
    fn default() -> Self {
        Self {
            command: PathBuf::from("fc-match"),
            timeout: Duration::from_secs(2),
            allow_system_fallback: true,
        }
    }
}

/// 基于 `cosmic-text` 与 `tiny-skia` 的纯 CPU 状态栏渲染器。
///
/// 默认通过 `fc-match` 按需懒加载主字体与缺失字符回退字体，避免启动时全盘扫描系统字体库；
/// 若运行环境未安装 `fc-match`，自动回退至 `fontdb` 全量系统字体发现。
pub struct BarRenderer {
    locale: String,
    probe_config: FontProbeConfig,
    font_system: FontSystem,
    swash_cache: SwashCache,
    loaded_font_files: HashSet<PathBuf>,
    failed_font_files: HashSet<PathBuf>,
    loaded_faces: Vec<(fontdb::ID, Weight)>,
    resolved_families: HashMap<String, Option<String>>,
    active_index_family: Option<String>,
    font_index: Vec<FontIndexEntry>,
    covered_chars: HashSet<char>,
    missing_chars: HashSet<char>,
    system_fonts_loaded: bool,
    usable_face_cache: Option<bool>,
    no_usable_font_logged: bool,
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
        Self::with_probe_config(FontProbeConfig::default())
    }

    /// 使用指定探针配置构造渲染器（内部测试接缝，避免修改全局环境变量）。
    #[must_use]
    pub(crate) fn with_probe_config(probe_config: FontProbeConfig) -> Self {
        let locale = detect_locale();
        let db = fontdb::Database::new();
        Self {
            font_system: FontSystem::new_with_locale_and_db(locale.clone(), db),
            locale,
            probe_config,
            swash_cache: SwashCache::new(),
            loaded_font_files: HashSet::new(),
            failed_font_files: HashSet::new(),
            loaded_faces: Vec::new(),
            resolved_families: HashMap::new(),
            active_index_family: None,
            font_index: Vec::new(),
            covered_chars: HashSet::new(),
            missing_chars: HashSet::new(),
            system_fonts_loaded: false,
            usable_face_cache: None,
            no_usable_font_logged: false,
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
        if !self.has_usable_face() && !self.no_usable_font_logged {
            error!("字体库无任何可用字面，跳过文本整形并仅绘制背景与色块");
            self.no_usable_font_logged = true;
        }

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
            let Some(buffer) = self.shape_single_line(segment.text, config, line_height, None)
            else {
                continue;
            };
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

    /// 共享单行文本整形辅助函数（先按需加载主字体与缺失字符回退字体；无可用字面时安全跳过整形）。
    fn shape_single_line(
        &mut self,
        text: &str,
        config: &BarConfig,
        line_height: f32,
        max_size: Option<(f32, f32)>,
    ) -> Option<Buffer> {
        self.ensure_fonts_for_text(text, config);
        if !self.has_usable_face() {
            return None;
        }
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

        Some(buffer)
    }

    /// 按配置目标字体族一次性预热内存字体索引并装载首个可用主字体（幂等）。
    pub fn warm_font_index(&mut self, config: &BarConfig) {
        if self.system_fonts_loaded {
            return;
        }
        let requested = requested_font_family(config);
        if self.active_index_family.as_deref() == Some(requested) {
            return;
        }

        self.active_index_family = None;
        self.font_index.clear();
        self.missing_chars.clear();
        self.covered_chars.clear();
        self.failed_font_files.clear();
        self.resolved_families.clear();

        let entries = match query_fc_match_series(&self.probe_config, requested) {
            FcMatchSeriesOutcome::Entries(entries) if !entries.is_empty() => entries,
            FcMatchSeriesOutcome::Entries(_)
            | FcMatchSeriesOutcome::NoResult
            | FcMatchSeriesOutcome::Unavailable => {
                debug!(
                    requested = requested,
                    "主字体索引查询无结果或探针不可用，回退至系统全量字体扫描"
                );
                self.fallback_to_system_fonts();
                return;
            }
        };

        let mut primary_resolved = false;
        for entry in &entries {
            let mut db_changed = match self.ensure_candidate_loaded(&entry.path) {
                CandidateLoad::AlreadyLoaded => false,
                CandidateLoad::NewlyLoaded => true,
                CandidateLoad::Failed => continue,
            };

            if self.has_usable_face() {
                if requested == "monospace" && !entry.family.is_empty() {
                    self.font_system
                        .db_mut()
                        .set_monospace_family(&entry.family);
                    db_changed = true;
                }
                let resolved = (!entry.family.is_empty()).then(|| entry.family.clone());
                self.resolved_families
                    .insert(requested.to_string(), resolved);
                if db_changed {
                    self.refresh_font_system();
                }
                primary_resolved = true;
                break;
            }
        }

        if primary_resolved {
            self.active_index_family = Some(requested.to_string());
            self.font_index = entries;
        } else {
            debug!(
                requested = requested,
                "索引中全部候选字体均未产生可用字面，回退至系统全量字体扫描"
            );
            self.resolved_families.clear();
            self.fallback_to_system_fonts();
        }
    }

    /// 确保当前配置的主字体与文本涉及的字符回退字体均已装载（渲染与测量期零子进程派生）。
    fn ensure_fonts_for_text(&mut self, text: &str, config: &BarConfig) {
        self.warm_font_index(config);
        if self.system_fonts_loaded {
            return;
        }

        let mut db_changed = false;
        for ch in text.chars() {
            if ch.is_control()
                || self.covered_chars.contains(&ch)
                || self.missing_chars.contains(&ch)
            {
                continue;
            }
            if self.loaded_face_has_char(ch) {
                self.covered_chars.insert(ch);
                continue;
            }

            if self.try_load_fallback_for_char(ch, &mut db_changed) {
                self.covered_chars.insert(ch);
            } else {
                self.missing_chars.insert(ch);
            }
        }

        if db_changed {
            // 新字体入库时清空缺失字符集，允许后续帧复核此前被判缺失的字符。
            self.missing_chars.clear();
            self.refresh_font_system();
        }
    }

    /// 尝试按需装载候选字体文件，并在失败时记入失败集合以免后续重复尝试。
    fn ensure_candidate_loaded(&mut self, path: &Path) -> CandidateLoad {
        if self.failed_font_files.contains(path) {
            return CandidateLoad::Failed;
        }
        if self.loaded_font_files.contains(path) {
            return CandidateLoad::AlreadyLoaded;
        }
        if self.load_font_file_once(path) {
            CandidateLoad::NewlyLoaded
        } else {
            self.failed_font_files.insert(path.to_path_buf());
            CandidateLoad::Failed
        }
    }

    /// 在纯内存区间索引中按优先级顺序尝试加载覆盖目标字符的首个有效候选字体文件。
    fn try_load_fallback_for_char(&mut self, ch: char, db_changed: &mut bool) -> bool {
        let cp = ch as u32;
        let entries = std::mem::take(&mut self.font_index);
        let mut covered = false;
        for entry in &entries {
            if !entry.covers(cp) {
                continue;
            }
            if let CandidateLoad::NewlyLoaded = self.ensure_candidate_loaded(&entry.path) {
                *db_changed = true;
                if self.loaded_face_has_char(ch) {
                    covered = true;
                    break;
                }
            }
        }
        self.font_index = entries;
        covered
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
        if self.font_system.db().len() <= before {
            debug!(path = %path.display(), "字体文件未向字体库添加任何字面");
            return false;
        }
        self.invalidate_usable_face_cache();
        let new_faces: Vec<(fontdb::ID, Weight)> = self
            .font_system
            .db()
            .faces()
            .filter(|face| !self.loaded_faces.iter().any(|&(id, _)| id == face.id))
            .map(|face| (face.id, Weight(face.weight.0)))
            .collect();
        if !self.any_face_usable(&new_faces) {
            for (face_id, _) in new_faces {
                self.font_system.db_mut().remove_face(face_id);
            }
            debug!(path = %path.display(), "字体文件未包含可打开的可用字面");
            return false;
        }
        self.loaded_font_files.insert(path.to_path_buf());
        self.sync_loaded_faces();
        true
    }

    fn invalidate_usable_face_cache(&mut self) {
        self.usable_face_cache = None;
        self.no_usable_font_logged = false;
    }

    fn any_face_usable(&mut self, faces: &[(fontdb::ID, Weight)]) -> bool {
        faces
            .iter()
            .any(|&(face_id, weight)| self.font_system.get_font(face_id, weight).is_some())
    }

    fn has_usable_face(&mut self) -> bool {
        if let Some(usable) = self.usable_face_cache {
            return usable;
        }
        if self.font_system.db().is_empty() {
            self.usable_face_cache = Some(false);
            return false;
        }
        let faces: Vec<(fontdb::ID, Weight)> = self
            .font_system
            .db()
            .faces()
            .map(|face| (face.id, Weight(face.weight.0)))
            .collect();
        let usable = self.any_face_usable(&faces);
        self.usable_face_cache = Some(usable);
        usable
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
        self.invalidate_usable_face_cache();
    }

    fn fallback_to_system_fonts(&mut self) {
        if self.system_fonts_loaded {
            return;
        }
        self.active_index_family = None;
        self.font_index.clear();
        if !self.probe_config.allow_system_fallback {
            debug!("已禁用系统字体回退，保留当前字体库状态");
            self.system_fonts_loaded = true;
            self.invalidate_usable_face_cache();
            return;
        }
        debug!("fc-match 不可用，回退至全系统字体扫描");
        self.font_system.db_mut().load_system_fonts();
        self.sync_loaded_faces();
        self.invalidate_usable_face_cache();
        self.system_fonts_loaded = true;
        self.refresh_font_system();
    }

    /// 基于主字体（或默认系统字体）度量计算逻辑行高。
    fn primary_line_height(&mut self, config: &BarConfig) -> f32 {
        let fallback = (config.font_size * 1.25).ceil().max(config.font_size);
        let Some(buffer) = self.shape_single_line("Ag", config, fallback, None) else {
            return fallback;
        };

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

        let Some(buffer) = self.shape_single_line(
            req.text,
            req.config,
            req.line_height,
            Some((
                req.logical_bounds.width as f32,
                req.logical_bounds.height as f32,
            )),
        ) else {
            return;
        };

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
        let Some(buffer) = self.shape_single_line(text, config, line_height, None) else {
            return 0;
        };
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

fn explicit_font_family(config: &BarConfig) -> Option<&str> {
    config
        .font_family
        .as_deref()
        .map(str::trim)
        .filter(|family| !family.is_empty())
}

fn requested_font_family(config: &BarConfig) -> &str {
    explicit_font_family(config).unwrap_or("monospace")
}

fn build_attrs<'a>(
    config: &'a BarConfig,
    resolved_families: &'a HashMap<String, Option<String>>,
) -> Attrs<'a> {
    let base = Attrs::new();
    match explicit_font_family(config) {
        Some(family) => {
            let effective = resolved_families
                .get(family)
                .and_then(|opt| opt.as_deref())
                .unwrap_or(family);
            base.family(Family::Name(effective))
        }
        None => base.family(Family::Monospace),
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

const MAX_PROBE_STDOUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CodepointRange {
    start: u32,
    end: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Charset(Vec<CodepointRange>);

impl Charset {
    fn parse(raw: &str) -> Self {
        let mut ranges = Vec::new();
        for token in raw.split_whitespace() {
            let parsed = if let Some((start_hex, end_hex)) = token.split_once('-') {
                match (
                    u32::from_str_radix(start_hex, 16),
                    u32::from_str_radix(end_hex, 16),
                ) {
                    (Ok(start), Ok(end)) if start <= end && end <= 0x10_FFFF => {
                        Some(CodepointRange { start, end })
                    }
                    _ => None,
                }
            } else {
                u32::from_str_radix(token, 16)
                    .ok()
                    .filter(|&cp| cp <= 0x10_FFFF)
                    .map(|cp| CodepointRange { start: cp, end: cp })
            };
            if let Some(range) = parsed {
                ranges.push(range);
            }
        }
        let mut charset = Self(ranges);
        charset.normalize();
        charset
    }

    fn normalize(&mut self) {
        if self.0.is_empty() {
            return;
        }
        self.0.sort_unstable();
        let mut write = 0usize;
        for read in 1..self.0.len() {
            let next = self.0[read];
            let prev_end = self.0[write].end;
            if next.start <= prev_end.saturating_add(1) {
                self.0[write].end = prev_end.max(next.end);
            } else {
                write += 1;
                self.0[write] = next;
            }
        }
        self.0.truncate(write + 1);
    }

    fn contains(&self, cp: u32) -> bool {
        self.0
            .binary_search_by(|range| {
                if cp < range.start {
                    std::cmp::Ordering::Greater
                } else if cp > range.end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FontIndexEntry {
    family: String,
    path: PathBuf,
    charset: Charset,
}

impl FontIndexEntry {
    fn covers(&self, cp: u32) -> bool {
        self.charset.contains(cp)
    }
}

enum CandidateLoad {
    AlreadyLoaded,
    NewlyLoaded,
    Failed,
}

enum FcMatchSeriesOutcome {
    Entries(Vec<FontIndexEntry>),
    NoResult,
    Unavailable,
}

enum ProbeStdoutRead {
    Bytes(Vec<u8>),
    TooLarge,
    IoError,
}

fn kill_and_reap_unavailable(child: &mut std::process::Child) -> FcMatchSeriesOutcome {
    let _ = child.kill();
    let _ = child.wait();
    FcMatchSeriesOutcome::Unavailable
}

fn parse_fc_match_series(stdout_bytes: &[u8]) -> Vec<FontIndexEntry> {
    let stdout = String::from_utf8_lossy(stdout_bytes);
    let mut entries = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let Some(families) = parts.next() else {
            continue;
        };
        let Some(path_str) = parts.next() else {
            continue;
        };
        let charset_str = parts.next().unwrap_or("");
        let family = families
            .split(',')
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        let path = path_str.trim();
        if path.is_empty() {
            continue;
        }
        entries.push(FontIndexEntry {
            family,
            path: PathBuf::from(path),
            charset: Charset::parse(charset_str),
        });
    }
    entries
}

fn query_fc_match_series(
    probe_config: &FontProbeConfig,
    requested_family: &str,
) -> FcMatchSeriesOutcome {
    let mut child = match Command::new(&probe_config.command)
        .args([
            "-s",
            "-f",
            "%{family}\t%{file}\t%{charset}\n",
            requested_family,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return FcMatchSeriesOutcome::Unavailable,
    };

    let Some(stdout) = child.stdout.take() else {
        return kill_and_reap_unavailable(&mut child);
    };

    // 在独立线程以 8 MiB + 1 上限并发消费 stdout，防止超过管道缓冲导致死锁；
    // 若触发超时，主线程直接返回而不阻塞 join，避免孙进程持有管道句柄拖垮事件循环。
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.take((MAX_PROBE_STDOUT_BYTES + 1) as u64);
        let outcome = match limited.read_to_end(&mut buf) {
            Ok(_) if buf.len() > MAX_PROBE_STDOUT_BYTES => ProbeStdoutRead::TooLarge,
            Ok(_) => ProbeStdoutRead::Bytes(buf),
            Err(_) => ProbeStdoutRead::IoError,
        };
        let _ = tx.send(outcome);
    });

    let deadline = Instant::now() + probe_config.timeout;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let stdout_bytes = match rx.recv_timeout(remaining) {
        Ok(ProbeStdoutRead::Bytes(bytes)) => bytes,
        Ok(ProbeStdoutRead::TooLarge | ProbeStdoutRead::IoError) | Err(_) => {
            return kill_and_reap_unavailable(&mut child);
        }
    };

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return FcMatchSeriesOutcome::NoResult;
                }
                break;
            }
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    return kill_and_reap_unavailable(&mut child);
                }
                std::thread::sleep((deadline - now).min(Duration::from_millis(5)));
            }
            Err(_) => return kill_and_reap_unavailable(&mut child),
        }
    }

    let entries = parse_fc_match_series(&stdout_bytes);
    if entries.is_empty() {
        FcMatchSeriesOutcome::NoResult
    } else {
        FcMatchSeriesOutcome::Entries(entries)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::engine::BarEngine;
    use crate::model::{CompositorEvent, OutputId, SeatId, TagMask};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "weir-render-test-{prefix}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn write_executable(&self, name: &str, script: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, script).expect("write probe script");
            let mut perms = fs::metadata(&path).expect("script metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod probe script");
            path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn argb_le_bytes(color: Color) -> [u8; 4] {
        [color.b, color.g, color.r, color.a]
    }

    fn render_sample_bar(
        renderer: &mut BarRenderer,
        config: &BarConfig,
        width: u32,
        height: u32,
    ) -> (BarFrame, Vec<u8>) {
        let mut engine = BarEngine::new(config.clone());
        let output = OutputId(1);
        let seat = SeatId(1);
        engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
        engine.apply_event(CompositorEvent::OutputFocusedTags {
            output_id: output,
            tags: TagMask(1),
        });
        engine.apply_event(CompositorEvent::SeatFocusedOutput {
            seat_id: seat,
            output_id: output,
        });
        engine.apply_event(CompositorEvent::SeatFocusedView {
            seat_id: seat,
            title: "Terminal".to_string(),
        });
        engine.update_status_line("CPU 10%");

        let frame = engine
            .build_frame(output, width, height, renderer)
            .expect("frame should build");
        let pixels = renderer
            .render_argb8888(&frame, config)
            .expect("render should succeed without panic");
        (frame, pixels)
    }

    #[test]
    fn empty_fontdb_without_system_fallback_renders_background_without_panic() {
        let dir = TempDirGuard::new("empty-no-fallback");
        let empty_probe = dir.write_executable("fc-match-empty.sh", "#!/bin/sh\nexit 0\n");
        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: empty_probe,
            timeout: Duration::from_secs(1),
            allow_system_fallback: false,
        });
        let mut config = BarConfig::default();
        config.theme.title.bg = Some(Color::rgb(0x12, 0x34, 0x56));
        config.theme.status.bg = Some(Color::rgb(0x65, 0x43, 0x21));

        let height = renderer.bar_height(&config);
        let expected_min = config.font_size.ceil() as u32 + config.vertical_padding * 2;
        assert!(height >= expected_min);
        assert_eq!(renderer.measure_text_width("hello", &config), 0);

        let (frame, pixels) = render_sample_bar(&mut renderer, &config, 400, height);
        assert_eq!(pixels.len(), (400 * height * 4) as usize);

        // Tag 1 (Focused) 与分区背景色块应当正常绘制
        assert_eq!(&pixels[0..4], &argb_le_bytes(config.theme.tag_focused.bg));
        let title = frame.title.as_ref().expect("title section");
        let title_idx = (title.bounds.x as u32 * 4) as usize;
        assert_eq!(
            &pixels[title_idx..title_idx + 4],
            &argb_le_bytes(Color::rgb(0x12, 0x34, 0x56))
        );
        let status = frame.status.as_ref().expect("status section");
        let status_idx = (status.bounds.x as u32 * 4) as usize;
        assert_eq!(
            &pixels[status_idx..status_idx + 4],
            &argb_le_bytes(Color::rgb(0x65, 0x43, 0x21))
        );
    }

    #[test]
    fn empty_probe_result_falls_back_to_system_fonts_without_sticky_failure_cache() {
        let dir = TempDirGuard::new("empty-fallback");
        let empty_probe = dir.write_executable("fc-match-empty.sh", "#!/bin/sh\nexit 0\n");
        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: empty_probe,
            timeout: Duration::from_secs(1),
            allow_system_fallback: true,
        });
        let config = BarConfig::default();

        assert!(
            renderer.measure_text_width("Hello", &config) > 0,
            "should fall back to system fonts when primary probe returns no result"
        );
        assert!(renderer.system_fonts_loaded);
        assert!(
            !renderer.resolved_families.contains_key("monospace"),
            "failed primary lookup must not leave a sticky failure cache entry"
        );
    }

    #[test]
    fn corrupt_primary_font_falls_back_without_counting_bad_file_or_sticky_cache() {
        let dir = TempDirGuard::new("corrupt-primary");
        let corrupt_font = dir.0.join("corrupt.ttf");
        fs::write(&corrupt_font, b"not a valid sfnt font file").expect("write corrupt font");
        let probe = dir.write_executable(
            "fc-match-corrupt.sh",
            &format!(
                "#!/bin/sh\nprintf 'CorruptMono\\t{}\\n'\n",
                corrupt_font.display()
            ),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe.clone(),
            timeout: Duration::from_secs(1),
            allow_system_fallback: true,
        });
        let config = BarConfig {
            font_family: Some("CorruptMono".to_string()),
            ..BarConfig::default()
        };

        assert!(
            renderer.measure_text_width("Hello", &config) > 0,
            "corrupt primary font should fall back to system fonts"
        );
        assert_eq!(renderer.loaded_font_file_count(), 0);
        assert!(!renderer.resolved_families.contains_key("CorruptMono"));

        let mut no_fallback_renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(1),
            allow_system_fallback: false,
        });
        assert_eq!(no_fallback_renderer.measure_text_width("Hello", &config), 0);
        assert_eq!(no_fallback_renderer.loaded_font_file_count(), 0);
        assert!(
            !no_fallback_renderer
                .resolved_families
                .contains_key("CorruptMono")
        );

        let height = no_fallback_renderer.bar_height(&config);
        let (_, pixels) = render_sample_bar(&mut no_fallback_renderer, &config, 320, height);
        assert_eq!(&pixels[0..4], &argb_le_bytes(config.theme.tag_focused.bg));
    }

    #[test]
    fn unavailable_or_timed_out_probe_falls_back_without_hanging() {
        let dir = TempDirGuard::new("timeout-unavailable");
        let nonexistent = dir.0.join("missing-fc-match");
        let mut missing_renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: nonexistent,
            timeout: Duration::from_secs(1),
            allow_system_fallback: true,
        });
        let config = BarConfig::default();
        assert!(missing_renderer.measure_text_width("Hello", &config) > 0);
        assert!(missing_renderer.system_fonts_loaded);
        assert!(!missing_renderer.resolved_families.contains_key("monospace"));

        let slow_probe = dir.write_executable("fc-match-slow.sh", "#!/bin/sh\nsleep 5\n");
        let mut slow_renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: slow_probe,
            timeout: Duration::from_millis(60),
            allow_system_fallback: true,
        });
        let started = Instant::now();
        assert!(slow_renderer.measure_text_width("Hello", &config) > 0);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "probe timeout should bound execution promptly"
        );
        assert!(slow_renderer.system_fonts_loaded);
    }

    #[test]
    fn usable_face_cache_invalidates_on_load_fallback_and_refresh() {
        let dir = TempDirGuard::new("cache-invalidation");
        let empty_probe = dir.write_executable("fc-match-empty.sh", "#!/bin/sh\nexit 0\n");
        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: empty_probe,
            timeout: Duration::from_secs(1),
            allow_system_fallback: true,
        });

        assert!(!renderer.has_usable_face());
        assert_eq!(renderer.usable_face_cache, Some(false));

        // 触发系统字体回退应使缓存失效并重新发现可用字面
        renderer.fallback_to_system_fonts();
        assert_eq!(renderer.usable_face_cache, None);
        assert!(renderer.has_usable_face());
        assert_eq!(renderer.usable_face_cache, Some(true));

        // 从已加载系统库中取一个真实字体文件路径验证按需装载与 refresh 失效
        let sample_path = renderer
            .font_system
            .db()
            .faces()
            .find_map(|face| match &face.source {
                fontdb::Source::File(path) => Some(path.clone()),
                _ => None,
            })
            .expect("system fonts should include at least one file-backed face");

        let mut file_renderer = BarRenderer::with_probe_config(FontProbeConfig::default());
        assert!(!file_renderer.has_usable_face());
        assert_eq!(file_renderer.usable_face_cache, Some(false));

        assert!(file_renderer.load_font_file_once(&sample_path));
        assert_eq!(file_renderer.usable_face_cache, None);
        assert!(file_renderer.has_usable_face());
        assert_eq!(file_renderer.usable_face_cache, Some(true));

        file_renderer.refresh_font_system();
        assert_eq!(file_renderer.usable_face_cache, None);
        assert!(file_renderer.has_usable_face());
    }

    fn find_test_fonts() -> ((String, PathBuf), (String, PathBuf), (String, PathBuf)) {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), db);
        let candidates: Vec<(fontdb::ID, Weight, String, PathBuf)> = fs
            .db()
            .faces()
            .filter_map(|face| match &face.source {
                fontdb::Source::File(path) => Some((
                    face.id,
                    Weight(face.weight.0),
                    face.families.first()?.0.clone(),
                    path.clone(),
                )),
                _ => None,
            })
            .collect();

        let mut ascii1: Option<(String, PathBuf)> = None;
        let mut ascii2: Option<(String, PathBuf)> = None;
        let mut cjk: Option<(String, PathBuf)> = None;
        for (id, weight, family, path) in candidates {
            let Some(font) = fs.get_font(id, weight) else {
                continue;
            };
            let charmap = font.as_swash().charmap();
            let has_a = charmap.map('A') != 0 && charmap.map('g') != 0;
            let has_zhong = charmap.map('中') != 0;
            let has_wen = charmap.map('文') != 0;
            if has_a && !has_zhong && !has_wen {
                if ascii1.is_none() {
                    ascii1 = Some((family.clone(), path.clone()));
                } else if ascii2.is_none() && ascii1.as_ref().is_some_and(|(_, p)| p != &path) {
                    ascii2 = Some((family.clone(), path.clone()));
                }
            }
            if cjk.is_none() && has_zhong && has_wen {
                cjk = Some((family, path));
            }
            if ascii1.is_some() && ascii2.is_some() && cjk.is_some() {
                break;
            }
        }
        (
            ascii1.expect("system should have a primary ASCII font"),
            ascii2.expect("system should have a secondary non-CJK font"),
            cjk.expect("system should have a CJK font"),
        )
    }

    fn find_ascii_and_cjk_fonts() -> ((String, PathBuf), (String, PathBuf)) {
        let (ascii1, _, cjk) = find_test_fonts();
        (ascii1, cjk)
    }

    #[test]
    fn large_70kb_probe_output_completes_without_deadlock() {
        let ((family, path), _) = find_ascii_and_cjk_fonts();
        let dir = TempDirGuard::new("large-70kb");
        let payload_file = dir.0.join("large-output.txt");
        let mut content = format!("{family}\t{}\t20-7e\n", path.display());
        while content.len() < 75 * 1024 {
            content.push_str("DummyFont\t/nonexistent/dummy.ttf\t100-1ff\n");
        }
        fs::write(&payload_file, content).expect("write 75 KiB probe payload");
        let probe = dir.write_executable(
            "fc-match-75kb.sh",
            &format!("#!/bin/sh\ncat '{}'\n", payload_file.display()),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });
        let config = BarConfig::default();
        assert!(renderer.measure_text_width("Hello", &config) > 0);
        assert_eq!(renderer.loaded_font_file_count(), 1);
    }

    #[test]
    fn oversized_probe_output_is_rejected_and_falls_back() {
        let ((family, path), _) = find_ascii_and_cjk_fonts();
        let dir = TempDirGuard::new("oversized-8mb");
        let payload_file = dir.0.join("oversized-output.txt");
        let mut content = format!("{family}\t{}\t20-7e\n", path.display());
        let line = "DummyFont\t/nonexistent/dummy.ttf\t100-1ff 200-2ff 300-3ff\n";
        while content.len() <= 8 * 1024 * 1024 + 4096 {
            content.push_str(line);
        }
        fs::write(&payload_file, content).expect("write >8 MiB probe payload");
        let probe = dir.write_executable(
            "fc-match-oversized.sh",
            &format!("#!/bin/sh\ncat '{}'\n", payload_file.display()),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });
        let config = BarConfig::default();
        assert_eq!(renderer.measure_text_width("Hello", &config), 0);
        assert_eq!(renderer.loaded_font_file_count(), 0);
        assert!(renderer.system_fonts_loaded);
    }

    #[test]
    fn grandchild_holding_stdout_does_not_block_timeout_return() {
        let dir = TempDirGuard::new("grandchild-timeout");
        let probe =
            dir.write_executable("fc-match-grandchild.sh", "#!/bin/sh\nsleep 5 &\nexit 0\n");

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_millis(60),
            allow_system_fallback: true,
        });
        let config = BarConfig::default();
        let started = Instant::now();
        assert!(renderer.measure_text_width("Hello", &config) > 0);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "timeout must not block joining reader thread held open by grandchild"
        );
        assert!(renderer.system_fonts_loaded);
    }

    #[test]
    fn primary_font_skips_corrupt_head_candidate_and_resolves_first_usable_family() {
        let ((ascii_family, ascii_path), _) = find_ascii_and_cjk_fonts();
        let dir = TempDirGuard::new("primary-skip-bad");
        let corrupt_font = dir.0.join("corrupt.ttf");
        fs::write(&corrupt_font, b"corrupt sfnt").expect("write corrupt font");

        let payload_file = dir.0.join("series.txt");
        fs::write(
            &payload_file,
            format!(
                "CorruptHead\t{}\t20-7e\n{ascii_family},FallbackAlias\t{}\t20-7e\n",
                corrupt_font.display(),
                ascii_path.display()
            ),
        )
        .expect("write probe series");

        let probe = dir.write_executable(
            "fc-match-series.sh",
            &format!("#!/bin/sh\ncat '{}'\n", payload_file.display()),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });
        let config = BarConfig::default();

        assert!(renderer.measure_text_width("Hello", &config) > 0);
        assert_eq!(renderer.loaded_font_file_count(), 1);
        assert!(!renderer.system_fonts_loaded);
        assert_eq!(
            renderer.resolved_families.get("monospace"),
            Some(&Some(ascii_family))
        );
    }

    #[test]
    fn rendering_missing_chars_and_cjk_fallback_forks_zero_times_and_skips_bad_candidates() {
        let ((ascii_family, ascii_path), (other_family, other_path), (cjk_family, cjk_path)) =
            find_test_fonts();
        let dir = TempDirGuard::new("zero-fork-fallback");
        let corrupt_font = dir.0.join("corrupt-cjk.ttf");
        fs::write(&corrupt_font, b"bad font bytes").expect("write corrupt font");
        let count_file = dir.0.join("probe-calls.log");
        let payload_file = dir.0.join("series.txt");

        // 候选顺序：1) 主字体(ASCII) -> 2) 损坏 CJK 候选 -> 3) 声称覆盖 CJK 但实际缺字的正常字体 -> 4) 真实 CJK 字体
        fs::write(
            &payload_file,
            format!(
                "{ascii_family}\t{}\t20-7e\n\
                 CorruptCJK\t{}\t4e00-9fff\n\
                 {other_family}\t{}\t4e00-9fff\n\
                 {cjk_family}\t{}\t4e05-4e30 4e00-4e06 4e2d\n",
                ascii_path.display(),
                corrupt_font.display(),
                other_path.display(),
                cjk_path.display(),
            ),
        )
        .expect("write series payload");

        let probe = dir.write_executable(
            "fc-match-counted.sh",
            &format!(
                "#!/bin/sh\nprintf 'call\\n' >> '{}'\ncat '{}'\n",
                count_file.display(),
                payload_file.display()
            ),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });
        let config = BarConfig::default();

        // 1. 首次测量触发唯一一次探针，加载主字体
        assert!(renderer.measure_text_width("Hello", &config) > 0);
        assert_eq!(renderer.loaded_font_file_count(), 1);
        let calls_after_primary = fs::read_to_string(&count_file)
            .expect("read count log")
            .lines()
            .count();
        assert_eq!(calls_after_primary, 1);

        // 2. 渲染大量系统不存在的码位：零额外文件加载、零外部进程派生
        let unmapped: String = (0xE000_u32..0xE800_u32)
            .chain(0x10_FF00_u32..0x10_FF40_u32)
            .filter_map(char::from_u32)
            .collect();
        let mut engine = BarEngine::new(config.clone());
        let output = OutputId(1);
        let seat = SeatId(1);
        engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
        engine.apply_event(CompositorEvent::SeatFocusedOutput {
            seat_id: seat,
            output_id: output,
        });
        engine.apply_event(CompositorEvent::SeatFocusedView {
            seat_id: seat,
            title: unmapped,
        });
        let height = renderer.bar_height(&config);
        let frame = engine
            .build_frame(output, 400, height, &mut renderer)
            .expect("frame");
        let _ = renderer.render_argb8888(&frame, &config).expect("render");
        assert_eq!(renderer.loaded_font_file_count(), 1);
        let calls_after_missing = fs::read_to_string(&count_file)
            .expect("read count log")
            .lines()
            .count();
        assert_eq!(calls_after_missing, 1);

        // 3. 遇到 '中' (0x4e2d) 时在内存索引顺延跳过损坏文件与未覆盖字形文件，加载真实 CJK 字体且零进程派生
        assert!(renderer.measure_text_width("中", &config) > 0);
        let calls_after_cjk = fs::read_to_string(&count_file)
            .expect("read count log")
            .lines()
            .count();
        assert_eq!(calls_after_cjk, 1);
    }

    #[test]
    fn closed_interval_lookup_and_missing_char_retry_on_new_font_load() {
        let ((ascii_family, ascii_path), (cjk_family, cjk_path)) = find_ascii_and_cjk_fonts();
        let dir = TempDirGuard::new("interval-and-retry");
        let payload_file = dir.0.join("series.txt");

        // CJK 字体仅声明单码位 4e2d('中') 与不相邻/相邻区间 4e03-4e05 4e00-4e02（未声明 6587 '文'）
        fs::write(
            &payload_file,
            format!(
                "{ascii_family}\t{}\t20-7e\n\
                 {cjk_family}\t{}\t4e03-4e05 4e00-4e02 4e2d\n",
                ascii_path.display(),
                cjk_path.display(),
            ),
        )
        .expect("write series payload");

        let probe = dir.write_executable(
            "fc-match-interval.sh",
            &format!("#!/bin/sh\ncat '{}'\n", payload_file.display()),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });
        let config = BarConfig::default();

        // 先绘制 '文' (6587)：此时 CJK 字体未装载且未在索引中声明，不加载 CJK 文件
        let height = renderer.bar_height(&config);
        let (missing_frame, missing_pixels) =
            render_sample_title(&mut renderer, &config, "文", 640, height);
        assert!(missing_frame.title.is_some());
        assert_eq!(renderer.loaded_font_file_count(), 1);
        assert!(renderer.missing_chars.contains(&'文'));

        // 再测量闭区间边界码位 '\u{4e02}' 与单码位 '中'(4e2d)：加载 CJK 文件并清空缺失字符集
        assert!(renderer.measure_text_width("\u{4e02}中", &config) > 0);
        assert_eq!(renderer.loaded_font_file_count(), 2);
        assert!(!renderer.missing_chars.contains(&'文'));

        // 此前被记为缺失的 '文' 现应通过新装载字体真实渲染（像素不同于此前的缺失状态）
        let (covered_frame, covered_pixels) =
            render_sample_title(&mut renderer, &config, "文", 640, height);
        assert!(covered_frame.title.is_some());
        assert_ne!(missing_pixels, covered_pixels);
    }

    #[test]
    fn warm_font_index_is_idempotent_when_family_unchanged_or_in_system_fallback() {
        let ((ascii_family, ascii_path), _) = find_ascii_and_cjk_fonts();
        let dir = TempDirGuard::new("warm-idempotent");
        let count_file = dir.0.join("probe-calls.log");
        let payload_file = dir.0.join("series.txt");
        fs::write(
            &payload_file,
            format!("{ascii_family}\t{}\t20-7e\n", ascii_path.display()),
        )
        .expect("write probe payload");

        let probe = dir.write_executable(
            "fc-match-counted.sh",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$4\" >> '{}'\ncat '{}'\n",
                count_file.display(),
                payload_file.display()
            ),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: true,
        });
        let config = BarConfig::default();

        renderer.warm_font_index(&config);
        assert_eq!(renderer.active_index_family.as_deref(), Some("monospace"));
        assert_eq!(
            fs::read_to_string(&count_file)
                .expect("read count log")
                .lines()
                .count(),
            1
        );

        // 触发一次字符测量与缺失/失败状态写入，验证幂等跳过不会误清缓存
        assert!(renderer.measure_text_width("A文", &config) > 0);
        assert!(renderer.covered_chars.contains(&'A'));
        assert!(renderer.missing_chars.contains(&'文'));
        renderer
            .failed_font_files
            .insert(PathBuf::from("/tmp/fake.ttf"));

        // 相同默认族（None 与仅空白字符串 / 显式 "monospace"）均应直接幂等跳过
        renderer.warm_font_index(&config);
        let whitespace_config = BarConfig {
            font_family: Some("  ".to_string()),
            ..BarConfig::default()
        };
        renderer.warm_font_index(&whitespace_config);
        let explicit_mono_config = BarConfig {
            font_family: Some("monospace".to_string()),
            ..BarConfig::default()
        };
        renderer.warm_font_index(&explicit_mono_config);

        assert_eq!(
            fs::read_to_string(&count_file)
                .expect("read count log")
                .lines()
                .count(),
            1
        );
        assert!(renderer.covered_chars.contains(&'A'));
        assert!(renderer.missing_chars.contains(&'文'));
        assert!(
            renderer
                .failed_font_files
                .contains(Path::new("/tmp/fake.ttf"))
        );

        // 进入全系统回退模式后，即便传入新字体族也应直接返回且不再派生探针
        renderer.fallback_to_system_fonts();
        assert!(renderer.system_fonts_loaded);
        let other_config = BarConfig {
            font_family: Some("OtherFamily".to_string()),
            ..BarConfig::default()
        };
        renderer.warm_font_index(&other_config);
        assert_eq!(
            fs::read_to_string(&count_file)
                .expect("read count log")
                .lines()
                .count(),
            1
        );
    }

    #[test]
    fn warm_font_index_reloads_from_custom_to_monospace_even_when_target_already_in_db() {
        let ((ascii1_family, ascii1_path), (ascii2_family, ascii2_path), _) = find_test_fonts();
        let dir = TempDirGuard::new("reload-to-monospace");
        let count_file = dir.0.join("probe-calls.log");
        let custom_payload = dir.0.join("custom.txt");
        let mono_payload = dir.0.join("mono.txt");
        let missing_font = dir.0.join("missing.ttf");

        fs::write(
            &custom_payload,
            format!(
                "{ascii1_family}\t{}\t20-7e\n\
                 MissingFallback\t{}\t10ff00\n",
                ascii1_path.display(),
                missing_font.display(),
            ),
        )
        .expect("write custom payload");
        fs::write(
            &mono_payload,
            format!("{ascii2_family}\t{}\t20-7e\n", ascii2_path.display()),
        )
        .expect("write mono payload");

        let probe = dir.write_executable(
            "fc-match-switch.sh",
            &format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$4\" >> '{}'\n\
                 if [ \"$4\" = \"CustomAlias\" ]; then\n\
                     cat '{}'\n\
                 else\n\
                     cat '{}'\n\
                 fi\n",
                count_file.display(),
                custom_payload.display(),
                mono_payload.display(),
            ),
        );

        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });

        let custom_config = BarConfig {
            font_family: Some("CustomAlias".to_string()),
            ..BarConfig::default()
        };
        renderer.warm_font_index(&custom_config);
        assert_eq!(renderer.active_index_family.as_deref(), Some("CustomAlias"));
        assert_eq!(renderer.loaded_font_file_count(), 1);

        // 预加载目标等宽字体文件到字体库（模拟作为回退字体已被加载），并记录缺失/失败状态
        assert!(renderer.load_font_file_once(&ascii2_path));
        renderer.refresh_font_system();
        assert_eq!(renderer.loaded_font_file_count(), 2);
        let _ = renderer.measure_text_width("\u{10ff00}", &custom_config);
        assert!(renderer.missing_chars.contains(&'\u{10ff00}'));
        assert!(renderer.failed_font_files.contains(&missing_font));

        // 切回默认 monospace：目标文件 ascii2_path 已在字体库中，仍须更新等宽映射与字体系统
        let default_config = BarConfig::default();
        renderer.warm_font_index(&default_config);

        assert_eq!(renderer.active_index_family.as_deref(), Some("monospace"));
        assert_eq!(renderer.loaded_font_file_count(), 2);
        assert!(renderer.missing_chars.is_empty());
        assert!(renderer.covered_chars.is_empty());
        assert!(renderer.failed_font_files.is_empty());
        assert_eq!(
            renderer.resolved_families.get("monospace"),
            Some(&Some(ascii2_family))
        );

        // 验证 Family::Monospace 实际解析到的字体文件已切换为 ascii2_path
        let shaped = renderer
            .shape_single_line("Ag", &default_config, 20.0, None)
            .expect("shape under reloaded monospace");
        let first_font_id = shaped
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .next()
            .expect("shaped glyph")
            .font_id;
        assert_eq!(
            face_source_path(&renderer, first_font_id),
            Some(ascii2_path.as_path())
        );

        let probe_calls = fs::read_to_string(&count_file).expect("read count log");
        assert_eq!(
            probe_calls.lines().collect::<Vec<_>>(),
            vec!["CustomAlias", "monospace"]
        );
    }

    fn face_source_path(renderer: &BarRenderer, id: fontdb::ID) -> Option<&Path> {
        match &renderer.font_system.db().face(id)?.source {
            fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
                Some(path.as_path())
            }
            fontdb::Source::Binary(_) => None,
        }
    }

    fn render_sample_title(
        renderer: &mut BarRenderer,
        config: &BarConfig,
        title: &str,
        width: u32,
        height: u32,
    ) -> (BarFrame, Vec<u8>) {
        let mut engine = BarEngine::new(config.clone());
        let output = OutputId(1);
        let seat = SeatId(1);
        engine.apply_event(CompositorEvent::OutputAdded { output_id: output });
        engine.apply_event(CompositorEvent::SeatFocusedOutput {
            seat_id: seat,
            output_id: output,
        });
        engine.apply_event(CompositorEvent::SeatFocusedView {
            seat_id: seat,
            title: title.to_string(),
        });
        let frame = engine
            .build_frame(output, width, height, renderer)
            .expect("frame should build");
        let pixels = renderer
            .render_argb8888(&frame, config)
            .expect("render should succeed");
        (frame, pixels)
    }
}
