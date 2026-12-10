//! JSON parsing and stringifying for Astra values.

use super::error::RuntimeError;
use super::value::{format_value, sorted_map_from, Value};
use std::rc::Rc;

/// Parse a JSON string into an Astra Value
pub(super) fn json_parse_value(input: &str) -> Result<Value, RuntimeError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(RuntimeError::new("E4016", "Empty JSON input"));
    }
    let (val, rest) = json_parse_inner(trimmed, 0)?;
    let rest = rest.trim();
    if !rest.is_empty() {
        return Err(RuntimeError::new(
            "E4016",
            format!("Unexpected trailing content in JSON: {:?}", snippet(rest)),
        ));
    }
    Ok(val)
}

/// Maximum nesting of arrays and objects accepted by the parser. Deeper input
/// is rejected with an error instead of overflowing the native stack.
const MAX_JSON_DEPTH: usize = 128;

/// At most 40 characters of `s`, for error messages: never echo large or
/// sensitive payloads back in full.
fn snippet(s: &str) -> String {
    let mut out: String = s.chars().take(40).collect();
    if s.chars().nth(40).is_some() {
        out.push_str("...");
    }
    out
}

/// Stringify an Astra value to a JSON string
pub(super) fn json_stringify_value(value: &Value) -> String {
    match value {
        Value::Unit => "null".to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => {
            if f.is_infinite() || f.is_nan() {
                "null".to_string()
            } else {
                let s = f.to_string();
                // Ensure float representation
                if s.contains('.') || s.contains('e') || s.contains('E') {
                    s
                } else {
                    format!("{}.0", s)
                }
            }
        }
        Value::Bool(b) => b.to_string(),
        Value::Text(s) => json_quote(s),
        Value::None => "null".to_string(),
        Value::Some(inner) => json_stringify_value(inner),
        Value::Ok(inner) => json_stringify_value(inner),
        Value::Err(inner) => {
            // Represent as {"error": ...}
            format!("{{\"error\":{}}}", json_stringify_value(inner))
        }
        Value::Record(fields) => {
            let mut sorted_keys: Vec<&String> = fields.keys().collect();
            sorted_keys.sort();
            let parts: Vec<String> = sorted_keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        json_quote(k),
                        json_stringify_value(fields.get(*k).unwrap())
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::List(items) => {
            let parts: Vec<String> = items.iter().map(json_stringify_value).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Tuple(elements) => {
            let parts: Vec<String> = elements.iter().map(json_stringify_value).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Map(entries) => {
            let parts: Vec<String> = entries
                .iter()
                .map(|(k, v)| {
                    let key_str = match k {
                        Value::Text(s) => s.clone(),
                        _ => format_value(k),
                    };
                    format!("{}:{}", json_quote(&key_str), json_stringify_value(v))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Set(elements) => {
            let parts: Vec<String> = elements.iter().map(json_stringify_value).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Variant { name, data, .. } => {
            if let Some(d) = data {
                format!(
                    "{{\"variant\":\"{}\",\"data\":{}}}",
                    name,
                    json_stringify_value(d)
                )
            } else {
                format!("\"{}\"", name)
            }
        }
        Value::Closure { .. }
        | Value::VariantConstructor { .. }
        | Value::Future { .. }
        | Value::Effect(_) => "null".to_string(),
    }
}

/// The JSON kind of a value, matching how `json_stringify` writes it:
/// `null`, `bool`, `int`, `float`, `text`, `list` or `object`.
pub(super) fn json_kind_of(value: &Value) -> &'static str {
    match value {
        Value::Unit | Value::None => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(f) if f.is_finite() => "float",
        Value::Float(_) => "null",
        Value::Text(_) => "text",
        Value::Some(inner) | Value::Ok(inner) => json_kind_of(inner),
        Value::Err(_) | Value::Record(_) | Value::Map(_) => "object",
        Value::List(_) | Value::Tuple(_) | Value::Set(_) => "list",
        Value::Variant { data: Some(_), .. } => "object",
        Value::Variant { data: None, .. } => "text",
        Value::Closure { .. }
        | Value::VariantConstructor { .. }
        | Value::Future { .. }
        | Value::Effect(_) => "null",
    }
}

/// Quote and escape a text as a JSON string. Every control character below
/// U+0020 is escaped (`\n`, `\r`, `\t` short forms, the rest as `\u00XX`),
/// so the output is always valid JSON.
fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Recursive JSON parser — returns (Value, remaining_input)
fn json_parse_inner(input: &str, depth: usize) -> Result<(Value, &str), RuntimeError> {
    let input = input.trim_start();
    if input.is_empty() {
        return Err(RuntimeError::new("E4016", "Unexpected end of JSON"));
    }

    match input.as_bytes()[0] {
        b'"' => json_parse_string(input),
        b'{' | b'[' if depth >= MAX_JSON_DEPTH => Err(RuntimeError::new(
            "E4016",
            format!("JSON nesting deeper than {} levels", MAX_JSON_DEPTH),
        )),
        b'{' => json_parse_object(input, depth + 1),
        b'[' => json_parse_array(input, depth + 1),
        b't' | b'f' => json_parse_bool(input),
        b'n' => json_parse_null(input),
        b'-' | b'0'..=b'9' => json_parse_number(input),
        _ => Err(RuntimeError::new(
            "E4016",
            format!(
                "Unexpected character in JSON: '{}'",
                input.chars().next().unwrap_or(' ')
            ),
        )),
    }
}

fn json_parse_string(input: &str) -> Result<(Value, &str), RuntimeError> {
    debug_assert!(input.starts_with('"'));
    let rest = &input[1..];
    let mut result = String::new();
    let mut chars = rest.char_indices();

    while let Some((i, ch)) = chars.next() {
        match ch {
            '"' => return Ok((Value::Text(result), &rest[i + 1..])),
            '\\' => {
                if let Some((_, esc)) = chars.next() {
                    match esc {
                        '"' => result.push('"'),
                        '\\' => result.push('\\'),
                        '/' => result.push('/'),
                        'n' => result.push('\n'),
                        'r' => result.push('\r'),
                        't' => result.push('\t'),
                        'b' => result.push('\u{0008}'),
                        'f' => result.push('\u{000C}'),
                        'u' => {
                            let code = read_hex4(&mut chars)?;
                            if (0xD800..0xDC00).contains(&code) {
                                // High surrogate: combine with a following
                                // `\uDC00`-`\uDFFF` escape, else it is lone.
                                let mut ahead = chars.clone();
                                let low = match (ahead.next(), ahead.next()) {
                                    (Some((_, '\\')), Some((_, 'u'))) => read_hex4(&mut ahead)
                                        .ok()
                                        .filter(|lo| (0xDC00..0xE000).contains(lo)),
                                    _ => None,
                                };
                                match low {
                                    Some(lo) => {
                                        let combined =
                                            0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00);
                                        result.push(
                                            char::from_u32(combined)
                                                .unwrap_or(char::REPLACEMENT_CHARACTER),
                                        );
                                        chars = ahead;
                                    }
                                    None => result.push(char::REPLACEMENT_CHARACTER),
                                }
                            } else {
                                // Lone low surrogates are not valid chars.
                                result.push(
                                    char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER),
                                );
                            }
                        }
                        _ => {
                            result.push('\\');
                            result.push(esc);
                        }
                    }
                }
            }
            _ => result.push(ch),
        }
    }
    Err(RuntimeError::new("E4016", "Unterminated JSON string"))
}

/// Read exactly four hex digits after `\u`.
fn read_hex4(chars: &mut std::str::CharIndices<'_>) -> Result<u32, RuntimeError> {
    let mut code = 0u32;
    for _ in 0..4 {
        let digit = chars
            .next()
            .and_then(|(_, h)| h.to_digit(16))
            .ok_or_else(|| RuntimeError::new("E4016", "Invalid \\u escape in JSON string"))?;
        code = code * 16 + digit;
    }
    Ok(code)
}

fn json_parse_object(input: &str, depth: usize) -> Result<(Value, &str), RuntimeError> {
    debug_assert!(input.starts_with('{'));
    let mut rest = input[1..].trim_start();
    let mut entries: Vec<(Value, Value)> = Vec::new();

    if let Some(stripped) = rest.strip_prefix('}') {
        return Ok((Value::Map(Rc::new(entries)), stripped));
    }

    loop {
        // Parse key (must be a string)
        if !rest.starts_with('"') {
            return Err(RuntimeError::new(
                "E4016",
                "Expected string key in JSON object",
            ));
        }
        let (key_val, after_key) = json_parse_string(rest)?;
        rest = after_key.trim_start();

        // Expect colon
        if !rest.starts_with(':') {
            return Err(RuntimeError::new(
                "E4016",
                "Expected ':' after key in JSON object",
            ));
        }
        rest = rest[1..].trim_start();

        // Parse value
        let (val, after_val) = json_parse_inner(rest, depth)?;
        entries.push((key_val, val));
        rest = after_val.trim_start();

        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if rest.starts_with('}') {
            rest = &rest[1..];
            break;
        } else {
            return Err(RuntimeError::new(
                "E4016",
                "Expected ',' or '}' in JSON object",
            ));
        }
    }

    Ok((Value::Map(Rc::new(sorted_map_from(entries))), rest))
}

fn json_parse_array(input: &str, depth: usize) -> Result<(Value, &str), RuntimeError> {
    debug_assert!(input.starts_with('['));
    let mut rest = input[1..].trim_start();
    let mut elements = Vec::new();

    if let Some(stripped) = rest.strip_prefix(']') {
        return Ok((Value::List(Rc::new(elements)), stripped));
    }

    loop {
        let (val, after_val) = json_parse_inner(rest, depth)?;
        elements.push(val);
        rest = after_val.trim_start();

        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if rest.starts_with(']') {
            rest = &rest[1..];
            break;
        } else {
            return Err(RuntimeError::new(
                "E4016",
                "Expected ',' or ']' in JSON array",
            ));
        }
    }

    Ok((Value::List(Rc::new(elements)), rest))
}

fn json_parse_bool(input: &str) -> Result<(Value, &str), RuntimeError> {
    if let Some(rest) = input.strip_prefix("true") {
        Ok((Value::Bool(true), rest))
    } else if let Some(rest) = input.strip_prefix("false") {
        Ok((Value::Bool(false), rest))
    } else {
        Err(RuntimeError::new(
            "E4016",
            format!(
                "Invalid JSON value starting with '{}'",
                &input[..1.min(input.len())]
            ),
        ))
    }
}

fn json_parse_null(input: &str) -> Result<(Value, &str), RuntimeError> {
    if let Some(rest) = input.strip_prefix("null") {
        Ok((Value::None, rest))
    } else {
        Err(RuntimeError::new("E4016", "Invalid JSON null"))
    }
}

fn json_parse_number(input: &str) -> Result<(Value, &str), RuntimeError> {
    let mut end = 0;
    let bytes = input.as_bytes();
    let len = bytes.len();

    // Optional minus
    if end < len && bytes[end] == b'-' {
        end += 1;
    }
    // Digits
    while end < len && bytes[end].is_ascii_digit() {
        end += 1;
    }
    // Fractional part
    let mut is_float = false;
    if end < len && bytes[end] == b'.' {
        is_float = true;
        end += 1;
        while end < len && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    // Exponent
    if end < len && (bytes[end] == b'e' || bytes[end] == b'E') {
        is_float = true;
        end += 1;
        if end < len && (bytes[end] == b'+' || bytes[end] == b'-') {
            end += 1;
        }
        while end < len && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }

    let num_str = &input[..end];
    let rest = &input[end..];

    if is_float {
        match num_str.parse::<f64>() {
            Ok(f) => Ok((Value::Float(f), rest)),
            Err(_) => Err(RuntimeError::new(
                "E4016",
                format!("Invalid JSON number: {}", num_str),
            )),
        }
    } else {
        match num_str.parse::<i64>() {
            Ok(n) => Ok((Value::Int(n), rest)),
            Err(_) => {
                // Try as float if it doesn't fit in i64
                match num_str.parse::<f64>() {
                    Ok(f) => Ok((Value::Float(f), rest)),
                    Err(_) => Err(RuntimeError::new(
                        "E4016",
                        format!("Invalid JSON number: {}", num_str),
                    )),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_text(input: &str) -> String {
        match json_parse_value(input).unwrap() {
            Value::Text(s) => s,
            other => panic!("expected text, got {:?}", other),
        }
    }

    #[test]
    fn surrogate_pair_escape_decodes_to_one_char() {
        assert_eq!(parse_text(r#""🔎""#), "\u{1F50E}");
        assert_eq!(parse_text(r#""a😀b""#), "a\u{1F600}b");
    }

    #[test]
    fn bmp_escapes_still_decode() {
        assert_eq!(parse_text(r#""María""#), "María");
        assert_eq!(parse_text(r#""A""#), "A");
    }

    #[test]
    fn lone_surrogates_become_replacement_char() {
        assert_eq!(parse_text(r#""a\uD83Db""#), "a\u{FFFD}b");
        assert_eq!(parse_text(r#""a\uDD0Eb""#), "a\u{FFFD}b");
        assert_eq!(parse_text(r#""\uD83D""#), "\u{FFFD}");
        // High surrogate followed by a non-surrogate escape: both kept.
        assert_eq!(parse_text(r#""\uD83DA""#), "\u{FFFD}A");
        // Two high surrogates in a row.
        assert_eq!(parse_text(r#""\uD83D🔎""#), "\u{FFFD}\u{1F50E}");
        // High surrogate followed by another escape.
        assert_eq!(parse_text(r#""\uD83D\n""#), "\u{FFFD}\n");
    }

    #[test]
    fn bad_unicode_escape_is_an_error() {
        assert!(json_parse_value(r#""\u12""#).is_err());
        assert!(json_parse_value(r#""\uZZZZ""#).is_err());
        assert!(json_parse_value(r#""\u"#).is_err());
    }

    #[test]
    fn stringify_escapes_every_control_character() {
        let all: String = (0u32..0x20).filter_map(char::from_u32).collect();
        let out = json_stringify_value(&Value::Text(all.clone()));
        assert!(out.chars().all(|c| (c as u32) >= 0x20), "{:?}", out);
        assert!(out.contains("\\u0001"));
        assert!(out.contains("\\u001f"));
        assert!(out.contains("\\n") && out.contains("\\r") && out.contains("\\t"));
        // Round trip gives the original text back.
        assert!(matches!(json_parse_value(&out).unwrap(), Value::Text(ref s) if *s == all));
    }

    #[test]
    fn stringify_escapes_quotes_and_backslashes_in_keys() {
        let map = Value::Map(std::rc::Rc::new(vec![(
            Value::Text("a\"b\\c\u{1}".to_string()),
            Value::Text("x\u{7}".to_string()),
        )]));
        assert_eq!(json_stringify_value(&map), r#"{"a\"b\\c\u0001":"x\u0007"}"#);
    }

    #[test]
    fn stringify_keeps_non_ascii_text_raw() {
        let out = json_stringify_value(&Value::Text("María 🔎".to_string()));
        assert_eq!(out, "\"María 🔎\"");
    }

    #[test]
    fn kind_of_each_parsed_json_value() {
        let cases = [
            ("null", "null"),
            ("true", "bool"),
            ("42", "int"),
            ("-1.5e3", "float"),
            ("\"hi\"", "text"),
            ("[1]", "list"),
            ("{\"a\":1}", "object"),
            ("{}", "object"),
            ("[]", "list"),
        ];
        for (input, kind) in cases {
            assert_eq!(
                json_kind_of(&json_parse_value(input).unwrap()),
                kind,
                "{}",
                input
            );
        }
    }

    #[test]
    fn kind_matches_stringify_for_non_json_values() {
        let rec = Value::Record(std::rc::Rc::new(std::collections::HashMap::new()));
        assert_eq!(json_kind_of(&rec), "object");
        assert_eq!(json_kind_of(&Value::Some(Box::new(Value::Int(1)))), "int");
        assert_eq!(json_kind_of(&Value::Unit), "null");
        assert_eq!(json_kind_of(&Value::Float(f64::NAN)), "null");
    }

    #[test]
    fn very_deep_nesting_is_an_error_not_a_stack_overflow() {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let err = json_parse_value(&deep).unwrap_err();
        assert!(err.message.contains("nesting"), "{}", err.message);
    }

    #[test]
    fn nesting_up_to_the_limit_parses() {
        let ok = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH),
            "]".repeat(MAX_JSON_DEPTH)
        );
        assert!(json_parse_value(&ok).is_ok());
        let too_deep = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert!(json_parse_value(&too_deep).is_err());
    }
}
