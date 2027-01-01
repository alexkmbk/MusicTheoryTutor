//! Окно подробной подсказки к текущему заданию и простой Markdown для неё:
//! заголовки, списки, абзацы и **жирный** текст.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, Div, Entity, FontWeight, HighlightStyle, StyledText, Task,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb,
    size,
};

use crate::{BLUE, MUTED, Piano};

#[derive(Debug, PartialEq)]
enum Block {
    Heading(String),
    /// Пункт списка: метка («•» или «1.») и текст.
    Item(String, String),
    Paragraph(String),
}

fn blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // Строки без пустой между ними — один абзац или пункт.
    let mut joined = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            joined = false;
        } else if let Some(title) = heading(line) {
            blocks.push(Block::Heading(title.into()));
            joined = false;
        } else if let Some((mark, text)) = item(line) {
            blocks.push(Block::Item(mark, text.into()));
            joined = true;
        } else if joined
            && let Some(Block::Paragraph(text) | Block::Item(_, text)) = blocks.last_mut()
        {
            text.push(' ');
            text.push_str(line);
        } else {
            blocks.push(Block::Paragraph(line.into()));
            joined = true;
        }
    }
    blocks
}

fn heading(line: &str) -> Option<&str> {
    let title = line.trim_start_matches('#');
    title.strip_prefix(' ').filter(|_| title != line)
}

fn item(line: &str) -> Option<(String, &str)> {
    if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("•".into(), text));
    }
    let (number, text) = line.split_once(". ")?;
    let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    is_number.then(|| (format!("{number}."), text))
}

/// Убирает `**` и возвращает, какие части текста были внутри.
fn bold(text: &str) -> (String, Vec<Range<usize>>) {
    let parts: Vec<_> = text.split("**").collect();
    if parts.len() % 2 == 0 {
        // Незакрытые звёздочки — просто текст.
        return (text.into(), Vec::new());
    }
    let mut plain = String::new();
    let mut ranges = Vec::new();
    for (index, part) in parts.into_iter().enumerate() {
        let start = plain.len();
        plain.push_str(part);
        if index % 2 == 1 && !part.is_empty() {
            ranges.push(start..plain.len());
        }
    }
    (plain, ranges)
}

fn styled(text: &str) -> StyledText {
    let (text, ranges) = bold(text);
    let style = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    StyledText::new(text).with_highlights(ranges.into_iter().map(|range| (range, style)))
}

fn render_block(block: Block) -> Div {
    match block {
        Block::Heading(text) => div()
            .mt_2()
            .text_lg()
            .text_color(rgb(BLUE))
            .child(styled(&text)),
        Block::Paragraph(text) => div().child(styled(&text)),
        Block::Item(mark, text) => div()
            .flex()
            .gap_2()
            .child(div().flex_none().w_5().text_color(rgb(MUTED)).child(mark))
            .child(div().flex_1().min_w_0().child(styled(&text))),
    }
}

pub struct DetailsWindow {
    piano: Entity<Piano>,
}

impl DetailsWindow {
    pub fn open(piano: Entity<Piano>, cx: &mut App) -> Task<anyhow::Result<WindowHandle<Self>>> {
        let bounds = Bounds::centered(None, size(px(560.), px(480.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(320.), px(240.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Подробная подсказка".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    cx.observe(&piano, |_, _, cx| cx.notify()).detach();
                    Self { piano }
                })
            },
        )
    }
}

impl Render for DetailsWindow {
    /// Показывает подсказку того задания, которое сейчас открыто у ученика.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lesson = &self.piano.read(cx).lesson;
        let number = lesson.position().map_or(0, |(number, _)| number);
        let exercise = lesson.opened();
        let title = exercise.map(|exercise| exercise.title.clone());
        let details = exercise.and_then(|exercise| exercise.details.as_deref());
        let blocks = match details {
            Some(details) => blocks(details),
            None => vec![Block::Paragraph("Подробной подсказки сейчас нет.".into())],
        };
        div()
            // У каждого задания своя прокрутка: новое открывается с начала.
            .id(("details", number))
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(title.map(|title| div().text_xl().child(title)))
                    .children(blocks.into_iter().map(render_block)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_blocks() {
        let text =
            "## Как\r\nпервая\r\nвторая\r\n\r\n- раз\r\n  два\r\n10. три\r\n\r\n#хэш\r\n1.5 тона";
        assert_eq!(
            blocks(text),
            [
                Block::Heading("Как".into()),
                Block::Paragraph("первая вторая".into()),
                Block::Item("•".into(), "раз два".into()),
                Block::Item("10.".into(), "три".into()),
                Block::Paragraph("#хэш 1.5 тона".into()),
            ]
        );
    }

    #[test]
    fn bold_ranges_count_bytes() {
        let (text, ranges) = bold("а **тон** б и **полутон**");
        let parts: Vec<_> = ranges.into_iter().map(|range| &text[range]).collect();
        assert_eq!(
            (text.as_str(), parts),
            ("а тон б и полутон", vec!["тон", "полутон"])
        );
        assert_eq!(bold("2 ** 3"), ("2 ** 3".into(), vec![]));
        assert_eq!(bold(""), ("".into(), vec![]));
    }
}
