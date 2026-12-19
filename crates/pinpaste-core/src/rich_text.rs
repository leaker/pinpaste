use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichSpanStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichSpan {
    pub text: String,
    pub style: RichSpanStyle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RichBlock {
    Heading { level: u8, spans: Vec<RichSpan> },
    Paragraph { spans: Vec<RichSpan> },
    ListItem { spans: Vec<RichSpan> },
    CodeBlock { code: String },
}

/// Lightweight structured rich-text document parsed from clipboard HTML without embedding a WebView.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichDocument {
    pub blocks: Vec<RichBlock>,
}

impl RichDocument {
    pub fn from_html(html: &str) -> Self {
        let mut blocks = Vec::new();
        let mut current_spans: Vec<RichSpan> = Vec::new();
        let mut style = RichSpanStyle::default();
        let mut in_pre = false;
        let mut in_list_item = false;
        let mut heading_level: Option<u8> = None;
        let mut text_buf = String::new();

        let flush_text = |text_buf: &mut String,
                          current_spans: &mut Vec<RichSpan>,
                          style: &RichSpanStyle,
                          in_pre: bool| {
            if text_buf.is_empty() {
                return;
            }
            let decoded = decode_basic_entities(text_buf);
            text_buf.clear();
            let text = if in_pre {
                decoded
            } else {
                collapse_whitespace(&decoded)
            };
            if !text.is_empty() {
                current_spans.push(RichSpan {
                    text,
                    style: style.clone(),
                });
            }
        };

        let flush_block = |blocks: &mut Vec<RichBlock>,
                           current_spans: &mut Vec<RichSpan>,
                           heading_level: &mut Option<u8>,
                           in_list_item: &mut bool,
                           in_pre: bool| {
            if current_spans.is_empty() {
                return;
            }
            let spans = std::mem::take(current_spans);
            if in_pre {
                let code = spans.into_iter().map(|s| s.text).collect::<String>();
                blocks.push(RichBlock::CodeBlock { code });
            } else if let Some(level) = heading_level.take() {
                blocks.push(RichBlock::Heading { level, spans });
            } else if *in_list_item {
                *in_list_item = false;
                blocks.push(RichBlock::ListItem { spans });
            } else {
                blocks.push(RichBlock::Paragraph { spans });
            }
        };

        let mut chars = html.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '<' {
                flush_text(&mut text_buf, &mut current_spans, &style, in_pre);
                let mut tag = String::new();
                for t in chars.by_ref() {
                    if t == '>' {
                        break;
                    }
                    tag.push(t);
                }
                let tag_trim = tag.trim();
                let is_closing = tag_trim.starts_with('/');
                let name = tag_trim
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('/')
                    .to_ascii_lowercase();

                match name.as_str() {
                    "b" | "strong" => style.bold = !is_closing,
                    "i" | "em" => style.italic = !is_closing,
                    "code" => style.code = !is_closing,
                    "br" => current_spans.push(RichSpan {
                        text: "\n".into(),
                        style: style.clone(),
                    }),
                    "pre" => {
                        if is_closing {
                            flush_block(
                                &mut blocks,
                                &mut current_spans,
                                &mut heading_level,
                                &mut in_list_item,
                                true,
                            );
                            in_pre = false;
                        } else {
                            flush_block(
                                &mut blocks,
                                &mut current_spans,
                                &mut heading_level,
                                &mut in_list_item,
                                false,
                            );
                            in_pre = true;
                        }
                    }
                    "p" | "div" => {
                        flush_block(
                            &mut blocks,
                            &mut current_spans,
                            &mut heading_level,
                            &mut in_list_item,
                            in_pre,
                        );
                    }
                    "li" => {
                        flush_block(
                            &mut blocks,
                            &mut current_spans,
                            &mut heading_level,
                            &mut in_list_item,
                            in_pre,
                        );
                        if !is_closing {
                            in_list_item = true;
                        }
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush_block(
                            &mut blocks,
                            &mut current_spans,
                            &mut heading_level,
                            &mut in_list_item,
                            in_pre,
                        );
                        if !is_closing {
                            heading_level = name[1..].parse::<u8>().ok();
                        }
                    }
                    _ => {}
                }
            } else {
                text_buf.push(ch);
            }
        }

        flush_text(&mut text_buf, &mut current_spans, &style, in_pre);
        flush_block(
            &mut blocks,
            &mut current_spans,
            &mut heading_level,
            &mut in_list_item,
            in_pre,
        );

        Self { blocks }
    }

    pub fn to_plain_text(&self) -> String {
        let mut lines = Vec::new();
        for block in &self.blocks {
            match block {
                RichBlock::Heading { spans, .. } | RichBlock::Paragraph { spans } => {
                    lines.push(spans.iter().map(|s| s.text.as_str()).collect::<String>());
                }
                RichBlock::ListItem { spans } => {
                    let body = spans.iter().map(|s| s.text.as_str()).collect::<String>();
                    lines.push(format!("• {body}"));
                }
                RichBlock::CodeBlock { code } => lines.push(code.clone()),
            }
        }
        lines.join("\n")
    }
}

fn decode_basic_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.trim().is_empty() {
        String::new()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_html_into_structured_blocks() {
        let doc = RichDocument::from_html(
            "<h1>Title</h1><p>Hello <b>Rust</b> &amp; GPUI</p><li>Item 1</li>",
        );
        assert_eq!(doc.blocks.len(), 3);
        assert_eq!(doc.to_plain_text(), "Title\nHello Rust & GPUI\n• Item 1");
    }
}
