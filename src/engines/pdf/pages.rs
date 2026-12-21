//! Gotenberg-compatible page selection grammar.
//!
//! Public contract (`docs/02`): `all`, a page (`3`), a closed range (`2-5`), a range open to
//! the end (`3-`) or from the start (`-3`), `odd`, `even`, `last`, `!` exclusions, and a JSON
//! list such as `[1, "2-5"]`. Pages count from 1.

use serde_json::Value;

/// Typed failure of the `pages` field. `code()` returns the Gotenberg identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    Syntax(String),
    ExceedsPageCount { page: u32, count: u32 },
}

impl PageError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Syntax(_) => "nativePagesSyntaxError",
            Self::ExceedsPageCount { .. } => "exceedsPageCount",
        }
    }
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(message) => write!(f, "{}: {message}", self.code()),
            Self::ExceedsPageCount { page, count } => write!(
                f,
                "{}: page {page} is past the end of the {count}-page document",
                self.code()
            ),
        }
    }
}

/// Resolves `spec` against a document of `page_count` pages.
pub fn parse(spec: &str, page_count: u32) -> Result<Vec<u32>, PageError> {
    if page_count == 0 {
        return Err(PageError::ExceedsPageCount { page: 1, count: 0 });
    }
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(PageError::Syntax("empty page selection".into()));
    }
    if spec.eq_ignore_ascii_case("all") {
        return Ok((1..=page_count).collect());
    }

    let raw = if spec.starts_with('[') {
        json_parts(spec)?
    } else {
        comma_parts(spec)
    };

    let mut included: Option<Vec<u32>> = None;
    let mut excluded = Vec::new();

    for token in raw {
        let token = token.trim();
        if token.is_empty() {
            return Err(PageError::Syntax("empty part in page selection".into()));
        }
        if token.eq_ignore_ascii_case("all") {
            return Err(PageError::Syntax("'all' must be used on its own".into()));
        }
        let (exclude, part) = match token.strip_prefix('!') {
            Some(rest) => (true, rest.trim()),
            None => (false, token),
        };
        if part.is_empty() {
            return Err(PageError::Syntax(
                "'!' must precede a page selection".into(),
            ));
        }
        let pages = expand_part(part, page_count)?;
        if exclude {
            excluded.extend(pages);
        } else {
            match &mut included {
                Some(list) => list.extend(pages),
                None => included = Some(pages),
            }
        }
    }

    let mut selected = included.unwrap_or_else(|| (1..=page_count).collect());
    selected.retain(|page| !excluded.contains(page));
    if selected.is_empty() {
        return Err(PageError::Syntax("the selection leaves no page".into()));
    }
    Ok(selected)
}

fn json_parts(spec: &str) -> Result<Vec<String>, PageError> {
    let value: Value = serde_json::from_str(spec)
        .map_err(|e| PageError::Syntax(format!("invalid JSON page list ({e})")))?;
    let Value::Array(items) = value else {
        return Err(PageError::Syntax(
            "a JSON page selection must be an array".into(),
        ));
    };
    let mut parts = Vec::new();
    for item in items {
        match item {
            Value::Number(number) => {
                let Some(n) = number.as_u64() else {
                    return Err(PageError::Syntax("pages must be positive integers".into()));
                };
                parts.push(n.to_string());
            }
            Value::String(text) => parts.extend(comma_parts(&text)),
            _ => {
                return Err(PageError::Syntax(
                    "a JSON page list holds integers or strings".into(),
                ));
            }
        }
    }
    Ok(parts)
}

fn comma_parts(spec: &str) -> Vec<String> {
    spec.split(',').map(str::trim).map(str::to_string).collect()
}

fn expand_part(part: &str, page_count: u32) -> Result<Vec<u32>, PageError> {
    if part.eq_ignore_ascii_case("odd") {
        return Ok((1..=page_count).filter(|n| n % 2 == 1).collect());
    }
    if part.eq_ignore_ascii_case("even") {
        return Ok((1..=page_count).filter(|n| n % 2 == 0).collect());
    }
    if part.eq_ignore_ascii_case("last") {
        return Ok(vec![page_count]);
    }

    if let Some((left, right)) = part.split_once('-') {
        let left = left.trim();
        let right = right.trim();
        if left.is_empty() && right.is_empty() {
            return Err(PageError::Syntax(format!("invalid range '{part}'")));
        }
        if right.is_empty() {
            let start = parse_page(left, part)?;
            check_page(start, page_count)?;
            return Ok((start..=page_count).collect());
        }
        if left.is_empty() {
            let end = parse_page(right, part)?;
            check_page(end, page_count)?;
            return Ok((1..=end).collect());
        }
        let start = parse_page(left, part)?;
        let end = parse_page(right, part)?;
        check_page(start, page_count)?;
        check_page(end, page_count)?;
        if start > end {
            return Err(PageError::Syntax(format!(
                "range '{part}' starts after it ends"
            )));
        }
        return Ok((start..=end).collect());
    }

    let page = parse_page(part, part)?;
    check_page(page, page_count)?;
    Ok(vec![page])
}

