use std::{borrow::Cow, ops::Range};

use gpui::{
    AnyElement, Div, FontStyle, FontWeight, HighlightStyle, Hsla, SharedString,
    StrikethroughStyle, StyledText, UnderlineStyle, div, prelude::*, px,
};
use mdstitch::{LinkMode, StitchOptions, stitch};
use pulldown_cmark::{
    Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

const BORDER_OPACITY: f32 = 0.22;
const CONTROL_OPACITY: f32 = 0.68;

/// Incrementally parsed Markdown document tuned for token-by-token streaming.
///
/// Completed blocks (followed by a blank line outside open code fences and
/// list/quote continuations) are parsed once into `committed` and never touched
/// again while streaming. Only the trailing active block in
/// `&source[committed_end..]` is repaired with `mdstitch` and re-parsed on each
/// appended fragment.
#[derive(Default)]
pub struct MarkdownDoc {
    committed_end: usize,
    committed: Vec<Block>,
    tail: Vec<Block>,
}

impl MarkdownDoc {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the cached parse after new text has been appended to `source`.
    pub fn sync_streaming(&mut self, source: &str) {
        if source.len() < self.committed_end || !source.is_char_boundary(self.committed_end) {
            self.committed_end = 0;
            self.committed.clear();
        }
        let remainder = &source[self.committed_end..];
        let safe = safe_split_offset(remainder);
        if safe > 0 {
            let new_end = self.committed_end + safe;
            self.committed
                .extend(parse_blocks(&source[self.committed_end..new_end]));
            self.committed_end = new_end;
        }
        let tail_src = &source[self.committed_end..];
        if tail_src.is_empty() {
            self.tail.clear();
        } else {
            let repaired = repair_streaming_tail(tail_src);
            self.tail = parse_blocks(repaired.as_ref());
        }
    }

    /// Performs a single final exact parse once streaming completes or stops.
    pub fn finish(&mut self, source: &str) {
        self.tail.clear();
        if source.is_empty() {
            self.committed.clear();
            self.committed_end = 0;
        } else {
            self.committed = parse_blocks(source);
            self.committed_end = source.len();
        }
    }

    #[cfg(test)]
    pub fn committed_end(&self) -> usize {
        self.committed_end
    }

    #[cfg(test)]
    pub fn blocks(&self) -> Vec<&Block> {
        self.committed.iter().chain(self.tail.iter()).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Paragraph(RichText),
    Heading {
        level: u8,
        text: RichText,
    },
    Code {
        language: SharedString,
        code: SharedString,
    },
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Table {
        align: Vec<ColumnAlign>,
        head: Vec<RichText>,
        rows: Vec<Vec<RichText>>,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichText {
    pub text: SharedString,
    /// Sorted, non-overlapping UTF-8 byte ranges on char boundaries.
    pub spans: Vec<(Range<usize>, SpanStyle)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpanStyle(u8);

impl SpanStyle {
    const BOLD: u8 = 1 << 0;
    const ITALIC: u8 = 1 << 1;
    const STRIKE: u8 = 1 << 2;
    const CODE: u8 = 1 << 3;
    const LINK: u8 = 1 << 4;

    fn is_plain(self) -> bool {
        self.0 == 0
    }

    fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }

    fn to_highlight(self, ink: Hsla) -> HighlightStyle {
        let mut style = HighlightStyle::default();
        if self.has(Self::BOLD) {
            style.font_weight = Some(FontWeight::BOLD);
        }
        if self.has(Self::ITALIC) {
            style.font_style = Some(FontStyle::Italic);
        }
        if self.has(Self::STRIKE) {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(ink.opacity(0.65)),
            });
        }
        if self.has(Self::CODE) {
            style.background_color = Some(ink.opacity(0.11));
            if style.font_weight.is_none() {
                style.font_weight = Some(FontWeight::SEMIBOLD);
            }
        }
        if self.has(Self::LINK) {
            style.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(ink.opacity(0.65)),
                wavy: false,
            });
        }
        style
    }
}

