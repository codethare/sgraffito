//! The markdown a document's text holds, read at render time.
//!
//! A text box and a note store exactly the characters the user typed. While one is being edited the
//! editor lays those characters out raw, so the markers are visible and editable; once the edit ends
//! the same string is laid out through [`runs`], which strips the markers and says how each stretch
//! is drawn. Nothing derived is stored: a heading is a line that starts with `#`, read again on the
//! next frame and after a restart.
//!
//! The subset is deliberate. Headings, bullets, quotes, fenced code, bold, italic, inline code and
//! links are rendered; anything else — tables, images, nested lists, horizontal rules — stays the
//! characters the user typed, which is what a marker without a renderer has to do.

use std::borrow::Cow;

/// How one stretch of a text is drawn. A stretch can carry several at once: a code span inside a
/// heading is monospaced at the heading's size.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Style {
    /// The heading level, 1 to 6, for a line that opened with that many `#`.
    pub heading: Option<u8>,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

impl Style {
    pub const BODY: Style = Style {
        heading: None,
        bold: false,
        italic: false,
        code: false,
    };

    fn bold(self) -> Style {
        Style {
            bold: !self.bold,
            ..self
        }
    }

    fn italic(self) -> Style {
        Style {
            italic: !self.italic,
            ..self
        }
    }
}

/// One contiguous stretch of a text that shares a style. Concatenating the runs of a text gives what
/// the reader sees: the markers that chose the styles are gone.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Run<'a> {
    pub text: Cow<'a, str>,
    pub style: Style,
}

/// How much larger than the text's own size a heading of `level` is drawn.
pub fn heading_scale(level: u8) -> f32 {
    match level {
        1 => 1.5,
        2 => 1.3,
        3 => 1.18,
        _ => 1.1,
    }
}

/// The largest heading in `text`, as the scale its lines are drawn at, or 1.0 when it has none. A
/// caller that must reserve room before laying the text out — the damage box a text declares — uses
/// this instead of reading the layout, which is computed later.
pub fn max_heading_scale(text: &str) -> f32 {
    let mut fenced = false;
    let mut scale: f32 = 1.0;
    for line in text.split('\n') {
        if is_fence(line) {
            fenced = !fenced;
            continue;
        }
        if !fenced && let Some(level) = heading_level(line) {
            scale = scale.max(heading_scale(level));
        }
    }
    scale
}

/// Split `text` into styled runs. Newlines stay in the run text, so the caller's line breaks apply
/// unchanged, and a marker with no closer is the literal characters the user typed.
pub fn runs(text: &str) -> Vec<Run<'_>> {
    let mut out: Vec<Run<'_>> = Vec::new();
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        if is_fence(body) {
            fenced = !fenced;
            continue;
        }
        if fenced {
            let code = Style {
                code: true,
                ..Style::BODY
            };
            push(&mut out, body, code);
            // The newline belongs to the code line: its height is the code's.
            push(&mut out, newline, code);
            continue;
        }
        if let Some(level) = heading_level(body) {
            let rest = body[level as usize..].trim_start();
            inline(
                rest,
                Style {
                    heading: Some(level),
                    ..Style::BODY
                },
                &mut out,
            );
            push(&mut out, newline, Style::BODY);
            continue;
        }
        if let Some(rest) = bullet(body) {
            // The marker is replaced, not removed: a bulleted line without its dot reads as a line
            // the user forgot to finish.
            push(&mut out, "\u{2022} ", Style::BODY);
            inline(rest, Style::BODY, &mut out);
            push(&mut out, newline, Style::BODY);
            continue;
        }
        if let Some(rest) = quote(body) {
            inline(
                rest,
                Style {
                    italic: true,
                    ..Style::BODY
                },
                &mut out,
            );
            push(&mut out, newline, Style::BODY);
            continue;
        }
        inline(body, Style::BODY, &mut out);
        push(&mut out, newline, Style::BODY);
    }
    out
}

fn push<'a>(out: &mut Vec<Run<'a>>, text: &'a str, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.style == style
    {
        last.text = Cow::Owned(format!("{}{text}", last.text));
        return;
    }
    out.push(Run {
        text: Cow::Borrowed(text),
        style,
    });
}

fn push_char(out: &mut Vec<Run<'_>>, c: char, style: Style) {
    if let Some(last) = out.last_mut()
        && last.style == style
    {
        last.text.to_mut().push(c);
        return;
    }
    out.push(Run {
        text: Cow::Owned(c.to_string()),
        style,
    });
}

