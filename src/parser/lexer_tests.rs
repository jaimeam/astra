use super::*;
use std::path::PathBuf;

fn lex(source: &str) -> Vec<TokenKind> {
    let source_file = SourceFile::new(PathBuf::from("test.astra"), source.to_string());
    let mut lexer = Lexer::new(&source_file);
    let mut tokens = Vec::new();

    loop {
        let token = lexer.next_token();
        if token.kind == TokenKind::Eof {
            break;
        }
        tokens.push(token.kind);
    }

    tokens
}

#[test]
fn test_keywords() {
    assert_eq!(
        lex("fn let if else match"),
        vec![
            TokenKind::Fn,
            TokenKind::Let,
            TokenKind::If,
            TokenKind::Else,
            TokenKind::Match,
        ]
    );
}

#[test]
fn test_literals() {
    assert_eq!(
        lex("42 true false"),
        vec![TokenKind::IntLit(42), TokenKind::True, TokenKind::False,]
    );
}

#[test]
fn test_identifiers() {
    assert_eq!(
        lex("foo bar_baz _underscore"),
        vec![
            TokenKind::Ident("foo".to_string()),
            TokenKind::Ident("bar_baz".to_string()),
            TokenKind::Ident("_underscore".to_string()),
        ]
    );
}

#[test]
fn test_operators() {
    assert_eq!(
        lex("+ - * / == != < > <= >="),
        vec![
            TokenKind::Plus,
            TokenKind::Minus,
            TokenKind::Star,
            TokenKind::Slash,
            TokenKind::EqEq,
            TokenKind::BangEq,
            TokenKind::Lt,
            TokenKind::Gt,
            TokenKind::LtEq,
            TokenKind::GtEq,
        ]
    );
}

#[test]
fn test_punctuation() {
    assert_eq!(
        lex("( ) { } [ ] , : = -> => |"),
        vec![
            TokenKind::LParen,
            TokenKind::RParen,
            TokenKind::LBrace,
            TokenKind::RBrace,
            TokenKind::LBracket,
            TokenKind::RBracket,
            TokenKind::Comma,
            TokenKind::Colon,
            TokenKind::Eq,
            TokenKind::Arrow,
            TokenKind::FatArrow,
            TokenKind::Pipe,
        ]
    );
}

#[test]
fn test_range_tokens() {
    assert_eq!(
        lex("0..10"),
        vec![
            TokenKind::IntLit(0),
            TokenKind::DotDot,
            TokenKind::IntLit(10)
        ]
    );
    assert_eq!(
        lex("0..=10"),
        vec![
            TokenKind::IntLit(0),
            TokenKind::DotDotEq,
            TokenKind::IntLit(10)
        ]
    );
    // Dot should still work for field access
    assert_eq!(
        lex("x.y"),
        vec![
            TokenKind::Ident("x".to_string()),
            TokenKind::Dot,
            TokenKind::Ident("y".to_string()),
        ]
    );
}

#[test]
fn test_string_literal_inside_interpolation_is_one_token() {
    assert_eq!(
        lex(r#""${f("x")}" "a ${g("}", "\"")} b""#),
        vec![
            TokenKind::TextLit(r#"${f("x")}"#.to_string()),
            TokenKind::TextLit(r#"a ${g("}", "\"")} b"#.to_string()),
        ]
    );
}

#[test]
fn test_malformed_interpolation_falls_back_to_first_quote() {
    // Unbalanced `${` keeps the old token boundary so the parser can report
    // "Unclosed string interpolation" instead of a lexer error.
    assert_eq!(
        lex(r#""${" x"#),
        vec![
            TokenKind::TextLit("${".to_string()),
            TokenKind::Ident("x".to_string())
        ]
    );
}

#[test]
fn test_escaped_dollar_does_not_open_interpolation() {
    // `\${` is literal text: the `"` after it closes the literal, so the
    // `+ x +` between the two literals is code, not part of a `${...}`.
    assert_eq!(
        lex(r#""\${" + x + "}""#),
        vec![
            TokenKind::TextLit(r"\${".to_string()),
            TokenKind::Plus,
            TokenKind::Ident("x".to_string()),
            TokenKind::Plus,
            TokenKind::TextLit("}".to_string()),
        ]
    );
    assert_eq!(find_interp_start(r"\${x} ${y}"), Some(6));
    assert_eq!(find_interp_start(r"\\${x}"), Some(2));
    assert_eq!(find_interp_start(r"\${x}"), None);
}
