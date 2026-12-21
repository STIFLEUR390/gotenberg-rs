//! CSS compatibility pass run on uploaded HTML/Markdown before Obscura prints it.
//!
//! Obscura 0.2.9 supports modern flex/grid/float, but not legacy vendor syntax,
//! absolute physical units (`in`, `cm`, `mm`, `pc`, `q`), CSS paged media, or the old
//! `clip: rect(...)` property. This pass rewrites what has an equivalent and leaves the
//! rest to the accepted-gaps table in `docs/06-rust-stack.md`.

use std::fmt::Write as _;

/// Rewrites every `<style>` block and `style="..."` attribute of an HTML document.
pub fn rewrite_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < html.len() {
        if html[i..].starts_with("<!--") {
            let end = html[i + 4..]
                .find("-->")
                .map(|offset| i + 4 + offset + 3)
                .unwrap_or(html.len());
            out.push_str(&html[i..end]);
            i = end;
            continue;
        }
        if html.as_bytes()[i] != b'<' {
            let next = html[i..].find('<').map(|o| i + o).unwrap_or(html.len());
            out.push_str(&html[i..next]);
            i = next;
            continue;
        }
        let tag_end = find_tag_end(html, i);
        let tag = &html[i..tag_end];
        let name = tag_name(tag);
        if matches!(name.as_str(), "style" | "script" | "textarea" | "title")
            && !tag.starts_with("</")
        {
            let closing = format!("</{name}");
            let content_start = tag_end;
            let end =
                find_ascii_case_insensitive(html, content_start, &closing).unwrap_or(html.len());
            if name == "style" {
                out.push_str(&rewrite_style_tag(tag));
                out.push_str(&rewrite_css(&html[content_start..end]));
            } else {
                out.push_str(tag);
                out.push_str(&html[content_start..end]);
            }
            i = end;
            continue;
        }
        out.push_str(&rewrite_style_attribute(tag));
        i = tag_end;
    }
    out
}

fn find_tag_end(html: &str, start: usize) -> usize {
    let bytes = html.as_bytes();
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return i + 1,
            None => {}
        }
        i += 1;
    }
    bytes.len()
}

fn tag_name(tag: &str) -> String {
    let inner = tag
        .trim_start_matches('<')
        .trim_start_matches('/')
        .trim_start();
    inner
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':')
        .collect::<String>()
        .to_ascii_lowercase()
}

fn find_ascii_case_insensitive(haystack: &str, start: usize, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || start + nb.len() > hb.len() {
        return None;
    }
    (start..=hb.len() - nb.len()).find(|&idx| hb[idx..idx + nb.len()].eq_ignore_ascii_case(nb))
}

fn rewrite_style_tag(tag: &str) -> String {
    rewrite_style_attribute(tag)
}

/// Rewrites a `style` attribute inside an HTML tag, leaving every other byte intact.
fn rewrite_style_attribute(tag: &str) -> String {
    let bytes = tag.as_bytes();
    let mut out = String::with_capacity(tag.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // Find the next `style` attribute name outside quotes.
        let rest = &tag[i..];
        let lower = rest.to_ascii_lowercase();
        let Some(pos) = lower.find("style") else {
            out.push_str(rest);
            break;
        };
        let abs = i + pos;
        let before_ok = abs > 0 && bytes[abs - 1].is_ascii_whitespace();
        let after = abs + 5;
        let after_bytes = bytes.get(after..).unwrap_or(&[]);
        let after_ws = after_bytes
            .iter()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        let eq = after + after_ws;
        let is_attr = before_ok
            && after_bytes.get(after_ws).is_some_and(|b| *b == b'=')
            && bytes.get(eq.wrapping_sub(after_ws)).is_some();
        if !is_attr {
            out.push_str(&tag[i..abs + 5]);
            i = abs + 5;
            continue;
        }
        out.push_str(&tag[i..eq + 1]);
        let mut quote_pos = eq + 1;
        while quote_pos < bytes.len() && bytes[quote_pos].is_ascii_whitespace() {
            out.push(bytes[quote_pos] as char);
            quote_pos += 1;
        }
        let Some(&quote) = bytes.get(quote_pos) else {
            break;
        };
        if quote != b'"' && quote != b'\'' {
            // Unquoted attribute: copy up to whitespace or tag end.
            let end = tag[quote_pos..]
                .find(|c: char| c.is_whitespace() || c == '>')
                .map(|o| quote_pos + o)
                .unwrap_or(tag.len());
            out.push_str(&rewrite_declarations(&tag[quote_pos..end]).replace('"', "'"));
            i = end;
            continue;
        }
        out.push(quote as char);
        let value_start = quote_pos + 1;
        let Some(rel_end) = tag[value_start..].find(quote as char) else {
            out.push_str(&tag[value_start..]);
            i = tag.len();
            continue;
        };
        let value_end = value_start + rel_end;
        out.push_str(&rewrite_declarations(&tag[value_start..value_end]));
        out.push(quote as char);
        i = value_end + 1;
    }
    out
}

