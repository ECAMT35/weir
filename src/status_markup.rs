//! 零中间字符串分配的 **StatusLine** 轻量内联样式标记解析器。
//!
//! 仅识别 `^fg(#rrggbb[aa])`、`^bg(#rrggbb[aa])`、`^d` 与 `^^`；
//! 遵守安全边界，绝不解析或执行 `^ca(...)` 等任何内嵌命令。

use crate::model::{Color, StatusSegment};

/// 单遍扫描 **StatusLine** 并切分为零额外中间字符串分配的 **StatusSegment** 列表。
///
/// 当 `markup_enabled` 为 `false` 时，整行非空文本将作为单个默认样式片段原样返回。
#[must_use]
pub fn parse_status_segments<'a>(
    line: &'a str,
    default_fg: Color,
    markup_enabled: bool,
) -> Vec<StatusSegment<'a>> {
    let mut segments = Vec::new();
    scan_status_segments(line, default_fg, markup_enabled, |start, end, fg, bg| {
        segments.push(StatusSegment {
            text: &line[start..end],
            fg,
            bg,
        });
    });
    segments
}

/// 单遍扫描 **StatusLine**，按顺序向回调输出每个非空片段的字节区间与样式。
pub(crate) fn scan_status_segments(
    line: &str,
    default_fg: Color,
    markup_enabled: bool,
    mut on_segment: impl FnMut(usize, usize, Color, Option<Color>),
) {
    if line.is_empty() {
        return;
    }
    if !markup_enabled {
        on_segment(0, line.len(), default_fg, None);
        return;
    }

    let mut fg = default_fg;
    let mut bg: Option<Color> = None;
    let mut run_start = 0usize;
    let mut pos = 0usize;

    while let Some(rel) = line[pos..].find('^') {
        let caret = pos + rel;
        let rest = &line[caret..];

        if rest.starts_with("^^") {
            // 将第一个 `^` 并入当前字面切片并输出，跳过第二个 `^` 以实现零分配反转义。
            on_segment(run_start, caret + 1, fg, bg);
            pos = caret + 2;
            run_start = pos;
        } else if rest.starts_with("^d") {
            if caret > run_start {
                on_segment(run_start, caret, fg, bg);
            }
            fg = default_fg;
            bg = None;
            pos = caret + 2;
            run_start = pos;
        } else if let Some((next_fg, consumed)) = parse_color_directive(rest, "^fg(") {
            if caret > run_start {
                on_segment(run_start, caret, fg, bg);
            }
            fg = next_fg;
            pos = caret + consumed;
            run_start = pos;
        } else if let Some((next_bg, consumed)) = parse_color_directive(rest, "^bg(") {
            if caret > run_start {
                on_segment(run_start, caret, fg, bg);
            }
            bg = Some(next_bg);
            pos = caret + consumed;
            run_start = pos;
        } else {
            // 未知 `^` 序列或残缺标记（如 `^ca(...)`、无效色值、未闭合括号）：保留字面 `^` 继续扫描。
            pos = caret + 1;
        }
    }

    if run_start < line.len() {
        on_segment(run_start, line.len(), fg, bg);
    }
}

/// 尝试从 `rest` 开头解析 `<prefix>#rrggbb)` 或 `<prefix>#rrggbbaa)`，返回 `(颜色, 消耗字节数)`。
fn parse_color_directive(rest: &str, prefix: &str) -> Option<(Color, usize)> {
    let inner = rest.strip_prefix(prefix)?;
    let bytes = inner.as_bytes();
    // `#rrggbb)` 为 8 字节（`)` 在索引 7）；`#rrggbbaa)` 为 10 字节（`)` 在索引 9）。
    let hex_len = if bytes.len() >= 8 && bytes[7] == b')' {
        7
    } else if bytes.len() >= 10 && bytes[9] == b')' {
        9
    } else {
        return None;
    };

    let color_str = inner.get(..hex_len)?;
    let color = Color::from_hex(color_str).ok()?;
    Some((color, prefix.len() + hex_len + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_borrow_directly_from_input_without_reallocation() {
        let input = "^fg(#112233)hello^^world^d!";
        let default_fg = Color::rgb(0xff, 0xff, 0xff);
        let segs = parse_status_segments(input, default_fg, true);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].text, "hello^");
        assert_eq!(segs[1].text, "world");
        assert_eq!(segs[2].text, "!");

        let base = input.as_ptr() as usize;
        let end = base + input.len();
        for seg in &segs {
            let ptr = seg.text.as_ptr() as usize;
            assert!(ptr >= base && ptr + seg.text.len() <= end);
        }
    }

    #[test]
    fn handles_utf8_and_unclosed_markup_safely() {
        let default_fg = Color::rgb(0xaa, 0xbb, 0xcc);
        let input = "^fg(#11中文)^bg(#123456^fg(#00ff00)状态正常^d";
        let segs = parse_status_segments(input, default_fg, true);
        assert_eq!(
            segs,
            vec![
                StatusSegment {
                    text: "^fg(#11中文)^bg(#123456",
                    fg: default_fg,
                    bg: None,
                },
                StatusSegment {
                    text: "状态正常",
                    fg: Color::rgb(0x00, 0xff, 0x00),
                    bg: None,
                },
            ]
        );
    }

    #[test]
    fn preserves_active_bg_when_updating_fg_and_vice_versa() {
        let default_fg = Color::rgb(0xee, 0xee, 0xee);
        let input = "^bg(#102030)^fg(#ff0000)A^fg(#00ff00)B^bg(#40506080)C^dD";
        let segs = parse_status_segments(input, default_fg, true);
        assert_eq!(
            segs,
            vec![
                StatusSegment {
                    text: "A",
                    fg: Color::rgb(0xff, 0x00, 0x00),
                    bg: Some(Color::rgb(0x10, 0x20, 0x30)),
                },
                StatusSegment {
                    text: "B",
                    fg: Color::rgb(0x00, 0xff, 0x00),
                    bg: Some(Color::rgb(0x10, 0x20, 0x30)),
                },
                StatusSegment {
                    text: "C",
                    fg: Color::rgb(0x00, 0xff, 0x00),
                    bg: Some(Color::rgba(0x40, 0x50, 0x60, 0x80)),
                },
                StatusSegment {
                    text: "D",
                    fg: default_fg,
                    bg: None,
                },
            ]
        );
    }
}