/// A line that opens a fenced code block.
fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// The level of a heading line, and how many bytes its marker takes.
fn heading_level(line: &str) -> Option<u8> {
    let line = line.trim_start();
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &line[hashes..];
    (rest.is_empty() || rest.starts_with(' ')).then_some(hashes as u8)
}

/// The content of a bulleted line, its marker gone.
fn bullet(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = &line[indent..];
    let mut chars = rest.chars();
    let marker = chars.next()?;
    let spaced = chars.next()?;
    (matches!(marker, '-' | '*' | '+') && spaced == ' ').then(|| &rest[2..])
}

/// The content of a quoted line, its marker gone.
fn quote(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = line[indent..].strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn inline<'a>(text: &'a str, base: Style, out: &mut Vec<Run<'a>>) {
    let mut plain = 0;
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(after) = rest.strip_prefix('\\')
            && let Some(c) = after.chars().next()
            && c.is_ascii_punctuation()
        {
            push(out, &text[plain..i], base);
            push_char(out, c, base);
            i += 1 + c.len_utf8();
            plain = i;
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            push(out, &text[plain..i], base);
            push(out, &after[..end], Style { code: true, ..base });
            i += 1 + end + 1;
            plain = i;
            continue;
        }
        if rest.starts_with('[')
            && let Some((label, consumed)) = link(rest)
        {
            push(out, &text[plain..i], base);
            push(out, label, base);
            i += consumed;
            plain = i;
            continue;
        }
        if let Some((marker, len, close)) = emphasis(rest, &text[..i])
            && let Some(end) = closer(&text[i + len..], close)
        {
            // The closer is consumed here, so it cannot be read again as a second opener; the words
            // between are read again with the style applied, which nests.
            push(out, &text[plain..i], base);
            let inner = &text[i + len..i + len + end];
            inline(inner, marker.apply(base), out);
            i += len + end + close.len();
            plain = i;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    push(out, &text[plain..], base);
}

/// Where the delimiter `close` ends an emphasis starting at the beginning of `rest`: past the word
/// before it, so a lone marker between spaces stays a character.
fn closer(rest: &str, close: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = rest[from..].find(close) {
        let end = from + at;
        if end > 0 && !rest[..end].ends_with(char::is_whitespace) {
            return Some(end);
        }
        from = end + close.len();
    }
    None
}

#[derive(Clone, Copy)]
enum Marker {
    Bold,
    Italic,
    Both,
}

impl Marker {
    fn apply(self, style: Style) -> Style {
        match self {
            Marker::Bold => style.bold(),
            Marker::Italic => style.italic(),
            Marker::Both => style.bold().italic(),
        }
    }
}

/// The emphasis marker at the start of `rest`, its length, and the delimiter that closes it. `_`
/// inside a word is not emphasis: `snake_case` stays a word.
fn emphasis(rest: &str, before: &str) -> Option<(Marker, usize, &'static str)> {
    let word_start = !before
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric());
    // A marker followed by a space opens nothing: `2 * 3 * 4` is arithmetic.
    let opens = rest.chars().nth(1).is_some_and(|c| !c.is_whitespace());
    if rest.starts_with("***") && opens {
        return Some((Marker::Both, 3, "***"));
    }
    if rest.starts_with("**") && opens {
        return Some((Marker::Bold, 2, "**"));
    }
    if rest.starts_with("__") && word_start && opens {
        return Some((Marker::Bold, 2, "__"));
    }
    if rest.starts_with('*') && opens {
        return Some((Marker::Italic, 1, "*"));
    }
    if rest.starts_with('_') && word_start && opens {
        return Some((Marker::Italic, 1, "_"));
    }
    None
}

