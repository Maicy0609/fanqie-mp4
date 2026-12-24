//! Placeholder text layout for the simulator.
//!
//! TODO(reader-core integration): real pagination (Chinese line-breaking
//! rules, TXT chapter detection, bookmark offsets) belongs to
//! `crates/reader-core`, which is being built in parallel. This module is a
//! deliberately simple stand-in — greedy wrap by measured glyph width — so
//! the simulator can render pages today. When reader-core lands, replace
//! `paginate` with its API and delete this file; the renderer only needs
//! "a page = a list of lines" plus page/total counts.

use crate::font::TextRenderer;

/// One rendered page: pre-wrapped lines (empty string = paragraph gap).
pub struct Page {
    pub lines: Vec<String>,
}

/// Greedy-wrap `paragraphs` into pages of at most `lines_per_page` lines,
/// each line at most `max_width` px wide at font size `px`.
///
/// Simplifications vs. real typesetting (reader-core's job later):
/// no kinsoku (line-start/end punctuation rules), no hanging punctuation,
/// no justification; paragraph indent is baked in as two full-width spaces
/// by the caller.
pub fn paginate(
    renderer: &TextRenderer,
    paragraphs: &[&str],
    max_width: f32,
    px: f32,
    lines_per_page: usize,
) -> Vec<Page> {
    let mut lines: Vec<String> = Vec::new();
    for para in paragraphs {
        let mut current = String::new();
        let mut current_w = 0.0f32;
        for ch in para.chars() {
            let w = renderer.advance(ch, px);
            if current_w + w > max_width && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                current_w = 0.0;
            }
            current.push(ch);
            current_w += w;
        }
        if !current.is_empty() {
            lines.push(current);
        }
        lines.push(String::new()); // paragraph gap
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    lines
        .chunks(lines_per_page.max(1))
        .map(|chunk| Page {
            lines: chunk.to_vec(),
        })
        .collect()
}
