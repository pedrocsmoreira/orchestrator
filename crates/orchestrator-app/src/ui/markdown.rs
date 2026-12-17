use crate::theme::Theme;
use gpui::{
    App, Div, FontStyle, FontWeight, HighlightStyle, IntoElement, SharedString, StyledText, Window,
    div, prelude::*, px,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

/// Block-level AST produced by [`parse_markdown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    BulletList(Vec<String>),
    OrderedList(Vec<(String, String)>),
    Blockquote(Vec<String>),
    CodeBlock { lang: Option<String>, code: String },
    ThematicBreak,
}

/// Inline span style produced by [`parse_inline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineStyle {
    Bold,
    Italic,
    BoldItalic,
    Code,
    Link,
}

/// Plain text (with Markdown syntax markers removed) plus sorted, non-overlapping byte runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedInline {
    pub text: String,
    pub runs: Vec<(Range<usize>, InlineStyle)>,
}

/// Parses Markdown text into block-level elements. Tolerates incomplete/streaming
/// Markdown (such as an unclosed fenced code block) gracefully.
pub fn parse_markdown(input: &str) -> Vec<MarkdownBlock> {
    let lines: Vec<&str> = input.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 1. Fenced code block (``` or ~~~)
        if let Some((fence_char, fence_len, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if is_fence_close(lines[i].trim(), fence_char, fence_len) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(MarkdownBlock::CodeBlock {
                lang,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // 2. Thematic break (---, ***, ___)
        if is_thematic_break(trimmed) {
            blocks.push(MarkdownBlock::ThematicBreak);
            i += 1;
            continue;
        }

        // 3. ATX Heading (#, ##, ###, ####)
        if let Some((level, text)) = parse_heading(trimmed) {
            blocks.push(MarkdownBlock::Heading { level, text });
            i += 1;
            continue;
        }

        // 4. Blockquote (> ...)
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(rest) = t.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MarkdownBlock::Blockquote(quote_lines));
            continue;
        }

        // 5. Bullet list (- , * , + )
        if let Some(first_item) = parse_bullet_item(line) {
            let mut items = vec![first_item];
            i += 1;
            while i < lines.len() {
                let next = lines[i];
                if next.trim().is_empty() {
                    break;
                }
                if let Some(item) = parse_bullet_item(next) {
                    items.push(item);
                    i += 1;
                } else if (next.starts_with("  ") || next.starts_with('\t'))
                    && parse_fence_open(next.trim()).is_none()
                    && parse_ordered_item(next).is_none()
                {
                    if let Some(last) = items.last_mut() {
                        last.push(' ');
                        last.push_str(next.trim());
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MarkdownBlock::BulletList(items));
            continue;
        }

        // 6. Ordered list (1. , 2) )
        if let Some(first_item) = parse_ordered_item(line) {
            let mut items = vec![first_item];
            i += 1;
            while i < lines.len() {
                let next = lines[i];
                if next.trim().is_empty() {
                    break;
                }
                if let Some(item) = parse_ordered_item(next) {
                    items.push(item);
                    i += 1;
                } else if (next.starts_with("  ") || next.starts_with('\t'))
                    && parse_fence_open(next.trim()).is_none()
                    && parse_bullet_item(next).is_none()
                {
                    if let Some((_, last_text)) = items.last_mut() {
                        last_text.push(' ');
                        last_text.push_str(next.trim());
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MarkdownBlock::OrderedList(items));
            continue;
        }

        // 7. Paragraph: collect contiguous prose lines until blank line or next block opener.
        let mut para_lines = vec![line.trim_end()];
        i += 1;
        while i < lines.len() {
            let next = lines[i];
            let next_trimmed = next.trim();
            if next_trimmed.is_empty()
                || parse_fence_open(next_trimmed).is_some()
                || parse_heading(next_trimmed).is_some()
                || is_thematic_break(next_trimmed)
                || next_trimmed.starts_with('>')
                || parse_bullet_item(next).is_some()
                || parse_ordered_item(next).is_some()
            {
                break;
            }
            para_lines.push(next.trim_end());
            i += 1;
        }
        blocks.push(MarkdownBlock::Paragraph(para_lines.join("\n")));
    }

    blocks
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize, Option<String>)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    // CommonMark: backtick info strings cannot contain backticks (that's inline code).
    if first == '`' && rest.contains('`') {
        return None;
    }
    let lang = rest
        .split_whitespace()
        .next()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Some((first, count, lang))
}

fn is_fence_close(trimmed: &str, fence_char: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_char).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn is_thematic_break(trimmed: &str) -> bool {
    let mut marker = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if matches!(ch, '-' | '*' | '_') {
            match marker {
                None => {
                    marker = Some(ch);
                    count = 1;
                }
                Some(m) if m == ch => count += 1,
                Some(_) => return false,
            }
        } else {
            return false;
        }
    }
    count >= 3
}

fn parse_heading(trimmed: &str) -> Option<(u8, String)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after = &trimmed[hashes..];
    if !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let content = after.trim().trim_end_matches('#').trim();
    if content.is_empty() {
        return None;
    }
    Some((hashes as u8, content.to_string()))
}

fn parse_bullet_item(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    Some(rest.trim().to_string())
}

fn parse_ordered_item(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim_start();
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 6 {
        return None;
    }
    let after_digits = &trimmed[digits..];
    let rest = after_digits
        .strip_prefix(". ")
        .or_else(|| after_digits.strip_prefix(") "))?;
    let marker = format!("{}.", &trimmed[..digits]);
    Some((marker, rest.trim().to_string()))
}

/// Parses inline Markdown (`**bold**`, `*italic*`, `***bold italic***`, `` `code` ``, `[text](url)`).
pub fn parse_inline(input: &str) -> ParsedInline {
    let mut text = String::with_capacity(input.len());
    let mut runs: Vec<(Range<usize>, InlineStyle)> = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // 1. Inline code: `...`
        if bytes[i] == b'`'
            && let Some(end_rel) = input[i + 1..].find('`')
            && end_rel > 0
        {
            let content = &input[i + 1..i + 1 + end_rel];
            let start = text.len();
            text.push_str(content);
            let end = text.len();
            if end > start {
                runs.push((start..end, InlineStyle::Code));
            }
            i += end_rel + 2;
            continue;
        }

        // 2. Bold + Italic: ***...***
        if input[i..].starts_with("***")
            && let Some(end_rel) = input[i + 3..].find("***")
            && end_rel > 0
        {
            let content = &input[i + 3..i + 3 + end_rel];
            let start = text.len();
            text.push_str(content);
            let end = text.len();
            if end > start {
                runs.push((start..end, InlineStyle::BoldItalic));
            }
            i += end_rel + 6;
            continue;
        }

        // 3. Bold: **...**
        if input[i..].starts_with("**")
            && let Some(end_rel) = input[i + 2..].find("**")
            && end_rel > 0
        {
            let content = &input[i + 2..i + 2 + end_rel];
            let start = text.len();
            text.push_str(content);
            let end = text.len();
            if end > start {
                runs.push((start..end, InlineStyle::Bold));
            }
            i += end_rel + 4;
            continue;
        }

        // 4. Bold: __...__
        if input[i..].starts_with("__")
            && let Some(end_rel) = input[i + 2..].find("__")
            && end_rel > 0
        {
            let content = &input[i + 2..i + 2 + end_rel];
            let start = text.len();
            text.push_str(content);
            let end = text.len();
            if end > start {
                runs.push((start..end, InlineStyle::Bold));
            }
            i += end_rel + 4;
            continue;
        }

        // 5. Italic: *...* (avoid matching standalone `* ` or `2 * 3`)
        if bytes[i] == b'*'
            && i + 1 < bytes.len()
            && bytes[i + 1] != b' '
            && bytes[i + 1] != b'*'
            && let Some(end_rel) = input[i + 1..].find('*')
            && end_rel > 0
            && !input[i + 1..i + 1 + end_rel].ends_with(' ')
            && !input[i + 1..i + 1 + end_rel].contains('\n')
        {
            let content = &input[i + 1..i + 1 + end_rel];
            let start = text.len();
            text.push_str(content);
            let end = text.len();
            if end > start {
                runs.push((start..end, InlineStyle::Italic));
            }
            i += end_rel + 2;
            continue;
        }

        // 6. Link: [label](url)
        if bytes[i] == b'['
            && let Some(close_bracket) = input[i + 1..].find("](")
            && close_bracket > 0
        {
            let url_start = i + 1 + close_bracket + 2;
            if let Some(close_paren) = input[url_start..].find(')') {
                let label = &input[i + 1..i + 1 + close_bracket];
                let start = text.len();
                text.push_str(label);
                let end = text.len();
                if end > start {
                    runs.push((start..end, InlineStyle::Link));
                }
                i = url_start + close_paren + 1;
                continue;
            }
        }

        // Plain character
        let ch = input[i..].chars().next().unwrap();
        text.push(ch);
        i += ch.len_utf8();
    }

    ParsedInline { text, runs }
}

