//! A small lexer-level highlighter for C-family sources and for CodeLLDB's disassembly listings.
// shortcut: no real grammar, so raw/multi-line strings and nested block comments are coloured
// approximately; switch to tree-sitter if exact highlighting ever matters.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme;

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop",
    "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
    "while",
];
const C: &[&str] = &[
    "alignas",
    "alignof",
    "auto",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "constexpr",
    "const_cast",
    "continue",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "dynamic_cast",
    "else",
    "enum",
    "explicit",
    "extern",
    "false",
    "final",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "nullptr",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "register",
    "reinterpret_cast",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "static_cast",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];
const ZIG: &[&str] = &[
    "align",
    "and",
    "anytype",
    "break",
    "catch",
    "comptime",
    "const",
    "continue",
    "defer",
    "else",
    "enum",
    "errdefer",
    "error",
    "export",
    "extern",
    "false",
    "fn",
    "for",
    "if",
    "inline",
    "null",
    "or",
    "orelse",
    "packed",
    "pub",
    "return",
    "struct",
    "switch",
    "test",
    "true",
    "try",
    "undefined",
    "union",
    "unreachable",
    "usingnamespace",
    "var",
    "void",
    "while",
];
const SWIFT: &[&str] = &[
    "as",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "enum",
    "extension",
    "false",
    "for",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "init",
    "inout",
    "is",
    "let",
    "nil",
    "private",
    "protocol",
    "public",
    "repeat",
    "return",
    "self",
    "static",
    "struct",
    "switch",
    "throw",
    "throws",
    "true",
    "try",
    "var",
    "where",
    "while",
];

/// `key` is a file path, or `asm:<n>` for a disassembly listing.
pub fn highlight(text: &str, key: &str) -> Vec<Line<'static>> {
    if key.starts_with("asm:") {
        return text.lines().map(asm_line).collect();
    }
    let keywords = match key.rsplit('.').next() {
        Some("rs") => RUST,
        Some("zig") => ZIG,
        Some("swift") => SWIFT,
        _ => C,
    };
    let mut in_comment = false;
    text.lines().map(|l| code_line(&l.replace('\t', "    "), keywords, &mut in_comment)).collect()
}

fn code_line(src: &str, keywords: &[&str], in_comment: &mut bool) -> Line<'static> {
    let c: Vec<char> = src.chars().collect();
    let n = c.len();
    let emphasis = if theme::bold_code() { Modifier::BOLD } else { Modifier::empty() };
    let punct = Style::new().fg(theme::punct());
    let comment = Style::new().fg(theme::comment()).add_modifier(Modifier::ITALIC);
    let string = Style::new().fg(theme::green());
    let mut spans = Vec::new();
    let mut i = 0;
    while i < n {
        let start = i;
        let next = c.get(i + 1).copied();
        let style = if *in_comment {
            while i < n && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            if i < n {
                i += 2;
                *in_comment = false;
            }
            comment
        } else if c[i] == '/' && next == Some('/') {
            i = n;
            comment
        } else if c[i] == '/' && next == Some('*') {
            i += 2;
            *in_comment = true;
            comment
        } else if c[i] == '"' {
            i += 1;
            while i < n && c[i] != '"' {
                i += if c[i] == '\\' { 2 } else { 1 };
            }
            i = (i + 1).min(n);
            string
        } else if c[i] == '\'' {
            // 'x' and '\n' are character literals; anything else is a Rust lifetime or label.
            let close = if next == Some('\\') {
                c[i + 2..].iter().position(|&x| x == '\'').map(|p| i + 2 + p)
            } else {
                Some(i + 2).filter(|&e| c.get(e) == Some(&'\''))
            };
            i = close.map_or(i + 1, |e| e + 1);
            if close.is_some() { string } else { punct }
        } else if c[i].is_ascii_digit() {
            while i < n && (c[i].is_alphanumeric() || c[i] == '.' || c[i] == '_') {
                i += 1;
            }
            Style::new().fg(theme::number())
        } else if c[i].is_alphabetic() || c[i] == '_' {
            while i < n && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            let word: String = c[start..i].iter().collect();
            if keywords.contains(&word.as_str()) {
                Style::new().fg(theme::keyword())
            } else if c.get(i) == Some(&'!') && c.get(i + 1) != Some(&'=') {
                Style::new().fg(theme::preproc())
            } else if c.get(i) == Some(&'(') {
                Style::new().fg(theme::func()).add_modifier(emphasis)
            } else if word.len() > 1 && c[start].is_uppercase() && !word.contains(char::is_lowercase) {
                // ALL_CAPS
                Style::new().fg(theme::constant()).add_modifier(emphasis)
            } else if c[start].is_uppercase() {
                Style::new().fg(theme::ty())
            } else {
                Style::new().fg(theme::ident())
            }
        } else if c[i] == '#' {
            // preprocessor directive or attribute
            i += 1;
            while i < n && (c[i].is_alphabetic() || c[i] == '!' || c[i] == '[') {
                i += 1;
            }
            Style::new().fg(theme::preproc())
        } else {
            i += 1;
            while i < n && !(c[i].is_alphanumeric() || "_\"'#/".contains(c[i])) {
                i += 1;
            }
            punct
        };
        i = i.min(n);
        spans.push(Span::styled(c[start..i].iter().collect::<String>(), style));
    }
    Line::from(spans)
}

