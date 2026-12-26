//! The files around databases that are not queries: CSV and TSV data, JSON, YAML and
//! Markdown.

use std::ops::Range;

use daedalus_ui::platform::ext::{FileIcon, Language};
use daedalus_ui::platform::syntax::Token;

macro_rules! icon {
    ($name:literal) => {
        Some(FileIcon {
            key: $name,
            light: include_bytes!(concat!("../assets/icons/", $name, ".svg")),
            dark: include_bytes!(concat!("../assets/icons/", $name, "_dark.svg")),
        })
    };
}

/// Each field of a CSV or TSV line in turn coloured, so columns are told apart; quoted
/// fields as strings.
pub fn csv_lexer(line: &str) -> Vec<(Range<usize>, Token)> {
    let tab = line.contains('\t') && !line.contains(',');
    let sep = if tab { b'\t' } else { b',' };
    let b = line.as_bytes();
    let (mut out, mut i, mut n) = (Vec::new(), 0, 0usize);
    while i <= b.len() {
        let start = i;
        if b.get(i) == Some(&b'"') {
            i += 1;
            while i < b.len() {
                if b[i] == b'"' && b.get(i + 1) == Some(&b'"') {
                    i += 2;
                } else if b[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
        }
        while i < b.len() && b[i] != sep {
            i += 1;
        }
        if i > start {
            let quoted = b[start] == b'"';
            let t = match (quoted, n % 3) {
                (true, _) => Token::String,
                (_, 0) => Token::Text,
                (_, 1) => Token::Property,
                _ => Token::Constant,
            };
            out.push((start..i, t));
        }
        if i < b.len() {
            out.push((i..i + 1, Token::Punctuation));
        }
        i += 1;
        n += 1;
    }
    out
}

pub fn all() -> Vec<Language> {
    vec![
        Language {
            id: "csv",
            name: "CSV",
            extensions: &["csv", "tsv"],
            lexer: Some(csv_lexer),
            icon: icon!("table"),
            ..Language::default()
        },
        Language {
            id: "json",
            name: "JSON",
            extensions: &["json", "jsonc"],
            grammar: Some(tree_sitter_json::LANGUAGE.into()),
            highlights: r"(string) @string (number) @number (escape_sequence) @string.escape (comment) @comment
[(true) (false) (null)] @keyword (pair key: (string) @property)"
                .into(),
            outline: "(pair key: (string (string_content) @name)) @field".into(),
            folds: &["object", "array"],
            line_comment: Some("//"),
            pairs: &[('[', ']'), ('{', '}'), ('"', '"')],
            indent: 2,
            icon: icon!("json"),
            ..Language::default()
        },
        Language {
            id: "markdown",
            name: "Markdown",
            extensions: &["md", "markdown"],
            grammar: Some(tree_sitter_md::LANGUAGE.into()),
            highlights: tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into(),
            injections: tree_sitter_md::INJECTION_QUERY_BLOCK.into(),
            outline: "(section (atx_heading (inline) @name)) @heading".into(),
            folds: &["section", "fenced_code_block"],
            block_comment: Some(("<!--", "-->")),
            pairs: &[('(', ')'), ('[', ']'), ('`', '`')],
            indent: 2,
            icon: icon!("markdown"),
            ..Language::default()
        },
        Language {
            id: "markdown_inline",
            name: "Markdown text",
            grammar: Some(tree_sitter_md::INLINE_LANGUAGE.into()),
            highlights: tree_sitter_md::HIGHLIGHT_QUERY_INLINE.into(),
            embedded: true,
            ..Language::default()
        },
        Language {
            id: "yaml",
            name: "YAML",
            extensions: &["yml", "yaml"],
            grammar: Some(tree_sitter_yaml::LANGUAGE.into()),
            highlights: tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
            outline: "(block_mapping_pair key: (_) @name) @field".into(),
            folds: &["block_mapping_pair", "block_sequence_item"],
            line_comment: Some("#"),
            indent: 2,
            icon: icon!("yaml"),
            ..Language::default()
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_fields_take_turns() {
        let t = csv_lexer(r#"a,"b,""c""",3"#);
        assert_eq!(t[0], (0..1, Token::Text));
        assert_eq!(t[2], (2..11, Token::String));
        assert_eq!(t[4], (12..13, Token::Constant));
        let tabs = csv_lexer("a\tb");
        assert_eq!(tabs[1], (1..2, Token::Punctuation));
    }
}