#[derive(Debug, Clone)]
struct PreparedInline {
    text: SharedString,
    runs: Vec<(Range<usize>, InlineStyle)>,
}

impl PreparedInline {
    fn parse(raw: &str) -> Self {
        let parsed = parse_inline(raw);
        Self {
            text: SharedString::from(parsed.text),
            runs: parsed.runs,
        }
    }

    fn to_styled_text(&self, theme: &Theme) -> StyledText {
        let highlights: Vec<(Range<usize>, HighlightStyle)> = self
            .runs
            .iter()
            .map(|(range, style)| {
                let hl = match style {
                    InlineStyle::Bold => HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        color: Some(theme.text_primary),
                        ..Default::default()
                    },
                    InlineStyle::Italic => HighlightStyle {
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                    InlineStyle::BoldItalic => HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        font_style: Some(FontStyle::Italic),
                        color: Some(theme.text_primary),
                        ..Default::default()
                    },
                    InlineStyle::Code => HighlightStyle {
                        color: Some(theme.diff_add_text),
                        background_color: Some(theme.bg_elevated),
                        ..Default::default()
                    },
                    InlineStyle::Link => HighlightStyle {
                        color: Some(theme.accent),
                        ..Default::default()
                    },
                };
                (range.clone(), hl)
            })
            .collect();