/// Renders a pre-parsed [`MarkdownDoc`] into a GPUI element matching the panel aesthetic.
pub fn render(doc: &MarkdownDoc, font: f32, ink: Hsla) -> Div {
    let mut root = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(block_gap(font)));
    for block in doc.committed.iter().chain(doc.tail.iter()) {
        root = root.child(render_block(block, font, ink, false));
    }
    root
}

fn block_gap(font: f32) -> f32 {
    (font * 0.48).round().max(6.)
}

fn render_block(block: &Block, font: f32, ink: Hsla, compact: bool) -> AnyElement {
    match block {
        Block::Paragraph(text) => render_rich_text(text, font, font + 5., ink, false)
            .w_full()
            .min_w_0()
            .into_any_element(),
        Block::Heading { level, text } => {
            let size = match level {
                1 => font + 3.5,
                2 => font + 2.5,
                3 => font + 1.5,
                _ => font,
            };
            div()
                .w_full()
                .min_w_0()
                .when(!compact, |el| el.pt(px(if *level <= 2 { 3. } else { 1. })))
                .font_weight(FontWeight::BOLD)
                .child(render_rich_text(text, size, size + 4., ink, true))
                .into_any_element()
        }
        Block::Code { language, code } => {
            let code_size = (font - 1.).max(10.);
            let code_line = code_size + 4.;
            let mut box_el = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .border_1()
                .border_color(ink.opacity(BORDER_OPACITY))
                .bg(ink.opacity(0.06));
            if !language.is_empty() {
                box_el = box_el.child(
                    div()
                        .px(px(7.))
                        .py(px(2.))
                        .border_b_1()
                        .border_color(ink.opacity(BORDER_OPACITY))
                        .text_size(px(9.))
                        .line_height(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(ink.opacity(CONTROL_OPACITY))
                        .child(language.clone()),
                );
            }
            box_el
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(7.))
                        .py(px(5.))
                        .text_size(px(code_size))
                        .line_height(px(code_line))
                        .child(code.clone()),
                )
                .into_any_element()
        }
        Block::Quote(blocks) => {
            let mut quote = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pl(px(8.))
                .border_l_2()
                .border_color(ink.opacity(0.32))
                .text_color(ink.opacity(0.86));
            for child in blocks {
                quote = quote.child(render_block(child, font, ink, true));
            }
            quote.into_any_element()
        }
        Block::List { start, items } => {
            let mut list = div().w_full().min_w_0().flex().flex_col().gap(px(3.));
            for (idx, item) in items.iter().enumerate() {
                let marker = match (item.task, start) {
                    (Some(true), _) => "[x]".to_owned(),
                    (Some(false), _) => "[ ]".to_owned(),
                    (None, Some(first)) => format!("{}.", first + idx as u64),
                    (None, None) => "•".to_owned(),
                };
                let mut body = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.));
                for child in &item.blocks {
                    body = body.child(render_block(child, font, ink, true));
                }
                let marker_el = div()
                    .flex_shrink_0()
                    .text_size(px(font))
                    .line_height(px(font + 5.))
                    .text_color(ink.opacity(CONTROL_OPACITY))
                    .child(marker);
                list = list.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .gap(px(6.))
                        .child(marker_el)
                        .child(body),
                );
            }
            list.into_any_element()
        }
        Block::Table { align, head, rows } => {
            let cell_size = (font - 1.).max(10.);
            let cell_line = cell_size + 4.;
            let cols = head
                .len()
                .max(rows.iter().map(Vec::len).max().unwrap_or(0));
            let mut table = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .border_1()
                .border_color(ink.opacity(BORDER_OPACITY));
            if !head.is_empty() {
                table = table.child(render_table_row(
                    head,
                    cols,
                    align,
                    cell_size,
                    cell_line,
                    ink,
                    true,
                    !rows.is_empty(),
                ));
            }
            for (row_idx, row) in rows.iter().enumerate() {
                table = table.child(render_table_row(
                    row,
                    cols,
                    align,
                    cell_size,
                    cell_line,
                    ink,
                    false,
                    row_idx + 1 < rows.len(),
                ));
            }
            table.into_any_element()
        }
        Block::Rule => div()
            .w_full()
            .h(px(1.))
            .my(px(2.))
            .bg(ink.opacity(BORDER_OPACITY))
            .into_any_element(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_table_row(
    cells: &[RichText],
    cols: usize,
    align: &[ColumnAlign],
    font: f32,
    line_height: f32,
    ink: Hsla,
    header: bool,
    border_bottom: bool,
) -> Div {
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .when(header, |el| el.bg(ink.opacity(0.06)).font_weight(FontWeight::BOLD))
        .when(border_bottom, |el| {
            el.border_b_1().border_color(ink.opacity(BORDER_OPACITY))
        });
    for col in 0..cols {
        let content = cells.get(col);
        let col_align = align.get(col).copied().unwrap_or(ColumnAlign::Left);
        let mut cell = div()
            .flex_1()
            .min_w_0()
            .px(px(5.))
            .py(px(3.))
            .when(col + 1 < cols, |el| {
                el.border_r_1().border_color(ink.opacity(BORDER_OPACITY))
            })
            .map(|el| match col_align {
                ColumnAlign::Left => el,
                ColumnAlign::Center => el.text_center(),
                ColumnAlign::Right => el.text_right(),
            });
        if let Some(rich) = content {
            cell = cell.child(render_rich_text(rich, font, line_height, ink, header));
        }
        row = row.child(cell);
    }
    row
}

fn render_rich_text(
    rich: &RichText,
    font: f32,
    line_height: f32,
    ink: Hsla,
    base_bold: bool,
) -> Div {
    let container = div()
        .w_full()
        .min_w_0()
        .text_size(px(font))
        .line_height(px(line_height));
    if rich.spans.is_empty() {
        return container.child(rich.text.clone());
    }
    let highlights = rich.spans.iter().map(|(range, style)| {
        let mut highlight = style.to_highlight(ink);
        if base_bold && highlight.font_weight.is_none() {
            highlight.font_weight = Some(FontWeight::BOLD);
        }
        (range.clone(), highlight)
    });
    container.child(StyledText::new(rich.text.clone()).with_highlights(highlights))
}

fn repair_streaming_tail(tail: &str) -> Cow<'_, str> {
    let stitch_from = tail_stitch_offset(tail);
    if stitch_from >= tail.len() {
        return Cow::Borrowed(tail);
    }
    let (prefix, region) = tail.split_at(stitch_from);
    let trimmed = strip_lone_trailing_marker(region);
    let options = StitchOptions::default()
        .link_mode(LinkMode::TextOnly)
        .katex(false)
        .inline_katex(false);
    let stitched = stitch(trimmed, &options);
    if prefix.is_empty() && trimmed.len() == region.len() {
        stitched
    } else if matches!(stitched, Cow::Borrowed(_)) && trimmed.len() == region.len() {
        Cow::Borrowed(tail)
    } else {
        let mut out = String::with_capacity(prefix.len() + stitched.len());
        out.push_str(prefix);
        out.push_str(&stitched);
        Cow::Owned(out)
    }
}

