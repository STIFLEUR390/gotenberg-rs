//! Markdown templates for `/forms/chromium/{convert,screenshot}/markdown`.
//!
//! `index.html` is a Go-template subset: literal text, `{{/* comments */}}` and
//! `{{ toHTML "file.md" }}` actions. Anything else in a template action is refused `400`.
//! Each Markdown file goes through `pulldown-cmark` then `ammonia`, so injected scripts or
//! event handlers in Markdown never reach the page.

use std::{collections::HashMap, path::PathBuf};

use pulldown_cmark::{Options, Parser, html};

use crate::error::Error;

const OPTIONS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_FOOTNOTES);

pub fn render_template(
    template: &str,
    uploads: &HashMap<String, PathBuf>,
) -> Result<String, Error> {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(Error::BadRequest(
                "Invalid form data: 'index.html' has an unclosed '{{' template action".into(),
            ));
        };
        let action = after[..end].trim();
        let body = &after[end + 2..];
        if action.starts_with("/*") && action.ends_with("*/") {
            rest = body;
            continue;
        }
        let file = parse_to_html(action).ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: 'index.html' contains an unsupported template action \
                 '{{{{ {action} }}}}' (only text, comments and toHTML are allowed)"
            ))
        })?;
        let path = uploads.get(&file).ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: 'index.html' refers to '{file}', which was not uploaded"
            ))
        })?;
        let markdown = std::fs::read_to_string(path).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: Markdown file '{file}' is not readable UTF-8 ({e})"
            ))
        })?;
        output.push_str(&markdown_to_clean_html(&markdown));
        rest = body;
    }
    output.push_str(rest);
    Ok(output)
}

/// `toHTML "file.md"` or `toHTML \`file.md\``, nothing else.
fn parse_to_html(action: &str) -> Option<String> {
    let rest = action.strip_prefix("toHTML")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    let quote = rest.chars().next()?;
    if !matches!(quote, '"' | '`') {
        return None;
    }
    let inner = rest[1..].strip_suffix(quote)?;
    if inner.is_empty() || inner.contains(quote) {
        return None;
    }
    // The closing quote must be the last character: no extra arguments.
    if inner.contains('"') || inner.contains('`') {
        return None;
    }
    Some(inner.to_string())
}

pub fn markdown_to_clean_html(markdown: &str) -> String {
    let parser = Parser::new_ext(markdown, OPTIONS);
    let mut raw = String::new();
    html::push_html(&mut raw, parser);
    ammonia::clean(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, content: &str) -> (String, PathBuf) {
        let dir = std::env::temp_dir().join(format!("gotenberg-md-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        (name.to_string(), path)
    }

    #[test]
    fn text_comments_and_actions_are_accepted() {
        let (name, path) = file("notes.md", "# Title\n\nHello **world**");
        let uploads = HashMap::from([(name, path)]);
        let html = render_template(
            "<html><body>{{/* ignored */}}<main>{{ toHTML \"notes.md\" }}</main></body></html>",
            &uploads,
        )
        .unwrap();
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<strong>world</strong>"));
        assert!(!html.contains("ignored"));
    }

    #[test]
    fn anything_other_than_tohtml_is_a_400() {
        let uploads = HashMap::new();
        for template in [
            "<p>{{ .Title }}</p>",
            "<p>{{ toHTML }}",
            "<p>{{ toHTML \"a.md\" \"b\" }}</p>",
            "<p>{{ toHTML a.md }}</p>",
        ] {
            let error = render_template(template, &uploads).unwrap_err();
            assert_eq!(error.status().as_u16(), 400, "{template}");
            assert!(error.detail().contains("index.html"));
        }
        assert!(render_template("<p>{{ toHTML \"a.md\" }}", &uploads).is_err());
    }

    #[test]
    fn missing_markdown_is_named() {
        let error =
            render_template("<p>{{ toHTML \"missing.md\" }}</p>", &HashMap::new()).unwrap_err();
        assert_eq!(error.status().as_u16(), 400);
        assert!(error.detail().contains("missing.md"));
    }

    #[test]
    fn script_in_markdown_is_stripped_before_print() {
        let (name, path) = file(
            "evil.md",
            "<script>alert(1)</script>\n\n[x](javascript:alert(1))",
        );
        let html = render_template(
            "<body>{{ toHTML \"evil.md\" }}</body>",
            &HashMap::from([(name, path)]),
        )
        .unwrap();
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
    }
}