        StyledText::new(self.text.clone()).with_highlights(highlights)
    }
}

#[derive(Debug, Clone)]
enum PreparedBlock {
    Heading {
        level: u8,
        inline: PreparedInline,
    },
    Paragraph(PreparedInline),
    BulletList(Vec<PreparedInline>),
    OrderedList(Vec<(SharedString, PreparedInline)>),
    Blockquote(PreparedInline),
    CodeBlock {
        lang: SharedString,
        raw_code: String,
        lines: Vec<SharedString>,
    },
    ThematicBreak,
}

/// Pre-parsed block + inline Markdown AST that can be cached across renders so
/// completed messages and unchanged frames never re-run the Markdown parser.
#[derive(Debug, Clone)]
pub struct PreparedMarkdown {
    source_len: usize,
    source_hash: u64,
    blocks: Vec<PreparedBlock>,
}

impl PreparedMarkdown {
    pub fn parse(input: &str) -> Self {
        let blocks = parse_markdown(input)
            .into_iter()
            .map(|block| match block {
                MarkdownBlock::Heading { level, text } => PreparedBlock::Heading {
                    level,
                    inline: PreparedInline::parse(&text),
                },
                MarkdownBlock::Paragraph(text) => {
                    PreparedBlock::Paragraph(PreparedInline::parse(&text))
                }
                MarkdownBlock::BulletList(items) => PreparedBlock::BulletList(
                    items.iter().map(|item| PreparedInline::parse(item)).collect(),
                ),
                MarkdownBlock::OrderedList(items) => PreparedBlock::OrderedList(
                    items
                        .into_iter()
                        .map(|(marker, item)| {
                            (SharedString::from(marker), PreparedInline::parse(&item))
                        })
                        .collect(),
                ),
                MarkdownBlock::Blockquote(lines) => {
                    let combined = lines.join("\n");
                    PreparedBlock::Blockquote(PreparedInline::parse(&combined))
                }
                MarkdownBlock::CodeBlock { lang, code } => {
                    let lang = SharedString::from(lang.unwrap_or_else(|| "code".to_string()));
                    let lines: Vec<SharedString> = if code.is_empty() {
                        vec![SharedString::from(" ")]
                    } else {
                        code.split('\n')
                            .map(|line| {
                                if line.is_empty() {
                                    SharedString::from(" ")
                                } else {
                                    SharedString::from(line.to_string())
                                }
                            })
                            .collect()
                    };
                    PreparedBlock::CodeBlock {
                        lang,
                        raw_code: code,
                        lines,
                    }
                }
                MarkdownBlock::ThematicBreak => PreparedBlock::ThematicBreak,
            })
            .collect();

        Self {
            source_len: input.len(),
            source_hash: hash_markdown_source(input),
            blocks,
        }
    }