/// Rewrites one CSS stylesheet or declaration list.
pub fn rewrite_css(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let _ = rewrite_block(css, &mut out);
    out
}

fn rewrite_block(css: &str, out: &mut String) -> usize {
    let bytes = css.as_bytes();
    let mut i = 0usize;
    let mut segment_start = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = css[i + 2..]
                    .find("*/")
                    .map(|o| i + 2 + o + 2)
                    .unwrap_or(bytes.len());
                i = end;
            }
            b'"' | b'\'' => {
                i = skip_string(css, i);
            }
            b'{' => {
                let prelude = &css[segment_start..i];
                let trimmed = prelude.trim_start();
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("@page")
                    && lower
                        .as_bytes()
                        .get(5)
                        .is_none_or(|b| b.is_ascii_whitespace() || *b == b':')
                {
                    let (inner, after) = take_block(css, i);
                    let generated = rewrite_page_block(inner);
                    // Preserve indentation/newlines before the rule.
                    let leading = prelude.strip_suffix(trimmed).unwrap_or_default();
                    out.push_str(leading);
                    out.push_str(&generated);
                    i = after;
                    segment_start = i;
                    continue;
                }
                out.push_str(prelude);
                out.push('{');
                let (inner, after) = take_block(css, i);
                let mut inner_out = String::new();
                let _ = rewrite_block(inner, &mut inner_out);
                out.push_str(&inner_out);
                out.push('}');
                i = after;
                segment_start = i;
            }
            b'}' => {
                // A stray close brace at top level: keep it and keep going.
                out.push('}');
                i += 1;
                segment_start = i;
            }
            b';' => {
                let segment = &css[segment_start..i];
                out.push_str(&rewrite_declaration_segment(segment));
                out.push(';');
                i += 1;
                segment_start = i;
            }
            _ => i += 1,
        }
    }
    if segment_start < css.len() {
        out.push_str(&rewrite_declaration_segment(&css[segment_start..]));
    }
    i
}

fn skip_string(css: &str, start: usize) -> usize {
    let bytes = css.as_bytes();
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn take_block(css: &str, open: usize) -> (&str, usize) {
    let bytes = css.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..]
                    .find("*/")
                    .map(|o| i + 2 + o + 2)
                    .unwrap_or(bytes.len());
            }
            b'"' | b'\'' => i = skip_string(css, i),
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (&css[open + 1..i], i + 1);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    (&css[open + 1..], bytes.len())
}