/// A line of disassembly: `100000500: FF 43 02 D1          sub    sp, sp, #0x90` from CodeLLDB,
/// `0x100000500: sub    sp, sp, #0x90` from lldb-dap, or a `; comment`.
fn asm_line(l: &str) -> Line<'static> {
    let dim = Style::new().fg(theme::dim());
    let Some((addr, rest)) = l.split_once(": ").filter(|_| !l.starts_with(';')) else {
        return Line::styled(l.to_string(), dim.add_modifier(Modifier::ITALIC));
    };
    // Instruction bytes, where the listing has them, are pairs of upper-case hex digits; no mnemonic looks like that.
    let is_byte = |t: &str| t.len() == 2 && t.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b));
    let bytes: usize = rest.split_inclusive(' ').take_while(|t| is_byte(t.trim_end())).map(str::len).sum();
    let (bytes, code) = rest.split_at(bytes);
    let (gap, code) = code.split_at(code.len() - code.trim_start().len());
    let (mnemonic, operands) = code.split_at(code.find(' ').unwrap_or(code.len()));
    Line::from(vec![
        Span::styled(format!("{addr}: "), dim),
        Span::styled(format!("{bytes}{gap}"), Style::new().fg(theme::border())),
        Span::styled(mnemonic.to_string(), Style::new().fg(theme::keyword())),
        Span::raw(operands.to_string()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(line: &Line, text: &str) -> Style {
        line.spans.iter().find(|s| s.content == text).unwrap_or_else(|| panic!("no span {text:?} in {line:?}")).style
    }

    #[test]
    fn lexes_code() {
        let src = "fn main() { let s = \"a // b\"; /* start\n still */ let c = 'x'; // done\nlet r: &'a Vec<u8> = MAX_LEN + 10;\n#[derive(Debug)] println!(\"{}\", x != y);";
        let lines = highlight(src, "x.rs");
        let comment = Style::new().fg(theme::comment()).add_modifier(Modifier::ITALIC);
        let colour = |c| Style::new().fg(c);
        assert_eq!(styled(&lines[0], "fn"), colour(theme::keyword()));
        assert_eq!(styled(&lines[0], "main"), colour(theme::func()));
        assert_eq!(styled(&lines[0], "s"), colour(theme::ident()));
        assert_eq!(styled(&lines[0], "\"a // b\""), colour(theme::green()));
        assert_eq!(styled(&lines[0], "/*"), comment);
        assert_eq!(styled(&lines[1], " still */"), comment);
        assert_eq!(styled(&lines[1], "'x'"), colour(theme::green()));
        assert_eq!(styled(&lines[1], "// done"), comment);
        // A lifetime is not the start of a character literal.
        assert_eq!(styled(&lines[2], "a"), colour(theme::ident()));
        assert_eq!(styled(&lines[2], ": &"), colour(theme::punct()));
        assert_eq!(styled(&lines[2], "Vec"), colour(theme::ty()));
        assert_eq!(styled(&lines[2], "MAX_LEN"), colour(theme::constant()));
        assert_eq!(styled(&lines[2], "10"), colour(theme::number()));
        // Attributes and macros; `x != y` is a comparison, not a macro called x.
        assert_eq!(styled(&lines[3], "#[derive"), colour(theme::preproc()));
        assert_eq!(styled(&lines[3], "println"), colour(theme::preproc()));
        assert_eq!(styled(&lines[3], "x"), colour(theme::ident()));
        // every character survives, in order
        assert_eq!(lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n"), src);
    }

    #[test]
    fn picks_keywords_by_language() {
        let keyword = Style::new().fg(theme::keyword());
        // `fn` is a keyword in Rust and Zig, `func` in Swift, neither in C; `typedef` only in C.
        for (file, word, expected) in [
            ("a.rs", "fn", true),
            ("a.zig", "fn", true),
            ("a.swift", "func", true),
            ("a.c", "fn", false),
            ("a.cpp", "typedef", true),
            ("a.rs", "typedef", false),
            ("noext", "int", true),
        ] {
            let line = &highlight(&format!("{word} x"), file)[0];
            assert_eq!(styled(line, word) == keyword, expected, "{word} in {file}");
        }
        // Tabs become spaces, so columns line up whatever the terminal's tab stops.
        assert_eq!(highlight("\tint x;", "a.c")[0].to_string(), "    int x;");
        assert!(highlight("", "a.c").is_empty());
    }

    #[test]
    fn lexes_disassembly() {
        let lines = highlight("; Symbol: main\n100000500: FF 43 02 D1                   sub    sp, sp, #0x90", "asm:1");
        assert_eq!(styled(&lines[1], "sub"), Style::new().fg(theme::keyword()));
        assert_eq!(lines[1].to_string(), "100000500: FF 43 02 D1                   sub    sp, sp, #0x90");
    }

    #[test]
    fn lexes_disassembly_without_instruction_bytes() {
        // lldb-dap's listing has none; a two-letter mnemonic is not mistaken for one.
        let lines = highlight("0x100000500: sub    sp, sp, #0x90\n0x100000504: bl     0x100000600\n0x100000508: ret", "asm:2");
        let keyword = Style::new().fg(theme::keyword());
        assert_eq!((styled(&lines[0], "sub"), styled(&lines[1], "bl"), styled(&lines[2], "ret")), (keyword, keyword, keyword));
        assert_eq!(lines[0].to_string(), "0x100000500: sub    sp, sp, #0x90");
    }
}
