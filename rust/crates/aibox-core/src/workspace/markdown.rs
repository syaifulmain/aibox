//! Markdown to QML-friendly segments.
//!
//! Qt's `Text.MarkdownText` renders most of CommonMark correctly, but fenced
//! code blocks have no card, language label, or copy action. Splitting the
//! document at fenced/indented code blocks lets the preview keep Qt's Markdown
//! renderer for prose while drawing each code block as a real QML component.

use pulldown_cmark::{html, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MarkdownSegment {
    Html { html: String },
    Code { language: String, code: String },
}

fn render_html(events: &mut Vec<Event<'_>>) -> String {
    if events.is_empty() {
        return String::new();
    }
    let mut html = String::new();
    html::push_html(&mut html, events.drain(..));
    html
}

/// Splits `markdown` into HTML prose segments and code-block segments.
pub fn render_markdown_segments(markdown: &str) -> Vec<MarkdownSegment> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM;
    let mut parser = Parser::new_ext(markdown, options).peekable();
    let mut segments = Vec::new();
    let mut html_events = Vec::new();

    while let Some(event) = parser.next() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let html = render_html(&mut html_events);
                if !html.is_empty() {
                    segments.push(MarkdownSegment::Html { html });
                }
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let mut code = String::new();
                for next in parser.by_ref() {
                    match next {
                        Event::Text(text) => code.push_str(&text),
                        Event::SoftBreak | Event::HardBreak => code.push('\n'),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                if code.ends_with('\n') {
                    code.pop();
                }
                segments.push(MarkdownSegment::Code { language, code });
            }
            other => html_events.push(other),
        }
    }

    let html = render_html(&mut html_events);
    if !html.is_empty() {
        segments.push(MarkdownSegment::Html { html });
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_fenced_code_and_keeps_prose_as_html() {
        let markdown = "# Demo\n\nUse `cargo fmt`.\n\n```bash\ncargo fmt --all\ncargo clippy\n```\n\n![shot](images/shot.png)\n";
        let segments = render_markdown_segments(markdown);

        assert_eq!(segments.len(), 3, "unexpected segments: {segments:?}");
        assert!(matches!(
            &segments[0],
            MarkdownSegment::Html { html }
                if html.contains("<h1>Demo</h1>") && html.contains("<code>cargo fmt</code>")
        ));
        assert_eq!(
            segments[1],
            MarkdownSegment::Code {
                language: "bash".to_string(),
                code: "cargo fmt --all\ncargo clippy".to_string(),
            }
        );
        assert!(matches!(
            &segments[2],
            MarkdownSegment::Html { html }
                if html.contains("<img") && html.contains("images/shot.png")
        ));
    }

    #[test]
    fn plain_and_empty_documents_do_not_create_code_segments() {
        assert!(render_markdown_segments("").is_empty());
        assert_eq!(
            render_markdown_segments("Hello **world**."),
            vec![MarkdownSegment::Html {
                html: "<p>Hello <strong>world</strong>.</p>\n".to_string(),
            }]
        );
    }

    #[test]
    fn tables_task_lists_and_inline_code_reach_the_preview_html() {
        let markdown = "| Check | Command |\n| --- | --- |\n| Lint | `cargo clippy` |\n\n- [x] Preview\n- [ ] Save\n";
        let segments = render_markdown_segments(markdown);
        assert_eq!(segments.len(), 1);
        let MarkdownSegment::Html { html } = &segments[0] else {
            panic!("expected one HTML segment: {segments:?}");
        };
        assert!(html.contains("<table>"), "missing table: {html}");
        assert!(
            html.contains("<code>cargo clippy</code>"),
            "missing inline code: {html}"
        );
        assert!(
            html.contains("type=\"checkbox\"") && html.contains("checked"),
            "missing task list: {html}"
        );
    }

    #[test]
    fn fenced_info_uses_the_first_token_as_language() {
        let segments = render_markdown_segments("```bash title=\"script\"\necho hi\n```\n");
        assert_eq!(
            segments,
            vec![MarkdownSegment::Code {
                language: "bash".to_string(),
                code: "echo hi".to_string(),
            }]
        );
    }

    #[test]
    fn indented_code_blocks_are_split_too() {
        let segments = render_markdown_segments("    let x = 1;\n");
        assert_eq!(
            segments,
            vec![MarkdownSegment::Code {
                language: String::new(),
                code: "let x = 1;".to_string(),
            }]
        );
    }
}