// shortcut: @page margins are approximated as a print body margin; upgrade when paged
// media (@page margins/size) can be passed to the print engine.
fn rewrite_page_block(inner: &str) -> String {
    let mut margins = Vec::new();
    let mut i = 0usize;
    let bytes = inner.as_bytes();
    let mut start = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'@' => {
                // Skip nested margin boxes such as @top-left { ... }.
                if let Some(open) = inner[i..].find('{').map(|o| i + o) {
                    let (_, after) = take_block(inner, open);
                    i = after;
                    start = after;
                } else {
                    i = bytes.len();
                }
            }
            b'{' => {
                let (_, after) = take_block(inner, i);
                i = after;
                start = after;
            }
            b'"' | b'\'' => i = skip_string(inner, i),
            b';' => {
                let declaration = inner[start..i].trim();
                if let Some((name, value)) = split_declaration(declaration)
                    && is_page_margin(name)
                {
                    margins.push((name.to_string(), rewrite_declaration_value(name, value)));
                }
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    let tail = inner[start..].trim();
    if let Some((name, value)) = split_declaration(tail)
        && is_page_margin(name)
    {
        margins.push((name.to_string(), rewrite_declaration_value(name, value)));
    }
    if margins.is_empty() {
        return String::new();
    }
    let mut out = String::from("@media print { body { ");
    for (name, value) in margins {
        let _ = write!(out, "{name}: {value}; ");
    }
    out.push_str("} }");
    out
}

fn is_page_margin(name: &str) -> bool {
    matches!(
        name,
        "margin" | "margin-top" | "margin-right" | "margin-bottom" | "margin-left"
    )
}

fn rewrite_declaration_segment(segment: &str) -> String {
    if segment.trim().is_empty() {
        return segment.to_string();
    }
    let Some((name, value)) = split_declaration(segment) else {
        return segment.to_string();
    };
    let lower = name.to_ascii_lowercase();
    let leading_len = segment.len() - segment.trim_start().len();
    let trailing_len = segment.len() - segment.trim_end().len();
    let leading = &segment[..leading_len];
    let _ = trailing_len;
    let rewritten = rewrite_declaration(&lower, value.trim());
    format!("{leading}{rewritten}")
}

fn split_declaration(segment: &str) -> Option<(&str, &str)> {
    let bytes = segment.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut paren = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'(' => paren += 1,
            None if b == b')' => paren = paren.saturating_sub(1),
            None if b == b':' && paren == 0 => {
                let name = segment[..i].trim();
                if name.starts_with('-')
                    || name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                {
                    return Some((name, &segment[i + 1..]));
                }
                return None;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn rewrite_declarations(declarations: &str) -> String {
    let mut out = String::with_capacity(declarations.len());
    let mut start = 0usize;
    let bytes = declarations.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_string(declarations, i),
            b';' => {
                out.push_str(&rewrite_declaration_segment(&declarations[start..i]));
                out.push(';');
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < declarations.len() {
        out.push_str(&rewrite_declaration_segment(&declarations[start..]));
    }
    out
}

/// Returns `name: value` for a single declaration.
fn rewrite_declaration(name: &str, value: &str) -> String {
    let rewritten_value = rewrite_declaration_value(name, value);
    match name {
        // Legacy 2009 flexbox -> modern flexbox.
        "display" => {
            let lower = rewritten_value.to_ascii_lowercase();
            match lower.as_str() {
                "-webkit-box" | "-moz-box" | "box" => return "display: flex".to_string(),
                "-webkit-inline-box" | "-moz-inline-box" | "inline-box" => {
                    return "display: inline-flex".to_string();
                }
                _ => {}
            }
        }
        "-webkit-box-flex" | "-moz-box-flex" | "box-flex" => {
            return format!("flex-grow: {}", rewrite_units(value));
        }
        "-webkit-box-orient" | "-moz-box-orient" | "box-orient" => {
            let direction = match value.to_ascii_lowercase().as_str() {
                "vertical" => "column",
                "horizontal" => "row",
                _ => return format!("flex-direction: {}", rewrite_units(value)),
            };
            return format!("flex-direction: {direction}");
        }
        "-webkit-box-direction" | "-moz-box-direction" | "box-direction" => {
            let direction = match value.to_ascii_lowercase().as_str() {
                "reverse" => "row-reverse",
                _ => "row",
            };
            return format!("flex-direction: {direction}");
        }
        "-webkit-box-pack" | "-moz-box-pack" | "box-pack" => {
            let lower = value.to_ascii_lowercase();
            let mapped = match lower.as_str() {
                "start" => "flex-start",
                "end" => "flex-end",
                "justify" => "space-between",
                other => other,
            };
            return format!("justify-content: {mapped}");
        }
        "-webkit-box-align" | "-moz-box-align" | "box-align" => {
            let lower = value.to_ascii_lowercase();
            let mapped = match lower.as_str() {
                "start" => "flex-start",
                "end" => "flex-end",
                other => other,
            };
            return format!("align-items: {mapped}");
        }
        "float" => match value.to_ascii_lowercase().as_str() {
            "inline-start" | "start" => return "float: left".to_string(),
            "inline-end" | "end" => return "float: right".to_string(),
            _ => {}
        },
        "clip" => {
            if let Some(polygon) = clip_to_polygon(value) {
                return format!("clip-path: {polygon}");
            }
        }
        _ => {}
    }
    let mapped_name = unprefix_property(name);
    format!("{mapped_name}: {rewritten_value}")
}

fn rewrite_declaration_value(name: &str, value: &str) -> String {
    if name == "clip" {
        return value.to_string();
    }
    rewrite_units(value)
}

/// Strips a vendor prefix when the unprefixed property has a real equivalent.
fn unprefix_property(name: &str) -> String {
    let Some(stripped) = name
        .strip_prefix("-webkit-")
        .or_else(|| name.strip_prefix("-moz-"))
        .or_else(|| name.strip_prefix("-ms-"))
        .or_else(|| name.strip_prefix("-o-"))
    else {
        return name.to_string();
    };
    // Vendor-only properties keep their name; Obscura ignores them either way, but
    // inventing an unprefixed name could collide with a real property.
    const RENAMED: &[&str] = &[
        "align-content",
        "align-items",
        "align-self",
        "animation",
        "animation-delay",
        "animation-direction",
        "animation-duration",
        "animation-fill-mode",
        "animation-iteration-count",
        "animation-name",
        "animation-timing-function",
        "appearance",
        "backface-visibility",
        "background-clip",
        "background-origin",
        "background-size",
        "border-radius",
        "border-bottom-left-radius",
        "border-bottom-right-radius",
        "border-top-left-radius",
        "border-top-right-radius",
        "box-shadow",
        "box-sizing",
        "column-count",
        "column-gap",
        "column-rule",
        "column-width",
        "columns",
        "filter",
        "flex",
        "flex-basis",
        "flex-direction",
        "flex-flow",
        "flex-grow",
        "flex-shrink",
        "flex-wrap",
        "hyphens",
        "justify-content",
        "order",
        "perspective",
        "perspective-origin",
        "text-size-adjust",
        "transform",
        "transform-origin",
        "transform-style",
        "transition",
        "transition-delay",
        "transition-duration",
        "transition-property",
        "transition-timing-function",
        "user-select",
    ];
    if RENAMED.contains(&stripped) {
        stripped.to_string()
    } else if stripped == "opacity" {
        "opacity".to_string()
    } else {
        name.to_string()
    }
}

fn clip_to_polygon(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("none") {
        return Some("none".to_string());
    }
    let inner = trimmed
        .strip_prefix("rect(")
        .or_else(|| trimmed.strip_prefix("RECT("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return None;
    }
    let edge = |raw: &str, auto_value: &str, axis: &str| -> String {
        if raw.eq_ignore_ascii_case("auto") {
            auto_value.to_string()
        } else if raw.eq_ignore_ascii_case("thin") || raw.eq_ignore_ascii_case("medium") {
            "0px".to_string()
        } else {
            let _ = axis;
            rewrite_units(raw)
        }
    };
    let top = edge(parts[0], "0px", "top");
    let right = edge(parts[1], "100%", "right");
    let bottom = edge(parts[2], "100%", "bottom");
    let left = edge(parts[3], "0px", "left");
    Some(format!(
        "polygon({left} {top}, {right} {top}, {right} {bottom}, {left} {bottom})"
    ))
}

/// Rewrites absolute physical lengths to CSS pixels, and dynamic/small/large viewport
/// units to their static equivalents.
fn rewrite_units(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = skip_string(value, i);
            out.push_str(&value[i..end]);
            i = end;
            continue;
        }
        if value[i..].len() >= 4
            && value[i..i + 4].eq_ignore_ascii_case("url(")
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let mut end = i + 4;
            let mut paren = 1usize;
            let mut quote: Option<u8> = None;
            while end < bytes.len() && paren > 0 {
                let b = bytes[end];
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'(' => paren += 1,
                    None if b == b')' => paren -= 1,
                    _ => {}
                }
                end += 1;
            }
            out.push_str(&value[i..end]);
            i = end;
            continue;
        }
        if bytes[i].is_ascii_digit()
            || (bytes[i] == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let number_end = i;
            let unit_start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let unit = &value[unit_start..i];
            let number = &value[start..number_end];
            let lower = unit.to_ascii_lowercase();
            let rewritten_unit = match lower.as_str() {
                "dvw" | "svw" | "lvw" | "dvi" | "svi" | "lvi" => "vw",
                "dvh" | "svh" | "lvh" | "dvb" | "svb" | "lvb" => "vh",
                "dvmin" | "svmin" | "lvmin" => "vmin",
                "dvmax" | "svmax" | "lvmax" => "vmax",
                _ => "",
            };
            if !rewritten_unit.is_empty() {
                out.push_str(number);
                out.push_str(rewritten_unit);
                continue;
            }
            let pixels = match lower.as_str() {
                "in" => number.parse::<f64>().ok().map(|n| n * 96.0),
                "cm" => number.parse::<f64>().ok().map(|n| n * 96.0 / 2.54),
                "mm" => number.parse::<f64>().ok().map(|n| n * 96.0 / 25.4),
                "q" => number.parse::<f64>().ok().map(|n| n * 96.0 / 101.6),
                "pc" => number.parse::<f64>().ok().map(|n| n * 16.0),
                _ => None,
            };
            if let Some(px) = pixels {
                out.push_str(&format_number(px));
                out.push_str("px");
            } else {
                out.push_str(number);
                out.push_str(unit);
            }
            continue;
        }
        let ch = value[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn format_number(value: f64) -> String {
    let mut s = format!("{value:.4}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_flex_and_float_are_rewritten() {
        let css = ".row{display:-webkit-box;-webkit-box-orient:vertical;-webkit-box-flex:1}\
                   .left{float:inline-start}";
        let out = rewrite_css(css);
        assert!(out.contains("display: flex"), "{out}");
        assert!(out.contains("flex-direction: column"), "{out}");
        assert!(out.contains("flex-grow: 1"), "{out}");
        assert!(out.contains("float: left"), "{out}");
    }

    #[test]
    fn vendor_prefixes_are_removed_when_an_equivalent_exists() {
        let out = rewrite_css(
            "div{-webkit-transform:translateX(2px);-webkit-border-radius:4px;-webkit-font-smoothing:antialiased}",
        );
        assert!(out.contains("transform: translateX(2px)"), "{out}");
        assert!(out.contains("border-radius: 4px"), "{out}");
        // Vendor-only properties are not invented.
        assert!(out.contains("-webkit-font-smoothing: antialiased"), "{out}");
    }

    #[test]
    fn exotic_units_become_pixels_or_static_viewport_units() {
        let out = rewrite_css(
            ".a{width:1in;height:2.54cm;margin:10mm;padding:4q;border-width:1pc;max-width:50svh;font-size:10dvw}",
        );
        assert!(out.contains("width: 96px"), "{out}");
        assert!(out.contains("height: 96px"), "{out}");
        assert!(out.contains("margin: 37.7953px"), "{out}");
        assert!(out.contains("padding: 3.7795px"), "{out}");
        assert!(out.contains("border-width: 16px"), "{out}");
        assert!(out.contains("max-width: 50vh"), "{out}");
        assert!(out.contains("font-size: 10vw"), "{out}");
    }

    #[test]
    fn partial_page_margins_are_applied_for_print() {
        let out = rewrite_css("@page { size: A4; margin: 10mm; @top-center { content: 'x' } }");
        assert!(
            out.contains("@media print { body { margin: 37.7953px;")
                || out.contains("@media print { body { margin:  37.7953px;"),
            "{out}"
        );
        assert!(!out.contains("@page"), "{out}");
        assert!(!out.contains("content"), "{out}");
    }

    #[test]
    fn clip_rect_becomes_a_polygon_and_auto_edges_use_the_box() {
        let out = rewrite_css(
            ".clipped{position:absolute;clip:rect(1px,10px,5px,2px)}.auto{clip:rect(auto,auto,auto,auto)}",
        );
        assert!(
            out.contains("clip-path: polygon(2px 1px, 10px 1px, 10px 5px, 2px 5px)"),
            "{out}"
        );
        assert!(
            out.contains("clip-path: polygon(0px 0px, 100% 0px, 100% 100%, 0px 100%)"),
            "{out}"
        );
    }

    #[test]
    fn html_style_blocks_and_attributes_are_rewritten_but_scripts_are_untouched() {
        let html = r#"<style>.a{width:1in}</style><div style="margin: 1cm; -webkit-transform: none"></div><script>let x = "1in";</script>"#;
        let out = rewrite_html(html);
        assert!(out.contains(".a{width: 96px}"), "{out}");
        assert!(out.contains("margin: 37.7953px; transform: none"), "{out}");
        assert!(out.contains(r#"let x = "1in";"#), "{out}");
    }
}