/// Returns the byte offset inside `tail` where prose outside any code fence
/// begins after the last closing fence. If a code fence is still open at the
/// end of `tail`, returns `tail.len()` so `mdstitch` skips the open code block.
fn tail_stitch_offset(tail: &str) -> usize {
    let mut fence: Option<(char, usize)> = None;
    let mut after_last_close = 0;
    let mut at = 0;
    for line in tail.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        at += line.len();
        if let Some((c, n)) = fence {
            if is_closing_fence(body, c, n) {
                fence = None;
                after_last_close = at;
            }
        } else if let Some(opening) = opening_fence(body) {
            fence = Some(opening);
        }
    }
    if fence.is_some() {
        tail.len()
    } else {
        after_last_close
    }
}

/// Drops a lone trailing block marker (`-`, `*`, `+`, `>`, `###`, `1.`) so it
/// does not flash as a rule or stray punctuation before its text arrives.
fn strip_lone_trailing_marker(region: &str) -> &str {
    let trimmed_end = region.trim_end();
    if trimmed_end.is_empty() {
        return region;
    }
    let last_start = trimmed_end.rfind('\n').map_or(0, |i| i + 1);
    let last = trimmed_end[last_start..].trim();
    let digits = last.bytes().take_while(u8::is_ascii_digit).count();
    let is_lone = matches!(last, "-" | "*" | "+" | ">")
        || (!last.is_empty() && last.bytes().all(|b| b == b'#'))
        || (digits > 0 && matches!(&last[digits..], "." | ")"));
    if is_lone {
        &region[..last_start]
    } else {
        region
    }
}