/// `[label](url)`: the label is what the reader sees, and the address stays in the stored text until
/// the text is edited again.
fn link(rest: &str) -> Option<(&str, usize)> {
    let inner = rest.strip_prefix('[')?;
    let label_end = inner.find("](")?;
    let close = inner[label_end + 2..].find(')')?;
    let consumed = 1 + label_end + 2 + close + 1;
    Some((&inner[..label_end], consumed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runs of `text`, as a reader sees them: adjacent runs of one style joined, so a test says
    /// what the page looks like rather than how the scanner sliced it.
    fn seen(text: &str) -> Vec<(String, Style)> {
        let mut out: Vec<(String, Style)> = Vec::new();
        for run in runs(text) {
            match out.last_mut() {
                Some((seen, style)) if *style == run.style => seen.push_str(&run.text),
                _ => out.push((run.text.into_owned(), run.style)),
            }
        }
        out
    }

    fn body(text: &str) -> (String, Style) {
        (text.into(), Style::BODY)
    }

    #[test]
    fn plain_words_are_one_run() {
        assert_eq!(
            seen("hello there\nsecond"),
            vec![body("hello there\nsecond")]
        );
    }

    #[test]
    fn a_heading_keeps_its_words_and_loses_its_hashes() {
        assert_eq!(
            seen("## A title\nbody"),
            vec![
                (
                    "A title".into(),
                    Style {
                        heading: Some(2),
                        ..Style::BODY
                    }
                ),
                body("\nbody"),
            ]
        );
    }

    #[test]
    fn bold_and_italic_are_toggles() {
        let bold = Style {
            bold: true,
            ..Style::BODY
        };
        let italic = Style {
            italic: true,
            ..Style::BODY
        };
        assert_eq!(
            seen("a **b** *c* d"),
            vec![
                body("a "),
                ("b".into(), bold),
                body(" "),
                ("c".into(), italic),
                body(" d")
            ]
        );
        // Both at once, either written nested or as one marker.
        assert_eq!(
            seen("***x***"),
            vec![(
                "x".into(),
                Style {
                    bold: true,
                    italic: true,
                    ..Style::BODY
                }
            )]
        );
        // Nested: the outer bold covers every word, and the inner pair adds italics to one of them.
        let both = Style {
            bold: true,
            italic: true,
            ..Style::BODY
        };
        assert_eq!(
            seen("**a *b* c**"),
            vec![("a ".into(), bold), ("b".into(), both), (" c".into(), bold)]
        );
    }

    #[test]
    fn an_unclosed_marker_is_the_character_typed() {
        assert_eq!(seen("2 * 3 * 4"), vec![body("2 * 3 * 4")]);
        assert_eq!(seen("**unclosed"), vec![body("**unclosed")]);
        assert_eq!(seen("a ` b"), vec![body("a ` b")]);
    }

    #[test]
    fn underscores_inside_a_word_are_not_emphasis() {
        assert_eq!(seen("snake_case_name"), vec![body("snake_case_name")]);
        assert_eq!(
            seen("_a_"),
            vec![(
                "a".into(),
                Style {
                    italic: true,
                    ..Style::BODY
                }
            )]
        );
    }

    #[test]
    fn a_backslash_shows_the_marker_it_escapes() {
        assert_eq!(seen("a \\*b\\*"), vec![body("a *b*")]);
    }

    #[test]
    fn a_code_span_is_code_and_takes_no_emphasis() {
        assert_eq!(
            seen("use `a*b*c` here"),
            vec![
                body("use "),
                (
                    "a*b*c".into(),
                    Style {
                        code: true,
                        ..Style::BODY
                    }
                ),
                body(" here"),
            ]
        );
        // A fence strips its own lines and keeps the code inside them.
        assert_eq!(
            seen("```\nlet x = 1;\n```\nafter"),
            vec![
                (
                    "let x = 1;\n".into(),
                    Style {
                        code: true,
                        ..Style::BODY
                    }
                ),
                body("after"),
            ]
        );
        // A line that looks like a heading inside a fence is code, not a heading.
        assert_eq!(
            seen("```\n# not a heading\n```"),
            vec![(
                "# not a heading\n".into(),
                Style {
                    code: true,
                    ..Style::BODY
                }
            )]
        );
    }

    #[test]
    fn a_bullet_keeps_a_dot_where_its_marker_was() {
        assert_eq!(
            seen("- one\n- two"),
            vec![body("\u{2022} one\n\u{2022} two")]
        );
        // A quote is the quote's content, in italics.
        assert_eq!(
            seen("> quoted"),
            vec![(
                "quoted".into(),
                Style {
                    italic: true,
                    ..Style::BODY
                }
            )]
        );
        // An ordered list is left as written: its number is content, not a marker to replace.
        assert_eq!(seen("1. one"), vec![body("1. one")]);
    }

    #[test]
    fn a_link_shows_its_label() {
        assert_eq!(
            seen("see [the docs](https://example.com) now"),
            vec![body("see the docs now")]
        );
    }

    #[test]
    fn the_reserved_height_follows_the_largest_heading() {
        assert_eq!(max_heading_scale("no headings"), 1.0);
        assert_eq!(max_heading_scale("# one\n## two"), heading_scale(1));
        assert_eq!(max_heading_scale("```\n# fenced\n```"), 1.0);
    }

    #[test]
    fn a_marker_only_text_renders_to_nothing() {
        assert!(runs("## ").is_empty());
        assert!(runs("```\n```").is_empty());
    }
}