    pub fn matches(&self, input: &str) -> bool {
        self.source_len == input.len() && self.source_hash == hash_markdown_source(input)
    }

    pub fn source_len(&self) -> usize {
        self.source_len
    }
}

fn hash_markdown_source(input: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    input.hash(&mut hasher);
    hasher.finish()
}

fn mono_font_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "monospace"
    }
}

/// Renders Markdown content using raw GPUI elements with headings, lists, blockquotes,
/// inline formatting, and fenced code blocks with 1-click Copy buttons.
pub fn render_markdown(
    id_prefix: String,
    text: &str,
    copied_block_key: Option<String>,
    theme: Theme,
    on_copy: impl Fn(String, String, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let prepared = PreparedMarkdown::parse(text);
    render_prepared_markdown(id_prefix, &prepared, copied_block_key, theme, on_copy)
}

/// Renders a pre-parsed [`PreparedMarkdown`] without re-running block or inline parsing.
pub fn render_prepared_markdown(
    id_prefix: String,
    prepared: &PreparedMarkdown,
    copied_block_key: Option<String>,
    theme: Theme,
    on_copy: impl Fn(String, String, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w_full()
        .children(prepared.blocks.iter().enumerate().map(move |(idx, block)| {
            match block {
                PreparedBlock::Heading { level, inline } => {
                    let font_size = match level {
                        1 => px(17.0),
                        2 => px(15.0),
                        3 => px(13.5),
                        _ => px(13.0),
                    };
                    let top_pad = if idx == 0 { px(0.0) } else { px(4.0) };
                    div()
                        .pt(top_pad)
                        .text_size(font_size)
                        .line_height(px(f32::from(font_size) + 6.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text_primary)
                        .child(inline.to_styled_text(&theme))
                        .into_any_element()
                }
                PreparedBlock::Paragraph(inline) => div()
                    .text_size(px(13.0))
                    .line_height(px(21.0))
                    .text_color(theme.text_primary)
                    .child(inline.to_styled_text(&theme))
                    .into_any_element(),
                PreparedBlock::BulletList(items) => div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .pl(px(4.0))
                    .children(items.iter().map(|item| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.0))
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.text_muted)
                                    .child("•"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(theme.text_primary)
                                    .child(item.to_styled_text(&theme)),
                            )
                    }))
                    .into_any_element(),
                PreparedBlock::OrderedList(items) => div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .pl(px(2.0))
                    .children(items.iter().map(|(marker, item)| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.0))
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .child(
                                div()
                                    .flex_none()
                                    .min_w(px(18.0))
                                    .text_color(theme.text_muted)
                                    .child(marker.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(theme.text_primary)
                                    .child(item.to_styled_text(&theme)),
                            )
                    }))
                    .into_any_element(),
                PreparedBlock::Blockquote(inline) => div()
                    .flex()
                    .flex_col()
                    .pl(px(12.0))
                    .pr(px(10.0))
                    .py(px(6.0))
                    .rounded_r_sm()
                    .bg(theme.bg_app)
                    .border_l_2()
                    .border_color(theme.accent)
                    .text_size(px(12.5))
                    .line_height(px(19.0))
                    .text_color(theme.text_secondary)
                    .child(inline.to_styled_text(&theme))
                    .into_any_element(),
                PreparedBlock::CodeBlock {
                    lang,
                    raw_code,
                    lines,
                } => {
                    let block_key = format!("{id_prefix}:code:{idx}");
                    let is_copied = copied_block_key.as_deref() == Some(block_key.as_str());
                    let on_copy_cb = on_copy.clone();
                    let code_for_copy = raw_code.clone();
                    let key_for_copy = block_key.clone();

                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .rounded_md()
                        .overflow_hidden()
                        .bg(theme.bg_terminal)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(
                            // Code block header: language label + 1-click Copy button
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(10.0))
                                .py(px(5.0))
                                .bg(theme.bg_sidebar)
                                .border_b_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(lang.clone()),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("copy-btn-{block_key}")))
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .bg(if is_copied {
                                            theme.diff_add_bg
                                        } else {
                                            theme.bg_elevated
                                        })
                                        .border_1()
                                        .border_color(if is_copied {
                                            theme.status_running
                                        } else {
                                            theme.border_default
                                        })
                                        .text_color(if is_copied {
                                            theme.diff_add_text
                                        } else {
                                            theme.text_secondary
                                        })
                                        .hover(move |s| {
                                            if is_copied {
                                                s
                                            } else {
                                                s.bg(theme.bg_hover)
                                                    .text_color(theme.text_primary)
                                            }
                                        })
                                        .child(if is_copied { "Copied ✓" } else { "Copy" })
                                        .on_click(move |_, window, cx| {
                                            on_copy_cb(
                                                key_for_copy.clone(),
                                                code_for_copy.clone(),
                                                window,
                                                cx,
                                            );
                                        }),
                                ),
                        )
                        .child(
                            // Monospace code body preserving every line & blank line
                            div()
                                .flex()
                                .flex_col()
                                .w_full()
                                .px(px(12.0))
                                .py(px(10.0))
                                .font_family(mono_font_family())
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(theme.text_primary)
                                .children(
                                    lines
                                        .iter()
                                        .map(|line| div().min_h(px(18.0)).child(line.clone())),
                                ),
                        )
                        .into_any_element()
                }
                PreparedBlock::ThematicBreak => div()
                    .w_full()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(theme.border_subtle)
                    .into_any_element(),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_blockquotes_and_paragraphs() {
        let md = "\
# Architecture

Intro paragraph line one
line two.

## Modules
- First item
- Second item

1. Step one
2. Step two

> Important note
> across two lines

---
";
        let blocks = parse_markdown(md);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Heading {
                    level: 1,
                    text: "Architecture".to_string(),
                },
                MarkdownBlock::Paragraph("Intro paragraph line one\nline two.".to_string()),
                MarkdownBlock::Heading {
                    level: 2,
                    text: "Modules".to_string(),
                },
                MarkdownBlock::BulletList(vec![
                    "First item".to_string(),
                    "Second item".to_string(),
                ]),
                MarkdownBlock::OrderedList(vec![
                    ("1.".to_string(), "Step one".to_string()),
                    ("2.".to_string(), "Step two".to_string()),
                ]),
                MarkdownBlock::Blockquote(vec![
                    "Important note".to_string(),
                    "across two lines".to_string(),
                ]),
                MarkdownBlock::ThematicBreak,
            ]
        );
    }

    #[test]
    fn parses_closed_and_streaming_unclosed_code_blocks() {
        let closed = "Before\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nAfter";
        let blocks = parse_markdown(closed);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Paragraph("Before".to_string()),
                MarkdownBlock::CodeBlock {
                    lang: Some("rust".to_string()),
                    code: "fn main() {\n    println!(\"hi\");\n}".to_string(),
                },
                MarkdownBlock::Paragraph("After".to_string()),
            ]
        );

        // Unclosed mid-stream code block should still render cleanly.
        let streaming = "```ts\nconst x = 1;\n";
        let streaming_blocks = parse_markdown(streaming);
        assert_eq!(
            streaming_blocks,
            vec![MarkdownBlock::CodeBlock {
                lang: Some("ts".to_string()),
                code: "const x = 1;".to_string(),
            }]
        );
    }

    #[test]
    fn parses_inline_bold_italic_code_and_links_safely() {
        let parsed = parse_inline(
            "Use **bold**, *italic*, `raw *code*`, and [docs](https://example.com) — 2 * 3.",
        );
        assert_eq!(
            parsed.text,
            "Use bold, italic, raw *code*, and docs — 2 * 3."
        );

        let extracted: Vec<(&str, InlineStyle)> = parsed
            .runs
            .iter()
            .map(|(r, s)| (&parsed.text[r.clone()], *s))
            .collect();
        assert_eq!(
            extracted,
            vec![
                ("bold", InlineStyle::Bold),
                ("italic", InlineStyle::Italic),
                ("raw *code*", InlineStyle::Code),
                ("docs", InlineStyle::Link),
            ]
        );
    }

    #[test]
    fn prepared_markdown_tracks_source_identity_for_caching() {
        let md = "# Title\n\nHello **world**!";
        let prepared = PreparedMarkdown::parse(md);
        assert_eq!(prepared.source_len(), md.len());
        assert!(prepared.matches(md));
        assert!(!prepared.matches("# Title\n\nHello **world**?"));
        assert!(!prepared.matches("# Title\n\nHello **world**! More"));
    }
}