/// Finds the largest byte offset in `text` that ends cleanly before a block
/// boundary (a blank line outside any code fence, without splitting an active
/// list or blockquote).
fn safe_split_offset(text: &str) -> usize {
    let mut fence: Option<(char, usize)> = None;
    let mut blank_before = false;
    let mut in_list_or_quote = false;
    let mut safe = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        if let Some((c, n)) = fence {
            if is_closing_fence(body, c, n) {
                fence = None;
            }
            blank_before = false;
        } else if body.trim().is_empty() {
            blank_before = true;
        } else {
            let complete_line = line.ends_with('\n');
            let continues = line_continues_list_or_quote(body);
            let maybe_continues =
                continues || (!complete_line && is_incomplete_list_or_quote_prefix(body));
            if blank_before {
                if !in_list_or_quote || !maybe_continues {
                    safe = at;
                    in_list_or_quote = continues;
                }
            } else if at == 0 {
                in_list_or_quote = continues;
            }
            if let Some(opening) = opening_fence(body) {
                fence = Some(opening);
            }
            blank_before = false;
        }
        at += line.len();
    }
    safe
}

fn opening_fence(line: &str) -> Option<(char, usize)> {
    let bytes = line.as_bytes();
    let indent = bytes.iter().take_while(|&&b| b == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let first = rest.as_bytes().first().copied()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = rest.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = &rest[count..];
    // Per CommonMark, backtick fence info strings cannot contain backticks.
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first as char, count))
}

fn is_closing_fence(line: &str, ch: char, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let indent = bytes.iter().take_while(|&&b| b == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let target = ch as u8;
    let count = rest.bytes().take_while(|&b| b == target).count();
    count >= min_len && rest[count..].trim().is_empty()
}

fn line_continues_list_or_quote(line: &str) -> bool {
    if line.starts_with('\t') || line.starts_with("  ") {
        return true;
    }
    let trimmed = line.trim_start_matches(' ');
    if trimmed.starts_with('>') {
        return true;
    }
    if matches!(trimmed.as_bytes(), [b'-' | b'*' | b'+', b' ' | b'\t', ..]) {
        return true;
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0
        && matches!(
            trimmed.as_bytes().get(digits..),
            Some([b'.' | b')', b' ' | b'\t', ..])
        )
}

fn is_incomplete_list_or_quote_prefix(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if matches!(trimmed, "" | "-" | "*" | "+" | ">") {
        return true;
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && matches!(&trimmed[digits..], "" | "." | ")")
}

fn parse_blocks(input: &str) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut builder = Builder::default();
    for event in Parser::new_ext(input, options) {
        builder.push(event);
    }
    builder.finish()
}

#[derive(Default)]
struct RichBuilder {
    buf: String,
    spans: Vec<(Range<usize>, SpanStyle)>,
    bold: usize,
    italic: usize,
    strike: usize,
    code: usize,
    link: usize,
}

impl RichBuilder {
    fn style(&self) -> SpanStyle {
        let mut bits = 0;
        if self.bold > 0 {
            bits |= SpanStyle::BOLD;
        }
        if self.italic > 0 {
            bits |= SpanStyle::ITALIC;
        }
        if self.strike > 0 {
            bits |= SpanStyle::STRIKE;
        }
        if self.code > 0 {
            bits |= SpanStyle::CODE;
        }
        if self.link > 0 {
            bits |= SpanStyle::LINK;
        }
        SpanStyle(bits)
    }

    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let start = self.buf.len();
        self.buf.push_str(text);
        let end = self.buf.len();
        let style = self.style();
        if !style.is_plain() {
            if let Some((last_range, last_style)) = self.spans.last_mut()
                && *last_style == style
                && last_range.end == start
            {
                last_range.end = end;
            } else {
                self.spans.push((start..end, style));
            }
        }
    }

    fn build(self) -> RichText {
        RichText {
            text: self.buf.into(),
            spans: self.spans,
        }
    }
}

enum Frame {
    Blocks(Vec<Block>),
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Item {
        task: Option<bool>,
        blocks: Vec<Block>,
    },
    Table {
        align: Vec<ColumnAlign>,
        head: Vec<RichText>,
        rows: Vec<Vec<RichText>>,
        in_head: bool,
        current_row: Vec<RichText>,
    },
}

struct Builder {
    frames: Vec<Frame>,
    inline: Option<RichBuilder>,
    heading: Option<u8>,
    code: Option<(String, String)>,
    image: Option<RichBuilder>,
    in_cell: bool,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            frames: vec![Frame::Blocks(Vec::new())],
            inline: None,
            heading: None,
            code: None,
            image: None,
            in_cell: false,
        }
    }
}

