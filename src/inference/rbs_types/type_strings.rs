//! Parsing type strings.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn split_type_args(s: &str) -> Vec<&str> {
        let mut result = Vec::new();
        let mut depth = 0;
        let mut start = 0;
        let mut in_string = false;
        let mut escaped = false;
        for (i, ch) in s.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '[' | '(' | '{' => depth += 1,
                ']' | ')' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    result.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        if start < s.len() {
            result.push(&s[start..]);
        }
        result
    }

    fn split_top_level_union(s: &str) -> Option<Vec<&str>> {
        let mut parts = Vec::new();
        let mut depth = 0i32;
        let mut start = 0;
        let mut i = 0;
        let mut in_string = false;
        let mut escaped = false;

        while i < s.len() {
            let ch = s[i..].chars().next()?;
            let ch_len = ch.len_utf8();
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                i += ch_len;
                continue;
            }

            if depth == 0 && s[i..].starts_with(" | ") {
                parts.push(s[start..i].trim());
                i += 3;
                start = i;
                continue;
            }

            match ch {
                '"' => in_string = true,
                '[' | '(' | '{' => depth += 1,
                ']' | ')' | '}' => depth -= 1,
                _ => {}
            }
            i += ch_len;
        }

        if parts.is_empty() {
            None
        } else {
            parts.push(s[start..].trim());
            Some(parts)
        }
    }

    fn strip_wrapping_parens(s: &str) -> Option<&str> {
        if !s.starts_with('(') || !s.ends_with(')') {
            return None;
        }

        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (i, ch) in s.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i != s.len() - 1 {
                        return None;
                    }
                }
                _ => {}
            }
        }

        (depth == 0).then(|| &s[1..s.len() - 1])
    }

    pub(in crate::inference) fn parse_literal_string_type(s: &str) -> Option<Type> {
        if s.len() < 2 || !s.starts_with('"') || !s.ends_with('"') {
            return None;
        }

        let mut value = String::new();
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    value.push(next);
                }
            } else {
                value.push(ch);
            }
        }
        Some(Type::LiteralString(value))
    }

    pub(in crate::inference) fn parse_type_string(s: &str) -> Type {
        let s = s.trim();
        if let Some(parts) = Self::split_top_level_union(s) {
            let parsed: Vec<Type> = parts.into_iter().map(Self::parse_type_string).collect();
            let array_like_count = parsed
                .iter()
                .filter(|part| matches!(part, Type::Array(_) | Type::Tuple(_)))
                .count();
            return if array_like_count > 1 {
                Self::union_preserving_array_variants(parsed)
            } else {
                Type::from_type_vec_preserve_untyped(parsed)
            };
        }
        if let Some(inner) = s.strip_suffix('?') {
            let inner = if let Some(grouped) = Self::strip_wrapping_parens(inner.trim()) {
                grouped
            } else {
                inner
            };
            return Self::parse_type_string(inner).union_with(Type::Nil);
        }
        if let Some(inner) = Self::strip_wrapping_parens(s) {
            return Self::parse_type_string(inner);
        }
        if let Some(literal) = Self::parse_literal_string_type(s) {
            return literal;
        }
        if let Ok(value) = s.parse::<i64>() {
            return Type::LiteralInteger(value);
        }
        match s {
            "Integer" => Type::Integer,
            "Float" => Type::Float,
            "String" => Type::String,
            "Symbol" => Type::Symbol,
            "bool" => Type::Bool,
            "true" => Type::True,
            "false" => Type::False,
            "nil" => Type::Nil,
            "untyped" => Type::Untyped,
            "void" => Type::Void,
            _ if s.starts_with(':') && s.len() > 1 => Type::LiteralSymbol(Sym::new(&s[1..])),
            _ if s.starts_with('[') && s.ends_with(']') => {
                let inner = &s[1..s.len() - 1];
                let parts: Vec<Type> = Self::split_type_args(inner)
                    .into_iter()
                    .map(|p| Self::parse_type_string(p.trim()))
                    .collect();
                Type::Tuple(parts)
            }
            _ if s.starts_with("Array[") && s.ends_with(']') => {
                let inner = &s[6..s.len() - 1];
                Type::Array(Some(Box::new(Self::parse_type_string(inner))))
            }
            _ if s.starts_with("Hash[") && s.ends_with(']') => {
                let inner = &s[5..s.len() - 1];
                let parts = Self::split_type_args(inner);
                if parts.len() == 2 {
                    Type::Hash(
                        Some(Box::new(Self::parse_type_string(parts[0]))),
                        Some(Box::new(Self::parse_type_string(parts[1]))),
                    )
                } else {
                    Type::Hash(None, None)
                }
            }
            _ if s.contains(" | ") => {
                let parts: Vec<Type> = s.split(" | ").map(Self::parse_type_string).collect();
                Type::from_type_vec(parts)
            }
            _ => Type::Class(Sym::new(s)),
        }
    }
}