fn parse_page(text: &str, original: &str) -> Result<u32, PageError> {
    let page: u32 = text
        .parse()
        .map_err(|_| PageError::Syntax(format!("invalid page selection '{original}'")))?;
    if page == 0 {
        return Err(PageError::Syntax(format!(
            "pages start at 1, got '{original}'"
        )));
    }
    Ok(page)
}

fn check_page(page: u32, page_count: u32) -> Result<(), PageError> {
    if page > page_count {
        return Err(PageError::ExceedsPageCount {
            page,
            count: page_count,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(spec: &str, pages: u32) -> Vec<u32> {
        parse(spec, pages).unwrap_or_else(|e| panic!("{spec} on {pages} failed: {e}"))
    }

    #[test]
    fn single_pages_and_ranges() {
        assert_eq!(ok("3", 5), vec![3]);
        assert_eq!(ok("2-5", 5), vec![2, 3, 4, 5]);
        assert_eq!(ok("3-", 5), vec![3, 4, 5]);
        assert_eq!(ok("-3", 5), vec![1, 2, 3]);
        assert_eq!(ok("last", 5), vec![5]);
        assert_eq!(ok("all", 5), vec![1, 2, 3, 4, 5]);
        assert_eq!(ok("odd", 6), vec![1, 3, 5]);
        assert_eq!(ok("even", 6), vec![2, 4, 6]);
    }

    #[test]
    fn order_is_preserved_and_exclusions_drop_pages() {
        assert_eq!(ok("3,1,2", 5), vec![3, 1, 2]);
        assert_eq!(ok("!1", 4), vec![2, 3, 4]);
        assert_eq!(ok("odd,!1", 7), vec![3, 5, 7]);
        assert_eq!(ok("!last", 4), vec![1, 2, 3]);
        assert_eq!(ok("!2,!4", 4), vec![1, 3]);
    }

    #[test]
    fn json_lists_accept_numbers_and_strings() {
        assert_eq!(ok(r#"[1,"2-5"]"#, 5), vec![1, 2, 3, 4, 5]);
        assert_eq!(ok(r#"["1-1", "odd"]"#, 5), vec![1, 1, 3, 5]);
        assert_eq!(ok(r#"[3, 1]"#, 3), vec![3, 1]);
    }

    #[test]
    fn out_of_bounds_and_empty_selections_are_typed_errors() {
        let err = parse("6", 5).unwrap_err();
        assert_eq!(err.code(), "exceedsPageCount");
        assert!(err.to_string().contains("exceedsPageCount"));
        assert_eq!(parse("2-6", 5).unwrap_err().code(), "exceedsPageCount");
        assert_eq!(parse("-6", 5).unwrap_err().code(), "exceedsPageCount");
        assert_eq!(
            parse("!1,!2,!3", 3).unwrap_err().code(),
            "nativePagesSyntaxError"
        );
        assert_eq!(
            parse("all,1", 3).unwrap_err().code(),
            "nativePagesSyntaxError"
        );
        assert_eq!(
            parse("abc", 3).unwrap_err().code(),
            "nativePagesSyntaxError"
        );
        assert_eq!(
            parse("[1,]", 3).unwrap_err().code(),
            "nativePagesSyntaxError"
        );
    }

    #[test]
    fn grammar_matches_on_at_least_a_thousand_cases() {
        let specs = [
            "1",
            "2",
            "3",
            "1-2",
            "1-3",
            "2-3",
            "3-",
            "-3",
            "odd",
            "even",
            "last",
            "all",
            "1,3",
            "3,1",
            "2-3,1",
            "odd,!1",
            "even,!last",
            "1-3,!2",
            "2,last",
            "1-1",
            "2-2",
            "3-3",
            "odd,last",
            r#"[1,"2-3"]"#,
            r#"["3","1"]"#,
        ];
        let mut cases = 0usize;
        for pages in 3..=42u32 {
            for spec in specs {
                let selected = parse(spec, pages)
                    .unwrap_or_else(|err| panic!("{spec} on {pages} failed: {err}"));
                assert!(!selected.is_empty(), "{spec} on {pages}");
                assert!(selected.iter().all(|p| *p >= 1 && *p <= pages));
                cases += 1;
            }
        }
        assert!(cases >= 1000, "only {cases} grammar cases");
    }
}
