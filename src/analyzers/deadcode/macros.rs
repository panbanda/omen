//! The names that the bodies of C and C++ macros use.
//!
//! The reader works on the text of the file. The grammar does not give a node
//! for each macro: a body that has a block comment before its end is a syntax
//! error for it.

use std::collections::BTreeSet;

use crate::core::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Name,
    /// White space, a comment, or a line end after a backslash.
    Blank,
    /// The end of a line that has no backslash before it.
    LineEnd,
    /// A number, a string, a character literal, or one other character.
    Other,
}

/// The tokens of C source, as far as the names need them.
struct Tokens<'a> {
    text: &'a str,
    at: usize,
    raw_strings: bool,
}

impl<'a> Tokens<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    /// The next token and its text.
    fn next(&mut self) -> Option<(Token, &'a str)> {
        let rest = self.rest();
        let first = rest.chars().next()?;
        let is_part = |c: char| c.is_alphanumeric() || c == '_';
        let (token, length) = if first == '\n' {
            (Token::LineEnd, 1)
        } else if first.is_whitespace() {
            (Token::Blank, first.len_utf8())
        } else if let Some(length) = continuation(rest) {
            (Token::Blank, length)
        } else if let Some(comment) = rest.strip_prefix("/*") {
            let length = comment.find("*/").map_or(rest.len(), |end| end + 4);
            (Token::Blank, length)
        } else if rest.starts_with("//") {
            (Token::Blank, logical_line(rest))
        } else if is_part(first) && !first.is_ascii_digit() {
            let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
            let is_raw = self.raw_strings
                && ["R", "LR", "uR", "UR", "u8R"].contains(&&rest[..end])
                && rest[end..].starts_with('"');
            match raw_string(&rest[end..]).filter(|_| is_raw) {
                Some(length) => (Token::Other, end + length),
                None => (Token::Name, end),
            }
        } else if first.is_ascii_digit() {
            (Token::Other, number(rest))
        } else if first == '"' || first == '\'' {
            (Token::Other, literal(rest, first))
        } else {
            (Token::Other, first.len_utf8())
        };
        self.at += length;
        Some((token, &rest[..length]))
    }
}

/// The length of a backslash with the line end after it, at the start of `text`.
fn continuation(text: &str) -> Option<usize> {
    ["\\\n", "\\\r\n"]
        .iter()
        .find(|end| text.starts_with(**end))
        .map(|end| end.len())
}

/// The length of the line at the start of `text`, without its line end. A
/// line with a backslash at its end continues on the next line.
fn logical_line(text: &str) -> usize {
    let mut from = 0;
    while let Some(end) = text[from..].find('\n').map(|end| from + end) {
        let line = &text[from..end];
        if !line.strip_suffix('\r').unwrap_or(line).ends_with('\\') {
            return end;
        }
        from = end + 1;
    }
    text.len()
}

/// The length of the number at the start of `text`. `0xab` and `10UL` have
/// letters that are not a name, and `10'000` has a digit separator.
fn number(text: &str) -> usize {
    let mut characters = text.char_indices().peekable();
    while let Some((at, c)) = characters.next() {
        let is_separator = c == '\''
            && characters
                .peek()
                .is_some_and(|(_, next)| next.is_ascii_alphanumeric());
        if !(c.is_alphanumeric() || c == '_' || c == '.' || is_separator) {
            return at;
        }
    }
    text.len()
}

/// The length of the string or the character literal at the start of `text`.
/// A literal without an end stops at the end of its line.
fn literal(text: &str, quote: char) -> usize {
    let mut at = 1;
    while let Some(c) = text[at..].chars().next() {
        if c == '\n' {
            return at;
        }
        if let Some(length) = continuation(&text[at..]) {
            at += length;
            continue;
        }
        at += c.len_utf8();
        if c == quote {
            return at;
        }
        if c == '\\' {
            let escaped = text[at..].chars().next().filter(|c| *c != '\n');
            at += escaped.map_or(0, char::len_utf8);
        }
    }
    text.len()
}

/// The length of a C++ raw string from its first quotation mark, as
/// `"x(text)x"` in `R"x(text)x"`.
fn raw_string(text: &str) -> Option<usize> {
    // A delimiter has a maximum of 16 characters.
    let open = text.bytes().take(18).position(|byte| byte == b'(')?;
    let delimiter = text.get(1..open)?;
    if delimiter.contains(['"', '\\', ')', '\n', ' ']) {
        return None;
    }
    let close = format!("){delimiter}\"");
    let end = text[open..].find(&close);
    Some(end.map_or(text.len(), |end| open + end + close.len()))
}