impl Builder {
    fn push(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => {
                if let Some((_, buf)) = &mut self.code {
                    buf.push_str(&text);
                } else if let Some(alt) = &mut self.image {
                    alt.push_text(&text);
                } else {
                    self.ensure_inline().push_text(&text);
                }
            }
            Event::Code(code) => {
                if let Some(alt) = &mut self.image {
                    alt.push_text(&code);
                } else {
                    let inline = self.ensure_inline();
                    inline.code += 1;
                    inline.push_text(&code);
                    inline.code -= 1;
                }
            }
            Event::SoftBreak => {
                if let Some((_, buf)) = &mut self.code {
                    buf.push('\n');
                } else if let Some(inline) = &mut self.inline {
                    inline.push_text(" ");
                }
            }
            Event::HardBreak => {
                if let Some((_, buf)) = &mut self.code {
                    buf.push('\n');
                } else if let Some(inline) = &mut self.inline {
                    inline.push_text("\n");
                }
            }
            Event::Rule => {
                self.flush_paragraph();
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item { task, .. }) = self
                    .frames
                    .iter_mut()
                    .rev()
                    .find(|f| matches!(f, Frame::Item { .. }))
                {
                    *task = Some(checked);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                let text = html.trim_end_matches('\n');
                if !text.is_empty() {
                    if let Some((_, buf)) = &mut self.code {
                        buf.push_str(&html);
                    } else {
                        self.ensure_inline().push_text(text);
                    }
                }
            }
            Event::FootnoteReference(label) => {
                self.ensure_inline().push_text(&format!("[^{label}]"));
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                let inline = self.ensure_inline();
                inline.code += 1;
                inline.push_text(&math);
                inline.code -= 1;
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.flush_paragraph();
                self.inline = Some(RichBuilder::default());
            }
            Tag::Heading { level, .. } => {
                self.flush_paragraph();
                self.heading = Some(heading_num(level));
                self.inline = Some(RichBuilder::default());
            }
            Tag::BlockQuote(_) => {
                self.flush_paragraph();
                self.frames.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.flush_paragraph();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_ascii_uppercase(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush_paragraph();
                self.frames.push(Frame::List {
                    start,
                    items: Vec::new(),
                });
            }
            Tag::Item => {
                self.flush_paragraph();
                self.frames.push(Frame::Item {
                    task: None,
                    blocks: Vec::new(),
                });
            }
            Tag::Table(alignments) => {
                self.flush_paragraph();
                let align = alignments
                    .into_iter()
                    .map(|a| match a {
                        Alignment::Center => ColumnAlign::Center,
                        Alignment::Right => ColumnAlign::Right,
                        Alignment::None | Alignment::Left => ColumnAlign::Left,
                    })
                    .collect();
                self.frames.push(Frame::Table {
                    align,
                    head: Vec::new(),
                    rows: Vec::new(),
                    in_head: false,
                    current_row: Vec::new(),
                });
            }
            Tag::TableHead => {
                if let Some(Frame::Table {
                    in_head,
                    current_row,
                    ..
                }) = self.frames.last_mut()
                {
                    *in_head = true;
                    current_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(Frame::Table {
                    in_head,
                    current_row,
                    ..
                }) = self.frames.last_mut()
                {
                    *in_head = false;
                    current_row.clear();
                }
            }
            Tag::TableCell => {
                self.in_cell = true;
                self.inline = Some(RichBuilder::default());
            }
            Tag::Emphasis => self.ensure_inline().italic += 1,
            Tag::Strong => self.ensure_inline().bold += 1,
            Tag::Strikethrough => self.ensure_inline().strike += 1,
            Tag::Link { .. } => self.ensure_inline().link += 1,
            Tag::Image { .. } => {
                self.image = Some(RichBuilder::default());
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_paragraph(),
            TagEnd::Heading(_) => {
                let level = self.heading.take().unwrap_or(1);
                if let Some(inline) = self.inline.take() {
                    self.push_block(Block::Heading {
                        level,
                        text: inline.build(),
                    });
                }
            }
            TagEnd::BlockQuote(_) => {
                self.flush_paragraph();
                if let Some(Frame::Quote(blocks)) = self.frames.pop()
                    && !blocks.is_empty()
                {
                    self.push_block(Block::Quote(blocks));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((language, mut code)) = self.code.take() {
                    if code.ends_with('\n') {
                        code.pop();
                    }
                    self.push_block(Block::Code {
                        language: language.into(),
                        code: code.into(),
                    });
                }
            }
            TagEnd::Item => {
                self.flush_paragraph();
                if let Some(Frame::Item { task, blocks }) = self.frames.pop()
                    && let Some(Frame::List { items, .. }) = self.frames.last_mut()
                {
                    items.push(ListItem { task, blocks });
                }
            }
            TagEnd::List(_) => {
                self.flush_paragraph();
                if let Some(Frame::List { start, items }) = self.frames.pop()
                    && !items.is_empty()
                {
                    self.push_block(Block::List { start, items });
                }
            }
            TagEnd::TableCell => {
                self.in_cell = false;
                let cell = self.inline.take().unwrap_or_default().build();
                if let Some(Frame::Table { current_row, .. }) = self.frames.last_mut() {
                    current_row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(Frame::Table {
                    head,
                    current_row,
                    in_head,
                    ..
                }) = self.frames.last_mut()
                {
                    *head = std::mem::take(current_row);
                    *in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(Frame::Table {
                    rows,
                    current_row,
                    in_head,
                    head,
                    ..
                }) = self.frames.last_mut()
                {
                    let row = std::mem::take(current_row);
                    if *in_head {
                        *head = row;
                    } else if !row.is_empty() {
                        rows.push(row);
                    }
                }
            }
            TagEnd::Table => {
                if let Some(Frame::Table {
                    align,
                    head,
                    rows,
                    current_row,
                    in_head,
                }) = self.frames.pop()
                {
                    let mut head = head;
                    let mut rows = rows;
                    if !current_row.is_empty() {
                        if in_head {
                            head = current_row;
                        } else {
                            rows.push(current_row);
                        }
                    }
                    if !head.is_empty() || !rows.is_empty() {
                        self.push_block(Block::Table { align, head, rows });
                    }
                }
            }
            TagEnd::Emphasis => {
                if let Some(inline) = &mut self.inline {
                    inline.italic = inline.italic.saturating_sub(1);
                }
            }
            TagEnd::Strong => {
                if let Some(inline) = &mut self.inline {
                    inline.bold = inline.bold.saturating_sub(1);
                }
            }
            TagEnd::Strikethrough => {
                if let Some(inline) = &mut self.inline {
                    inline.strike = inline.strike.saturating_sub(1);
                }
            }
            TagEnd::Link => {
                if let Some(inline) = &mut self.inline {
                    inline.link = inline.link.saturating_sub(1);
                }
            }
            TagEnd::Image => {
                if let Some(alt) = self.image.take() {
                    let alt_text = alt.build().text;
                    let label = if alt_text.trim().is_empty() {
                        "[image]".to_owned()
                    } else {
                        format!("[image: {}]", alt_text.trim())
                    };
                    self.ensure_inline().push_text(&label);
                }
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<Block> {
        if self.in_cell {
            self.end(TagEnd::TableCell);
        }
        if self.code.is_some() {
            self.end(TagEnd::CodeBlock);
        }
        if self.heading.is_some() {
            self.end(TagEnd::Heading(HeadingLevel::H1));
        }
        self.flush_paragraph();
        while self.frames.len() > 1 {
            let end = match self.frames.last() {
                Some(Frame::Quote(_)) => TagEnd::BlockQuote(None),
                Some(Frame::List { start, .. }) => TagEnd::List(start.is_some()),
                Some(Frame::Item { .. }) => TagEnd::Item,
                Some(Frame::Table { .. }) => TagEnd::Table,
                _ => break,
            };
            self.end(end);
        }
        match self.frames.pop() {
            Some(Frame::Blocks(blocks)) => blocks,
            _ => Vec::new(),
        }
    }

    fn ensure_inline(&mut self) -> &mut RichBuilder {
        self.inline.get_or_insert_with(RichBuilder::default)
    }

    fn flush_paragraph(&mut self) {
        if self.in_cell {
            return;
        }
        if let Some(inline) = self.inline.take() {
            let rich = inline.build();
            if !rich.text.is_empty() {
                self.push_block(Block::Paragraph(rich));
            }
        }
    }

    fn push_block(&mut self, block: Block) {
        for frame in self.frames.iter_mut().rev() {
            match frame {
                Frame::Blocks(blocks) | Frame::Quote(blocks) | Frame::Item { blocks, .. } => {
                    blocks.push(block);
                    return;
                }
                _ => {}
            }
        }
    }
}

fn heading_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_spans(rich: &RichText) {
        let mut prev_end = 0;
        for (range, style) in &rich.spans {
            assert!(!style.is_plain());
            assert!(range.start >= prev_end, "overlapping or unsorted spans");
            assert!(range.start < range.end, "empty or inverted span");
            assert!(rich.text.is_char_boundary(range.start));
            assert!(rich.text.is_char_boundary(range.end));
            prev_end = range.end;
        }
    }

    #[test]
    fn incremental_streaming_commits_completed_blocks_and_matches_final_parse() {
        let full = "# Title\n\nFirst **bold** paragraph.\n\n```rust\nlet x = **not_bold**;\n```\n\n- one\n\n- two\n\nDone with *émoji* 🚀!";
        let mut doc = MarkdownDoc::new();
        let mut acc = String::new();
        let mut last_committed = 0;

        for ch in full.chars() {
            acc.push(ch);
            doc.sync_streaming(&acc);
            assert!(doc.committed_end() >= last_committed);
            last_committed = doc.committed_end();
            for block in doc.blocks() {
                if let Block::Paragraph(r) | Block::Heading { text: r, .. } = block {
                    assert_valid_spans(r);
                }
            }
        }
        assert!(doc.committed_end() > 0, "should have committed earlier blocks");
        let streamed_blocks: Vec<Block> = doc.blocks().into_iter().cloned().collect();

        doc.finish(full);
        let final_blocks: Vec<Block> = doc.blocks().into_iter().cloned().collect();
        assert_eq!(streamed_blocks, final_blocks);
    }

    #[test]
    fn repairs_unclosed_inline_syntax_without_corrupting_open_code_fences() {
        let mut doc = MarkdownDoc::new();
        let partial = "Here is **bol";
        doc.sync_streaming(partial);
        assert_eq!(
            doc.blocks(),
            vec![&Block::Paragraph(RichText {
                text: "Here is bol".into(),
                spans: vec![(8..11, SpanStyle(SpanStyle::BOLD))],
            })]
        );

        let mut code_doc = MarkdownDoc::new();
        let open_code = "```python\nx = a ** b\nprint(`hi";
        code_doc.sync_streaming(open_code);
        assert_eq!(
            code_doc.blocks(),
            vec![&Block::Code {
                language: "PYTHON".into(),
                code: "x = a ** b\nprint(`hi".into(),
            }]
        );
    }

    #[test]
    fn stitches_only_after_closing_fence_in_tail() {
        let tail = "```js\nconst a = **1;\n```\n\nWait **now";
        assert_eq!(tail_stitch_offset(tail), "```js\nconst a = **1;\n```\n".len());
        let repaired = repair_streaming_tail(tail);
        assert!(repaired.contains("const a = **1;"));
        assert!(repaired.ends_with("Wait **now**"));
    }

    #[test]
    fn parses_gfm_tables_task_lists_and_nested_emphasis() {
        let input = "\
| Key | Val |
| :--- | ---: |
| **a** | `1` |

- [x] done
- [ ] todo

***both*** and [link](https://example.com) and ~~old~~";
        let blocks = parse_blocks(input);
        assert!(matches!(blocks[0], Block::Table { .. }));
        if let Block::Table {
            align, head, rows, ..
        } = &blocks[0]
        {
            assert_eq!(align, &[ColumnAlign::Left, ColumnAlign::Right]);
            assert_eq!(head.len(), 2);
            assert_eq!(rows.len(), 1);
            assert_valid_spans(&rows[0][0]);
            assert_valid_spans(&rows[0][1]);
        }
        if let Block::List { items, .. } = &blocks[1] {
            assert_eq!(items[0].task, Some(true));
            assert_eq!(items[1].task, Some(false));
        } else {
            panic!("expected list");
        }
        if let Block::Paragraph(rich) = &blocks[2] {
            assert_valid_spans(rich);
            assert_eq!(rich.text.as_ref(), "both and link and old");
            assert!(rich.spans.iter().any(|(_, s)| s.has(SpanStyle::BOLD) && s.has(SpanStyle::ITALIC)));
            assert!(rich.spans.iter().any(|(_, s)| s.has(SpanStyle::LINK)));
            assert!(rich.spans.iter().any(|(_, s)| s.has(SpanStyle::STRIKE)));
        } else {
            panic!("expected paragraph");
        }
    }

    #[test]
    fn does_not_split_loose_list_across_blank_lines_while_streaming() {
        let loose = "- item one\n\n- item two\n\n- item three";
        assert_eq!(safe_split_offset(loose), 0);
        let after_list = "- item one\n\n- item two\n\nParagraph after";
        assert_eq!(safe_split_offset(after_list), "- item one\n\n- item two\n\n".len());
    }

    #[test]
    fn strips_lone_trailing_marker_to_prevent_flicker() {
        assert_eq!(strip_lone_trailing_marker("hello\n-"), "hello\n");
        assert_eq!(strip_lone_trailing_marker("hello\n###"), "hello\n");
        assert_eq!(strip_lone_trailing_marker("hello\n1."), "hello\n");
        assert_eq!(strip_lone_trailing_marker("hello\n- item"), "hello\n- item");
    }

    #[test]
    fn backtick_info_string_containing_backtick_is_not_a_fence() {
        assert_eq!(opening_fence("```inline` text"), None);
        assert_eq!(opening_fence("```rust"), Some(('`', 3)));
        assert_eq!(opening_fence("~~~yaml"), Some(('~', 3)));
    }
}