/// The names in the bodies of the macros of a file: the identifiers that are
/// not in a string or in a comment, and that are not parameters of the macro.
pub(super) fn names_in_macro_bodies(source: &[u8], language: Language) -> BTreeSet<String> {
    let text = String::from_utf8_lossy(source);
    let mut names = BTreeSet::new();
    if !matches!(language, Language::C | Language::Cpp) || !text.contains("define") {
        return names;
    }
    let mut tokens = Tokens {
        text: &text,
        at: 0,
        raw_strings: language == Language::Cpp,
    };
    let mut starts_line = true;
    while let Some((token, part)) = tokens.next() {
        match token {
            Token::Blank => {}
            Token::LineEnd => starts_line = true,
            _ if starts_line && part == "#" => {
                starts_line = false;
                names.extend(
                    names_of_directive(&mut tokens)
                        .into_iter()
                        .map(str::to_string),
                );
            }
            _ => starts_line = false,
        }
    }
    names
}

/// The next token of a directive that is not blank. The line end stays.
fn next_in_line<'a>(tokens: &mut Tokens<'a>) -> Option<(Token, &'a str)> {
    loop {
        let start = tokens.at;
        match tokens.next()? {
            (Token::Blank, _) => {}
            (Token::LineEnd, _) => {
                tokens.at = start;
                return None;
            }
            found => return Some(found),
        }
    }
}

/// The names in the body of the macro when the directive after `#` is a
/// `define`. The reader stops before the end of the line.
fn names_of_directive<'a>(tokens: &mut Tokens<'a>) -> BTreeSet<&'a str> {
    let mut names = BTreeSet::new();
    let start = tokens.at;
    if next_in_line(tokens) != Some((Token::Name, "define")) {
        // The body of a different directive has no macro. The caller reads it.
        tokens.at = start;
        return names;
    }
    if next_in_line(tokens).is_none() {
        return names;
    }
    let mut parameters: BTreeSet<&str> = BTreeSet::new();
    // Only a parenthesis directly after the name opens the parameters.
    if tokens.rest().starts_with('(') {
        while let Some((token, part)) = next_in_line(tokens) {
            if token == Token::Name {
                parameters.insert(part);
            }
            if part == ")" {
                break;
            }
        }
    }
    while let Some((token, part)) = next_in_line(tokens) {
        if token == Token::Name && !parameters.contains(part) {
            names.insert(part);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(source: &str) -> Vec<String> {
        names_in_macro_bodies(source.as_bytes(), Language::Cpp)
            .into_iter()
            .collect()
    }

    #[test]
    fn test_the_body_ends_at_the_end_of_the_logical_line() {
        assert_eq!(names("#define RUN(m) one(m)\ntwo();\n"), ["one"]);
        assert_eq!(
            names("#define RUN(m) one(m); \\\n  two(m)\nthree();\n"),
            ["one", "two"]
        );
        assert_eq!(
            names("#define RUN(m) one(m); \\\r\n  two(m)\r\nthree();\r\n"),
            ["one", "two"]
        );
        assert_eq!(names("#define RUN(m) one(m)"), ["one"]);
        assert_eq!(names("  #  define RUN one\n"), ["one"]);
        assert_eq!(names("#define RUN\none();\n"), [] as [&str; 0]);
        assert_eq!(names("#define RUN (one)\n"), ["one"]);
    }

    #[test]
    fn test_a_comment_does_not_end_the_body() {
        assert_eq!(
            names("#define RUN(m) one(m) /* no */; two(m)\n"),
            ["one", "two"]
        );
        // A block comment continues the directive on the next line.
        assert_eq!(
            names("#define RUN one /* no\n no */ two\nthree\n"),
            ["one", "two"]
        );
        assert_eq!(names("#define RUN one // no \\\n no\ntwo\n"), ["one"]);
        assert_eq!(names("/*\n#define RUN one\n*/\n#define GO two\n"), ["two"]);
        assert_eq!(names("/* a */ #define GO /* b */ two\n"), ["two"]);
        assert_eq!(names("const char *a = \"/*\";\n#define GO two\n"), ["two"]);
    }

    #[test]
    fn test_a_literal_has_no_names() {
        assert_eq!(
            names("#define RUN one(\"no \\\" no\"), two('a')\n"),
            ["one", "two"]
        );
        assert_eq!(
            names("#define RUN(m) log(#m); wait(10'000); one(m)\n"),
            ["log", "one", "wait"]
        );
        assert_eq!(
            names("#define RUN 0xFF'FFu + 1'000'000 + one('x')\n"),
            ["one"]
        );
        // An apostrophe in a text does not hide the next line.
        assert_eq!(names("#error can't\n#define RUN one\n"), ["one"]);
        assert_eq!(
            names("auto a = R\"x(\n#define NO no\n)x\";\n#define RUN one\n"),
            ["one"]
        );
    }

    #[test]
    fn test_a_hash_that_does_not_start_a_line_is_not_a_directive() {
        assert_eq!(names("a #define NO no\n"), [] as [&str; 0]);
        assert_eq!(
            names("#include <a.h>\n#undef define\n#define RUN one\n"),
            ["one"]
        );
    }

    #[test]
    fn test_other_languages_have_no_macros() {
        let source = b"#define RUN one\n";
        assert!(names_in_macro_bodies(source, Language::Ruby).is_empty());
        assert_eq!(names_in_macro_bodies(source, Language::C).len(), 1);
    }
}
