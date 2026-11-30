//! Folding calls on literal values.

use crate::inference::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnpackCount {
    Default,
    Exact(usize),
    Star,
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn widen_literal_for_dispatch(ty: &Type) -> Type {
        match ty {
            Type::LiteralInteger(_) => Type::Integer,
            Type::LiteralFloat(_) => Type::Float,
            Type::LiteralString(_) => Type::String,
            Type::LiteralSymbol(_) => Type::Symbol,
            Type::True | Type::False => Type::Bool,
            Type::Union(parts) => {
                let widened: Vec<Type> =
                    parts.iter().map(Self::widen_literal_for_dispatch).collect();
                Type::from_type_vec(widened)
            }
            // A tuple dispatches as the array of its widened elements.
            Type::Tuple(elems) if elems.is_empty() => Type::Array(None),
            Type::Tuple(elems) => {
                let widened: Vec<Type> =
                    elems.iter().map(Self::widen_literal_for_dispatch).collect();
                Type::Array(Some(Box::new(Type::from_type_vec(widened))))
            }
            _ => ty.clone(),
        }
    }

    pub(in crate::inference) fn bool_literal(value: bool) -> Type {
        if value { Type::True } else { Type::False }
    }

    fn ascii_strip_char(ch: char) -> bool {
        ch == '\0' || ch.is_ascii_whitespace()
    }

    fn chomp_literal_string(value: &str) -> String {
        if let Some(stripped) = value.strip_suffix("\r\n") {
            stripped.to_string()
        } else if let Some(stripped) = value.strip_suffix('\n') {
            stripped.to_string()
        } else if let Some(stripped) = value.strip_suffix('\r') {
            stripped.to_string()
        } else {
            value.to_string()
        }
    }

    fn chop_literal_string(value: &str) -> String {
        if value.is_empty() {
            return String::new();
        }
        if let Some(stripped) = value.strip_suffix("\r\n") {
            return stripped.to_string();
        }
        let mut result = value.to_string();
        result.pop();
        result
    }

    fn literal_string_line_items(value: &str, separator: &str, chomp: bool) -> Option<Vec<Type>> {
        if separator.is_empty() {
            return None;
        }
        if value.is_empty() {
            Some(Vec::new())
        } else {
            Some(
                value
                    .split_inclusive(separator)
                    .map(|line| {
                        let item = if chomp {
                            Self::chomp_line_separator(line, separator)
                        } else {
                            line.to_string()
                        };
                        Type::LiteralString(item)
                    })
                    .collect(),
            )
        }
    }

    fn chomp_line_separator(line: &str, separator: &str) -> String {
        if separator == "\n" {
            if let Some(stripped) = line.strip_suffix("\r\n") {
                stripped.to_string()
            } else if let Some(stripped) = line.strip_suffix('\n') {
                stripped.to_string()
            } else {
                line.to_string()
            }
        } else {
            line.strip_suffix(separator).unwrap_or(line).to_string()
        }
    }

    fn literal_string_char_items(value: &str) -> Vec<Type> {
        value
            .chars()
            .map(|ch| Type::LiteralString(ch.to_string()))
            .collect()
    }

    fn literal_string_byte_items(value: &str) -> Vec<Type> {
        value
            .bytes()
            .map(|byte| Type::LiteralInteger(i64::from(byte)))
            .collect()
    }

    fn literal_string_chr(value: &str) -> Option<Type> {
        value
            .chars()
            .next()
            .map(|ch| Type::LiteralString(ch.to_string()))
    }

    fn literal_string_ord(value: &str) -> Option<Type> {
        value
            .chars()
            .next()
            .map(|ch| Type::LiteralInteger(i64::from(u32::from(ch))))
    }

    fn literal_string_sequence_items(value: &str, method_name: &str) -> Option<Vec<Type>> {
        match method_name {
            "lines" | "each_line" => Self::literal_string_line_items(value, "\n", false),
            "chars" | "each_char" => Some(Self::literal_string_char_items(value)),
            "bytes" | "each_byte" => Some(Self::literal_string_byte_items(value)),
            _ => None,
        }
    }

    fn literal_string_sequence_tuple(value: &str, method_name: &str) -> Option<Type> {
        Some(Type::Tuple(Self::literal_string_sequence_items(
            value,
            method_name,
        )?))
    }

    fn literal_string_each_yield_type_from_value(value: &str, method_name: &str) -> Option<Type> {
        let items = Self::literal_string_sequence_items(value, method_name)?;
        if items.is_empty() {
            Some(Type::Untyped)
        } else {
            Some(Type::from_type_vec(items))
        }
    }

    fn literal_string_each_yield_type(receiver_type: &Type, method_name: &str) -> Option<Type> {
        match receiver_type {
            Type::LiteralString(value) => {
                Self::literal_string_each_yield_type_from_value(value, method_name)
            }
            Type::Union(parts) => {
                let mut item_types = Vec::with_capacity(parts.len());
                for part in parts {
                    item_types.push(Self::literal_string_each_yield_type(part, method_name)?);
                }
                Some(Type::from_type_vec(item_types))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn literal_bool_variants(ty: &Type) -> Option<Vec<bool>> {
        match ty {
            Type::True => Some(vec![true]),
            Type::False => Some(vec![false]),
            Type::Bool => Some(vec![false, true]),
            Type::Union(parts) => {
                let mut values = Vec::new();
                for part in parts {
                    values.extend(Self::literal_bool_variants(part)?);
                    if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                values.sort();
                values.dedup();
                Some(values)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn literal_string_variants(ty: &Type) -> Option<Vec<String>> {
        match ty {
            Type::LiteralString(value) => Some(vec![value.clone()]),
            Type::Union(parts) => {
                let mut values = Vec::new();
                for part in parts {
                    values.extend(Self::literal_string_variants(part)?);
                    if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                values.sort();
                values.dedup();
                Some(values)
            }
            _ => None,
        }
    }

    fn literal_integer_variants(ty: &Type) -> Option<Vec<i64>> {
        match ty {
            Type::LiteralInteger(value) => Some(vec![*value]),
            Type::Union(parts) => {
                let mut values = Vec::new();
                for part in parts {
                    values.extend(Self::literal_integer_variants(part)?);
                    if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                values.sort();
                values.dedup();
                Some(values)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn literal_float_to_i64(value: &str) -> Option<i64> {
        let value = value.parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        let value = value.trunc();
        if value < i64::MIN as f64 || value > i64::MAX as f64 {
            return None;
        }
        Some(value as i64)
    }

    pub(in crate::inference) fn literal_integer_convertible_value(ty: &Type) -> Option<i64> {
        match ty {
            Type::LiteralInteger(value) => Some(*value),
            Type::LiteralFloat(value) => Self::literal_float_to_i64(value),
            _ => None,
        }
    }

    fn literal_integer_convertible_variants(ty: &Type) -> Option<Vec<i64>> {
        match ty {
            Type::LiteralInteger(_) | Type::LiteralFloat(_) => {
                Some(vec![Self::literal_integer_convertible_value(ty)?])
            }
            Type::Union(parts) => {
                let mut values = Vec::new();
                for part in parts {
                    values.extend(Self::literal_integer_convertible_variants(part)?);
                    if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                values.sort();
                values.dedup();
                Some(values)
            }
            _ => None,
        }
    }

    fn union_literal_strings(values: Vec<String>) -> Type {
        Type::from_type_vec(values.into_iter().map(Type::LiteralString).collect())
    }

    fn union_literal_integers(values: Vec<i64>) -> Type {
        Type::from_type_vec(values.into_iter().map(Type::LiteralInteger).collect())
    }

    pub(in crate::inference) fn array_join_call_result(
        receiver_type: &Type,
        separator_type: Option<&Type>,
    ) -> Option<Type> {
        if !Self::array_receiver_type(receiver_type) {
            return None;
        }

        let separator_values = match separator_type {
            Some(ty) => Self::array_join_scalar_values(ty),
            None => Some(vec![String::new()]),
        };

        if let Some(separator_values) = separator_values
            && let Some(values) = Self::array_join_exact_values(receiver_type, &separator_values)
        {
            return Some(Self::union_literal_strings(values));
        }

        Some(Type::String)
    }

    pub(in crate::inference) fn integer_or_integer_union(ty: &Type) -> bool {
        match ty {
            Type::Integer | Type::LiteralInteger(_) => true,
            Type::Union(parts) => {
                !parts.is_empty() && parts.iter().all(Self::integer_or_integer_union)
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn array_repeat_call_result(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Array(element) => Some(Type::Array(element.clone())),
            Type::Tuple(elements) => Some(Type::Array(Some(Box::new(Type::from_type_vec(
                elements.clone(),
            ))))),
            Type::Union(parts) => Some(Type::from_type_vec(
                parts
                    .iter()
                    .map(Self::array_repeat_call_result)
                    .collect::<Option<Vec<_>>>()?,
            )),
            _ => None,
        }
    }

    pub(in crate::inference) fn array_receiver_type(ty: &Type) -> bool {
        match ty {
            Type::Tuple(_) | Type::Array(_) => true,
            Type::Union(parts) => parts.iter().all(Self::array_receiver_type),
            _ => false,
        }
    }

    fn array_join_exact_values(receiver_type: &Type, separators: &[String]) -> Option<Vec<String>> {
        let mut values = Vec::new();
        for separator in separators {
            values.extend(Self::array_join_exact_values_with_separator(
                receiver_type,
                separator,
            )?);
            if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                return None;
            }
        }
        values.sort();
        values.dedup();
        Some(values)
    }

    fn array_join_exact_values_with_separator(
        receiver_type: &Type,
        separator: &str,
    ) -> Option<Vec<String>> {
        match receiver_type {
            Type::Tuple(elems) => Self::array_join_tuple_values(elems, separator),
            _ => None,
        }
    }

    fn array_join_tuple_values(elems: &[Type], separator: &str) -> Option<Vec<String>> {
        let mut values = vec![String::new()];
        for (index, elem) in elems.iter().enumerate() {
            let elem_values = Self::array_join_element_values(elem, separator)?;
            let next_len = values.len().checked_mul(elem_values.len())?;
            if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                return None;
            }
            let mut next = Vec::with_capacity(next_len);
            for prefix in &values {
                for elem_value in &elem_values {
                    if index == 0 {
                        next.push(format!("{prefix}{elem_value}"));
                    } else {
                        next.push(format!("{prefix}{separator}{elem_value}"));
                    }
                }
            }
            values = next;
        }
        values.sort();
        values.dedup();
        Some(values)
    }

    fn array_join_element_values(ty: &Type, separator: &str) -> Option<Vec<String>> {
        match ty {
            Type::Tuple(_) => Self::array_join_exact_values_with_separator(ty, separator),
            other => Self::array_join_scalar_values(other),
        }
    }

    fn array_join_scalar_values(ty: &Type) -> Option<Vec<String>> {
        let mut values = match ty {
            Type::LiteralInteger(value) => vec![value.to_string()],
            Type::LiteralFloat(value) | Type::LiteralString(value) => {
                vec![value.clone()]
            }
            Type::LiteralSymbol(value) => vec![value.to_string()],
            Type::True => vec!["true".to_string()],
            Type::False => vec!["false".to_string()],
            Type::Bool => vec!["false".to_string(), "true".to_string()],
            Type::Nil => vec![String::new()],
            _ => return None,
        };
        values.sort();
        values.dedup();
        if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            None
        } else {
            Some(values)
        }
    }

    fn literal_slice_start_index(start: i64, len: usize) -> Option<usize> {
        let normalized = if start < 0 {
            i64::try_from(len).ok()?.checked_add(start)?
        } else {
            start
        };
        if normalized < 0 {
            return None;
        }
        usize::try_from(normalized).ok()
    }

    fn literal_string_index_result(value: &str, index: i64) -> Type {
        let chars: Vec<char> = value.chars().collect();
        let Some(index) = Self::literal_slice_start_index(index, chars.len()) else {
            return Type::Nil;
        };
        chars
            .get(index)
            .map(|ch| Type::LiteralString(ch.to_string()))
            .unwrap_or(Type::Nil)
    }

    fn literal_substring_from_positions(value: &str, start: usize, end: usize) -> String {
        value.chars().skip(start).take(end - start).collect()
    }

    fn literal_string_start_length_result(value: &str, start: i64, length: i64) -> Type {
        if length < 0 {
            return Type::Nil;
        }
        let len = value.chars().count();
        let Some(start) = Self::literal_slice_start_index(start, len) else {
            return Type::Nil;
        };
        if start > len {
            return Type::Nil;
        }
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let end = start.saturating_add(length).min(len);
        Type::LiteralString(Self::literal_substring_from_positions(value, start, end))
    }

    fn literal_string_range_result(value: &str, start: i64, end: i64, exclude_end: bool) -> Type {
        let len = value.chars().count();
        let Some(start) = Self::literal_slice_start_index(start, len) else {
            return Type::Nil;
        };
        if start > len {
            return Type::Nil;
        }
        let mut end = if end < 0 {
            match i64::try_from(len).ok().and_then(|len| len.checked_add(end)) {
                Some(end) => end,
                None => return Type::LiteralString(String::new()),
            }
        } else {
            end
        };
        if exclude_end {
            end = end.saturating_sub(1);
        }
        if start == len || end < 0 {
            return Type::LiteralString(String::new());
        }
        let start_i64 = i64::try_from(start).unwrap_or(i64::MAX);
        if end < start_i64 {
            return Type::LiteralString(String::new());
        }
        let end = usize::try_from(end).unwrap_or(usize::MAX);
        let end = end.min(len.saturating_sub(1));
        Type::LiteralString(Self::literal_substring_from_positions(
            value,
            start,
            end + 1,
        ))
    }

    fn literal_byteslice_index_result(value: &str, index: i64) -> Type {
        let bytes = value.as_bytes();
        let Some(index) = Self::literal_slice_start_index(index, bytes.len()) else {
            return Type::Nil;
        };
        bytes
            .get(index)
            .map(|byte| Type::LiteralString(char::from(*byte).to_string()))
            .unwrap_or(Type::Nil)
    }

    fn literal_getbyte_index_result(value: &str, index: i64) -> Type {
        let bytes = value.as_bytes();
        let Some(index) = Self::literal_slice_start_index(index, bytes.len()) else {
            return Type::Nil;
        };
        bytes
            .get(index)
            .map(|byte| Type::LiteralInteger(i64::from(*byte)))
            .unwrap_or(Type::Nil)
    }

    fn literal_byteslice_start_length_result(value: &str, start: i64, length: i64) -> Type {
        if length < 0 {
            return Type::Nil;
        }
        let bytes = value.as_bytes();
        let Some(start) = Self::literal_slice_start_index(start, bytes.len()) else {
            return Type::Nil;
        };
        if start > bytes.len() {
            return Type::Nil;
        }
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let end = start.saturating_add(length).min(bytes.len());
        Type::LiteralString(String::from_utf8_lossy(&bytes[start..end]).to_string())
    }

    fn literal_byteslice_range_result(
        value: &str,
        start: i64,
        end: i64,
        exclude_end: bool,
    ) -> Type {
        let bytes = value.as_bytes();
        let Some(start) = Self::literal_slice_start_index(start, bytes.len()) else {
            return Type::Nil;
        };
        if start > bytes.len() {
            return Type::Nil;
        }
        let mut end = if end < 0 {
            match i64::try_from(bytes.len())
                .ok()
                .and_then(|len| len.checked_add(end))
            {
                Some(end) => end,
                None => return Type::LiteralString(String::new()),
            }
        } else {
            end
        };
        if exclude_end {
            end = end.saturating_sub(1);
        }
        if start == bytes.len() || end < 0 {
            return Type::LiteralString(String::new());
        }
        let start_i64 = i64::try_from(start).unwrap_or(i64::MAX);
        if end < start_i64 {
            return Type::LiteralString(String::new());
        }
        let end = usize::try_from(end)
            .unwrap_or(usize::MAX)
            .min(bytes.len().saturating_sub(1));
        Type::LiteralString(String::from_utf8_lossy(&bytes[start..=end]).to_string())
    }

    pub(in crate::inference) fn numeric_step_kind(ty: &Type) -> Option<NumericStepKind> {
        match ty {
            Type::Integer | Type::LiteralInteger(_) => Some(NumericStepKind::Integer),
            Type::Float | Type::LiteralFloat(_) => Some(NumericStepKind::Float),
            Type::Class(name) if matches!(name.as_str(), "Numeric" | "Rational" | "Complex") => {
                Some(NumericStepKind::Numeric)
            }
            Type::Union(parts) => parts
                .iter()
                .try_fold(NumericStepKind::Integer, |acc, part| {
                    let kind = Self::numeric_step_kind(part)?;
                    Some(Self::merge_numeric_step_kind(acc, kind))
                }),
            Type::Untyped => Some(NumericStepKind::Numeric),
            _ => None,
        }
    }

    pub(in crate::inference) fn merge_numeric_step_kind(
        left: NumericStepKind,
        right: NumericStepKind,
    ) -> NumericStepKind {
        match (left, right) {
            (NumericStepKind::Numeric, _) | (_, NumericStepKind::Numeric) => {
                NumericStepKind::Numeric
            }
            (NumericStepKind::Float, _) | (_, NumericStepKind::Float) => NumericStepKind::Float,
            (NumericStepKind::Integer, NumericStepKind::Integer) => NumericStepKind::Integer,
        }
    }

    fn numeric_step_kind_from_types(
        types: impl IntoIterator<Item = Type>,
    ) -> Option<NumericStepKind> {
        types
            .into_iter()
            .try_fold(NumericStepKind::Integer, |acc, ty| {
                let kind = Self::numeric_step_kind(&ty)?;
                Some(Self::merge_numeric_step_kind(acc, kind))
            })
    }

    pub(in crate::inference) fn numeric_step_element_type_from_kind(kind: NumericStepKind) -> Type {
        match kind {
            NumericStepKind::Integer => Type::Integer,
            NumericStepKind::Float => Type::Float,
            NumericStepKind::Numeric => Type::Class(Sym::new("Numeric")),
        }
    }

    pub(in crate::inference) fn numeric_step_element_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        Self::numeric_step_kind(receiver_type)?;
        let (arg_types, kw_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        let mut types = Vec::with_capacity(1 + arg_types.len() + kw_types.len());
        types.push(receiver_type.clone());
        types.extend(arg_types);
        types.extend(
            kw_types
                .into_iter()
                .filter(|(name, _)| name == "by" || name == "to")
                .map(|(_, ty)| ty),
        );
        let kind = Self::numeric_step_kind_from_types(types)?;
        Some(Self::numeric_step_element_type_from_kind(kind))
    }

    fn resolve_literal_string_no_arg(value: &str, method_name: &str) -> Option<Type> {
        match method_name {
            "to_s" | "to_str" | "b" | "+@" | "-@" | "dedup" => {
                Some(Type::LiteralString(value.to_string()))
            }
            "inspect" | "dump" if value.is_ascii() => {
                Some(Type::LiteralString(Self::inspect_literal_string(value)))
            }
            "to_sym" | "intern" => Self::literal_symbol_name_from_string(value)
                .map(|name| Type::LiteralSymbol(Sym::new(name))),
            "hex" => i64::from_str_radix(value.trim().trim_start_matches('+'), 16)
                .ok()
                .map(Type::LiteralInteger),
            "length" | "size" => i64::try_from(value.chars().count())
                .ok()
                .map(Type::LiteralInteger),
            "bytesize" => i64::try_from(value.len()).ok().map(Type::LiteralInteger),
            "empty?" => Some(Self::bool_literal(value.is_empty())),
            "chr" => Self::literal_string_chr(value),
            "ord" => Self::literal_string_ord(value),
            "lines" | "chars" | "bytes" => Self::literal_string_sequence_tuple(value, method_name),
            "each_line" | "each_char" | "each_byte" => {
                let yield_type =
                    Self::literal_string_each_yield_type_from_value(value, method_name)?;
                Some(Self::enumerator_type(
                    yield_type,
                    &Type::LiteralString(value.to_string()),
                ))
            }
            _ if !value.is_ascii() => None,
            "upcase" => Some(Type::LiteralString(value.to_ascii_uppercase())),
            "downcase" => Some(Type::LiteralString(value.to_ascii_lowercase())),
            "capitalize" => Some(Type::LiteralString(Self::capitalize_ascii(value))),
            "reverse" => Some(Type::LiteralString(value.chars().rev().collect())),
            "strip" => Some(Type::LiteralString(
                value.trim_matches(Self::ascii_strip_char).to_string(),
            )),
            "lstrip" => Some(Type::LiteralString(
                value.trim_start_matches(Self::ascii_strip_char).to_string(),
            )),
            "rstrip" => Some(Type::LiteralString(
                value.trim_end_matches(Self::ascii_strip_char).to_string(),
            )),
            "chomp" => Some(Type::LiteralString(Self::chomp_literal_string(value))),
            "chop" => Some(Type::LiteralString(Self::chop_literal_string(value))),
            _ => None,
        }
    }

    fn capitalize_ascii(value: &str) -> String {
        let mut chars = value.chars();
        let Some(first) = chars.next() else {
            return String::new();
        };
        let mut result = String::new();
        result.extend(first.to_uppercase());
        result.push_str(&chars.as_str().to_ascii_lowercase());
        result
    }

    fn inspect_literal_string(value: &str) -> String {
        format!("{value:?}")
    }

    fn resolve_literal_integer_no_arg(value: i64, method_name: &str) -> Option<Type> {
        match method_name {
            "to_i" | "to_int" | "floor" | "ceil" | "round" | "truncate" => {
                Some(Type::LiteralInteger(value))
            }
            "to_s" => Some(Type::LiteralString(value.to_string())),
            "abs" => Some(
                value
                    .checked_abs()
                    .map(Type::LiteralInteger)
                    .unwrap_or(Type::Integer),
            ),
            "succ" | "next" => Some(
                value
                    .checked_add(1)
                    .map(Type::LiteralInteger)
                    .unwrap_or(Type::Integer),
            ),
            "pred" => Some(
                value
                    .checked_sub(1)
                    .map(Type::LiteralInteger)
                    .unwrap_or(Type::Integer),
            ),
            "zero?" => Some(Self::bool_literal(value == 0)),
            "positive?" => Some(Self::bool_literal(value > 0)),
            "negative?" => Some(Self::bool_literal(value < 0)),
            "even?" => Some(Self::bool_literal(value % 2 == 0)),
            "odd?" => Some(Self::bool_literal(value % 2 != 0)),
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_literal_no_arg_method(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        match receiver_type {
            Type::Union(parts) => {
                let mut results = Vec::new();
                for part in parts {
                    results.push(Self::resolve_literal_no_arg_method(part, method_name)?);
                    if results.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                Some(Type::from_type_vec(results))
            }
            Type::Nil if method_name == "nil?" => Some(Type::True),
            Type::LiteralString(_) if method_name == "nil?" => Some(Type::False),
            Type::LiteralInteger(_) if method_name == "nil?" => Some(Type::False),
            Type::LiteralSymbol(_) if method_name == "nil?" => Some(Type::False),
            Type::True | Type::False if method_name == "nil?" => Some(Type::False),
            _ if method_name == "!" => {
                Self::node_truthiness(receiver_type).map(|truthy| Self::bool_literal(!truthy))
            }
            Type::LiteralString(value) => Self::resolve_literal_string_no_arg(value, method_name),
            Type::LiteralInteger(value) => {
                Self::resolve_literal_integer_no_arg(*value, method_name)
            }
            Type::LiteralSymbol(value) => match method_name {
                "to_s" | "id2name" | "name" => {
                    Some(Type::LiteralString((value.clone()).to_string()))
                }
                "to_sym" | "intern" => Some(Type::LiteralSymbol(*value)),
                _ => None,
            },
            Type::True => match method_name {
                "to_s" => Some(Type::LiteralString("true".to_string())),
                _ => None,
            },
            Type::False => match method_name {
                "to_s" => Some(Type::LiteralString("false".to_string())),
                _ => None,
            },
            Type::Nil => match method_name {
                "to_s" => Some(Type::LiteralString(String::new())),
                _ => None,
            },
            _ => None,
        }
    }

    pub(in crate::inference) fn literal_call_method_uses_args(method_name: &str) -> bool {
        matches!(method_name, "+" | "-" | "*" | "%")
    }

    pub(in crate::inference) fn literal_call_preempts_dispatch(method_name: &str) -> bool {
        matches!(
            method_name,
            "b" | "+@"
                | "-@"
                | "dedup"
                | "to_sym"
                | "intern"
                | "lines"
                | "chars"
                | "bytes"
                | "chr"
                | "ord"
                | "each_line"
                | "each_char"
                | "each_byte"
                | "delete_prefix"
                | "delete_suffix"
                | "start_with?"
                | "end_with?"
                | "include?"
                | "partition"
                | "rpartition"
                | "split"
                | "[]"
                | "slice"
                | "byteslice"
                | "getbyte"
                | "inspect"
                | "dump"
                | "hex"
                | "%"
                | "nil?"
        )
    }

    fn literal_symbol_name_from_string(value: &str) -> Option<String> {
        (Self::is_bare_symbol_name(value)
            || Self::is_static_ivar_name(value)
            || Self::is_static_class_variable_name(value))
        .then(|| value.to_string())
    }

    fn resolve_literal_integer_binary_call(
        receiver_type: &Type,
        method_name: &str,
        arg_type: &Type,
    ) -> Option<Type> {
        let receivers = Self::literal_integer_variants(receiver_type)?;
        let args = Self::literal_integer_variants(arg_type)?;
        let next_len = receivers.len().checked_mul(args.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }

        let mut precise = Vec::with_capacity(next_len);
        let mut widened = false;
        for receiver in receivers {
            for arg in &args {
                let value = match method_name {
                    "+" => receiver.checked_add(*arg),
                    "-" => receiver.checked_sub(*arg),
                    "*" => receiver.checked_mul(*arg),
                    _ => return None,
                };
                if let Some(value) = value {
                    precise.push(value);
                } else {
                    widened = true;
                }
            }
        }

        if widened {
            Some(Type::Integer)
        } else {
            Some(Self::union_literal_integers(precise))
        }
    }

    fn resolve_literal_string_binary_call(
        receiver_type: &Type,
        method_name: &str,
        arg_type: &Type,
    ) -> Option<Type> {
        let receivers = Self::literal_string_variants(receiver_type)?;

        match method_name {
            "*" => Self::resolve_literal_string_repeat_call(&receivers, arg_type),
            "%" => Self::resolve_literal_string_format_call(&receivers, arg_type),
            "+" => {
                let args = Self::literal_string_variants(arg_type)?;
                let next_len = receivers.len().checked_mul(args.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                let mut values = Vec::with_capacity(next_len);
                for receiver in &receivers {
                    for arg in &args {
                        let total_len = receiver.len().checked_add(arg.len())?;
                        let mut value = String::with_capacity(total_len);
                        value.push_str(receiver);
                        value.push_str(arg);
                        values.push(value);
                    }
                }
                Some(Self::union_literal_strings(values))
            }
            "delete_prefix" => {
                let args = Self::literal_string_variants(arg_type)?;
                let next_len = receivers.len().checked_mul(args.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                let mut values = Vec::with_capacity(next_len);
                for receiver in &receivers {
                    for arg in &args {
                        values.push(
                            receiver
                                .strip_prefix(arg)
                                .unwrap_or(receiver.as_str())
                                .to_string(),
                        );
                    }
                }
                Some(Self::union_literal_strings(values))
            }
            "delete_suffix" => {
                let args = Self::literal_string_variants(arg_type)?;
                let next_len = receivers.len().checked_mul(args.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                let mut values = Vec::with_capacity(next_len);
                for receiver in &receivers {
                    for arg in &args {
                        values.push(
                            receiver
                                .strip_suffix(arg)
                                .unwrap_or(receiver.as_str())
                                .to_string(),
                        );
                    }
                }
                Some(Self::union_literal_strings(values))
            }
            "start_with?" | "end_with?" | "include?" => {
                let args = Self::literal_string_variants(arg_type)?;
                let next_len = receivers.len().checked_mul(args.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                Some(Type::from_type_vec(
                    receivers
                        .iter()
                        .flat_map(|receiver| {
                            args.iter().map(move |arg| {
                                let result = match method_name {
                                    "start_with?" => receiver.starts_with(arg),
                                    "end_with?" => receiver.ends_with(arg),
                                    "include?" => receiver.contains(arg),
                                    _ => unreachable!(),
                                };
                                Self::bool_literal(result)
                            })
                        })
                        .collect(),
                ))
            }
            "partition" | "rpartition" => {
                let args = Self::literal_string_variants(arg_type)?;
                let next_len = receivers.len().checked_mul(args.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                let mut tuples = Vec::with_capacity(next_len);
                for receiver in &receivers {
                    for arg in &args {
                        if arg.is_empty() {
                            return None;
                        }
                        let parts = if method_name == "partition" {
                            if let Some((left, right)) = receiver.split_once(arg) {
                                vec![
                                    Type::LiteralString(left.to_string()),
                                    Type::LiteralString(arg.clone()),
                                    Type::LiteralString(right.to_string()),
                                ]
                            } else {
                                vec![
                                    Type::LiteralString(receiver.clone()),
                                    Type::LiteralString(String::new()),
                                    Type::LiteralString(String::new()),
                                ]
                            }
                        } else if let Some((left, right)) = receiver.rsplit_once(arg) {
                            vec![
                                Type::LiteralString(left.to_string()),
                                Type::LiteralString(arg.clone()),
                                Type::LiteralString(right.to_string()),
                            ]
                        } else {
                            vec![
                                Type::LiteralString(String::new()),
                                Type::LiteralString(String::new()),
                                Type::LiteralString(receiver.clone()),
                            ]
                        };
                        tuples.push(Type::Tuple(parts));
                    }
                }
                Some(Self::union_preserving_array_variants(tuples))
            }
            "split" => {
                let args = Self::literal_string_variants(arg_type)?;
                let next_len = receivers.len().checked_mul(args.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                let mut tuples = Vec::with_capacity(next_len);
                for receiver in &receivers {
                    for arg in &args {
                        let mut parts = if arg.is_empty() {
                            receiver.chars().map(|ch| ch.to_string()).collect()
                        } else {
                            receiver
                                .split(arg)
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                        };
                        while parts.last().is_some_and(String::is_empty) {
                            parts.pop();
                        }
                        if parts.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                            return None;
                        }
                        tuples.push(Type::Tuple(
                            parts.into_iter().map(Type::LiteralString).collect(),
                        ));
                    }
                }
                Some(Self::union_preserving_array_variants(tuples))
            }
            _ => None,
        }
    }

    fn resolve_literal_string_repeat_call(receivers: &[String], arg_type: &Type) -> Option<Type> {
        let counts = Self::literal_integer_convertible_variants(arg_type)?;
        let next_len = receivers.len().checked_mul(counts.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }

        let mut values = Vec::with_capacity(next_len);
        for receiver in receivers {
            for count in &counts {
                if *count < 0 {
                    return None;
                }
                let count = usize::try_from(*count).ok()?;
                let byte_len = receiver.len().checked_mul(count)?;
                if byte_len > Self::MAX_EXACT_LITERAL_STRING_BYTES {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralStringBytes);
                    return None;
                }
                values.push(receiver.repeat(count));
            }
        }
        Some(Self::union_literal_strings(values))
    }

    fn resolve_literal_string_format_call(receivers: &[String], arg_type: &Type) -> Option<Type> {
        let arg_lists = Self::literal_string_format_arg_lists(arg_type)?;
        let next_len = receivers.len().checked_mul(arg_lists.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }

        let mut values = Vec::with_capacity(next_len);
        for receiver in receivers {
            for args in &arg_lists {
                let value = Self::format_literal_string(receiver, args)?;
                if value.len() > Self::MAX_EXACT_LITERAL_STRING_BYTES {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralStringBytes);
                    return None;
                }
                values.push(value);
            }
        }
        Some(Self::union_literal_strings(values))
    }

    fn literal_string_format_arg_lists(ty: &Type) -> Option<Vec<Vec<Type>>> {
        match ty {
            Type::Tuple(elems) => Some(vec![elems.clone()]),
            Type::Union(parts) => {
                let mut lists = Vec::new();
                for part in parts {
                    if matches!(part, Type::Tuple(_)) {
                        return None;
                    }
                    lists.push(vec![part.clone()]);
                    if lists.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                Some(lists)
            }
            other => Some(vec![vec![other.clone()]]),
        }
    }

    fn format_literal_string(format: &str, args: &[Type]) -> Option<String> {
        let mut result = String::new();
        let mut chars = format.chars().peekable();
        let mut arg_index = 0usize;
        while let Some(ch) = chars.next() {
            if ch != '%' {
                result.push(ch);
                continue;
            }
            let next = chars.next()?;
            if next == '%' {
                result.push('%');
                continue;
            }

            let mut modifiers = String::new();
            let mut spec = next;
            while !spec.is_ascii_alphabetic() {
                modifiers.push(spec);
                spec = chars.next()?;
            }
            if !modifiers.is_empty() {
                return None;
            }

            let arg = args.get(arg_index)?;
            arg_index += 1;
            let formatted = match spec {
                's' => Self::literal_format_arg_to_string(arg)?,
                'p' => Self::literal_format_arg_to_inspect(arg)?,
                'c' => Self::literal_format_arg_to_char(arg)?,
                'd' | 'i' => Self::literal_format_arg_to_integer(arg)?.to_string(),
                _ => return None,
            };
            result.push_str(&formatted);
        }
        Some(result)
    }

    fn literal_format_arg_to_string(ty: &Type) -> Option<String> {
        match ty {
            Type::LiteralString(value) | Type::LiteralFloat(value) => Some(value.clone()),
            Type::LiteralSymbol(value) => Some(value.to_string()),
            Type::LiteralInteger(value) => Some(value.to_string()),
            Type::True => Some("true".to_string()),
            Type::False => Some("false".to_string()),
            Type::Nil => Some(String::new()),
            _ => None,
        }
    }

    fn literal_format_arg_to_inspect(ty: &Type) -> Option<String> {
        match ty {
            Type::LiteralString(value) => Some(Self::inspect_literal_string(value)),
            Type::LiteralSymbol(value) => Some(format!(":{value}")),
            Type::LiteralInteger(value) => Some(value.to_string()),
            Type::LiteralFloat(value) => Some(value.clone()),
            Type::True => Some("true".to_string()),
            Type::False => Some("false".to_string()),
            Type::Nil => Some("nil".to_string()),
            _ => None,
        }
    }

    fn literal_format_arg_to_integer(ty: &Type) -> Option<i64> {
        Self::literal_integer_convertible_value(ty)
    }

    fn literal_format_arg_to_char(ty: &Type) -> Option<String> {
        let codepoint = u32::try_from(Self::literal_format_arg_to_integer(ty)?).ok()?;
        char::from_u32(codepoint).map(|ch| ch.to_string())
    }

    pub(in crate::inference) fn resolve_kernel_literal_call(
        method_name: &str,
        arg_types: &[Type],
        kw_types: &HashMap<String, Type>,
    ) -> Option<Type> {
        if !kw_types.is_empty() {
            return None;
        }

        match method_name {
            "Integer" => Self::resolve_kernel_integer_literal_call(arg_types),
            "p" | "pp" => Some(match arg_types {
                [] => Type::Nil,
                [single] => single.clone(),
                many => Type::Tuple(many.to_vec()),
            }),
            _ => None,
        }
    }

    fn resolve_kernel_integer_literal_call(arg_types: &[Type]) -> Option<Type> {
        match arg_types {
            [value] => Self::kernel_integer_literal_type(value),
            [value, base] => {
                let strings = Self::literal_string_variants(value)?;
                let bases = Self::literal_integer_convertible_variants(base)?;
                let next_len = strings.len().checked_mul(bases.len())?;
                if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }

                let mut values = Vec::with_capacity(next_len);
                for string in &strings {
                    for base in &bases {
                        values.push(Self::parse_static_integer_string(string, Some(*base))?);
                    }
                }
                Some(Self::union_literal_integers(values))
            }
            _ => None,
        }
    }

    fn kernel_integer_literal_value(ty: &Type) -> Option<i64> {
        match ty {
            Type::LiteralInteger(_) | Type::LiteralFloat(_) => {
                Self::literal_integer_convertible_value(ty)
            }
            Type::LiteralString(value) => Self::parse_static_integer_string(value, None),
            _ => None,
        }
    }

    fn kernel_integer_literal_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Union(parts) => {
                let mut values = Vec::new();
                for part in parts {
                    values.push(Self::kernel_integer_literal_value(part)?);
                    if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                Some(Self::union_literal_integers(values))
            }
            _ => Self::kernel_integer_literal_value(ty).map(Type::LiteralInteger),
        }
    }

    fn parse_static_integer_string(value: &str, base: Option<i64>) -> Option<i64> {
        let normalized: String = value.trim().chars().filter(|ch| *ch != '_').collect();
        if normalized.is_empty() {
            return None;
        }

        let (negative, rest) = if let Some(rest) = normalized.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = normalized.strip_prefix('+') {
            (false, rest)
        } else {
            (false, normalized.as_str())
        };
        if rest.is_empty() {
            return None;
        }

        let base = base.unwrap_or(0);
        let (radix, digits) = if base == 0 {
            if let Some(digits) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
                (16, digits)
            } else if let Some(digits) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B"))
            {
                (2, digits)
            } else if let Some(digits) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O"))
            {
                (8, digits)
            } else if rest.len() > 1 && rest.starts_with('0') {
                (8, rest)
            } else {
                (10, rest)
            }
        } else {
            if base < 0 {
                return None;
            }
            let radix = base as u64;
            if !(2..=36).contains(&radix) {
                return None;
            }
            (radix as u32, rest)
        };
        if digits.is_empty() {
            return None;
        }
        let value = i64::from_str_radix(digits, radix).ok()?;
        if negative {
            value.checked_neg()
        } else {
            Some(value)
        }
    }

    fn literal_string_line_call_options(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(Vec<String>, Vec<bool>)> {
        let mut separators = vec!["\n".to_string()];
        let mut chomp_values = vec![false];
        let Some(args) = call_node.arguments() else {
            return Some((separators, chomp_values));
        };

        let mut positional = Vec::new();
        for arg in args.arguments().iter() {
            if let Node::KeywordHashNode { .. } = &arg {
                let hash = arg.as_keyword_hash_node().expect("must be KeywordHashNode");
                for elem in hash.elements().iter() {
                    let Node::AssocNode { .. } = &elem else {
                        return None;
                    };
                    let assoc = elem.as_assoc_node().expect("must be AssocNode");
                    let key = Self::node_to_symbol_or_label(&assoc.key(), parse_result)?;
                    if key != "chomp" {
                        return None;
                    }
                    let value_type =
                        self.infer_node_type(class_name, &assoc.value(), parse_result, scope);
                    chomp_values = Self::literal_bool_variants(&value_type)?;
                }
            } else {
                positional.push(arg);
            }
        }

        match positional.as_slice() {
            [] => {}
            [separator] => {
                let separator_type =
                    self.infer_node_type(class_name, separator, parse_result, scope);
                separators = Self::literal_string_variants(&separator_type)?;
                if separators.iter().any(String::is_empty) {
                    return None;
                }
            }
            _ => return None,
        }

        Some((separators, chomp_values))
    }

    fn literal_string_line_tuple_variants(
        receivers: &[String],
        separators: &[String],
        chomp_values: &[bool],
    ) -> Option<Vec<Type>> {
        let next_len = receivers
            .len()
            .checked_mul(separators.len())?
            .checked_mul(chomp_values.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }

        let mut tuples = Vec::with_capacity(next_len);
        for receiver in receivers {
            for separator in separators {
                for chomp in chomp_values {
                    let items = Self::literal_string_line_items(receiver, separator, *chomp)?;
                    if items.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                    tuples.push(Type::Tuple(items));
                }
            }
        }
        Some(tuples)
    }

    fn literal_string_line_yield_type(
        receivers: &[String],
        separators: &[String],
        chomp_values: &[bool],
    ) -> Option<Type> {
        let next_len = receivers
            .len()
            .checked_mul(separators.len())?
            .checked_mul(chomp_values.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }

        let mut item_types = Vec::new();
        for receiver in receivers {
            for separator in separators {
                for chomp in chomp_values {
                    let items = Self::literal_string_line_items(receiver, separator, *chomp)?;
                    if items.is_empty() {
                        Type::merge_into_vec(&mut item_types, Type::Untyped);
                    } else {
                        Type::merge_into_vec(&mut item_types, Type::from_type_vec(items));
                    }
                }
            }
        }
        Some(Type::from_type_vec(item_types))
    }

    pub(in crate::inference) fn literal_string_each_yield_type_for_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if method_name == "each_line" {
            let receivers = Self::literal_string_variants(receiver_type)?;
            let (separators, chomp_values) =
                self.literal_string_line_call_options(class_name, call_node, parse_result, scope)?;
            return Self::literal_string_line_yield_type(&receivers, &separators, &chomp_values);
        }

        if call_node
            .arguments()
            .is_some_and(|args| args.arguments().iter().next().is_some())
        {
            return None;
        }
        Self::literal_string_each_yield_type(receiver_type, method_name)
    }

    pub(in crate::inference) fn resolve_literal_string_line_no_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(method_name, "lines" | "each_line") || call_node.block().is_some() {
            return None;
        }

        let receivers = Self::literal_string_variants(receiver_type)?;
        let (separators, chomp_values) =
            self.literal_string_line_call_options(class_name, call_node, parse_result, scope)?;

        if method_name == "each_line" {
            let yield_type =
                Self::literal_string_line_yield_type(&receivers, &separators, &chomp_values)?;
            return Some(Self::enumerator_type(yield_type, receiver_type));
        }

        Some(Self::union_preserving_array_variants(
            Self::literal_string_line_tuple_variants(&receivers, &separators, &chomp_values)?,
        ))
    }

    pub(in crate::inference) fn resolve_literal_call(
        receiver_type: &Type,
        method_name: &str,
        arg_types: &[Type],
    ) -> Option<Type> {
        if let Type::Union(parts) = receiver_type {
            let mut results = Vec::with_capacity(parts.len());
            let mut result_variant_count = 0;
            for part in parts {
                let result = Self::resolve_literal_call(part, method_name, arg_types)?;
                result_variant_count += match &result {
                    Type::Union(inner) => inner.len(),
                    _ => 1,
                };
                if result_variant_count > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                    crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                    return None;
                }
                results.push(result);
            }
            return Some(Type::from_type_vec(
                results
                    .into_iter()
                    .map(Self::widen_literal_call_result)
                    .collect(),
            ));
        }
        if arg_types.is_empty() {
            return Self::resolve_literal_no_arg_method(receiver_type, method_name);
        }
        if arg_types.len() != 1 {
            return None;
        }
        Self::resolve_literal_string_binary_call(receiver_type, method_name, &arg_types[0]).or_else(
            || Self::resolve_literal_integer_binary_call(receiver_type, method_name, &arg_types[0]),
        )
    }

    fn widen_literal_call_result(ty: Type) -> Type {
        match ty {
            Type::LiteralInteger(_) => Type::Integer,
            Type::LiteralString(_) => Type::String,
            Type::Union(parts) => Type::from_type_vec(
                parts
                    .into_iter()
                    .map(Self::widen_literal_call_result)
                    .collect(),
            ),
            other => other,
        }
    }

    pub(in crate::inference) fn literal_call_receiver_is_supported(receiver_type: &Type) -> bool {
        match receiver_type {
            Type::Union(parts) => {
                let has_integer = parts
                    .iter()
                    .any(|part| Self::literal_integer_variants(part).is_some());
                let has_string = parts
                    .iter()
                    .any(|part| Self::literal_string_variants(part).is_some());
                has_integer
                    && has_string
                    && parts.iter().all(|part| {
                        Self::literal_string_variants(part).is_some()
                            || Self::literal_integer_variants(part).is_some()
                    })
            }
            _ => Self::literal_string_variants(receiver_type).is_some(),
        }
    }

    pub(in crate::inference) fn resolve_literal_string_slice_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(method_name, "[]" | "slice" | "byteslice" | "getbyte")
            || call_node.block().is_some()
        {
            return None;
        }

        let receivers = Self::literal_string_variants(receiver_type)?;
        if method_name == "byteslice" && receivers.iter().any(|value| !value.is_ascii()) {
            return None;
        }

        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        match arg_nodes.as_slice() {
            [arg] if method_name == "getbyte" => {
                let arg_type = self.infer_node_type(class_name, arg, parse_result, scope);
                let indices = Self::literal_integer_convertible_variants(&arg_type)?;
                Self::literal_getbyte_index_results(&receivers, &indices)
            }
            [arg] if method_name != "byteslice" && arg.as_range_node().is_none() => {
                let arg_type = self.infer_node_type(class_name, arg, parse_result, scope);
                if let Some(indices) = Self::literal_integer_convertible_variants(&arg_type) {
                    return Self::literal_string_index_results(&receivers, &indices);
                }
                let needles = Self::literal_string_variants(&arg_type)?;
                Self::literal_string_pattern_results(&receivers, &needles)
            }
            [arg] if arg.as_range_node().is_none() => {
                let arg_type = self.infer_node_type(class_name, arg, parse_result, scope);
                let indices = Self::literal_integer_convertible_variants(&arg_type)?;
                Self::literal_byteslice_index_results(&receivers, &indices)
            }
            [range] if range.as_range_node().is_some() => {
                let (start, end, exclude_end) =
                    self.literal_integer_range_bounds(class_name, range, parse_result, scope)?;
                if method_name == "byteslice" {
                    Self::literal_byteslice_range_results(&receivers, start, end, exclude_end)
                } else {
                    Self::literal_string_range_results(&receivers, start, end, exclude_end)
                }
            }
            [start_node, length_node] => {
                let start_type = self.infer_node_type(class_name, start_node, parse_result, scope);
                let length_type =
                    self.infer_node_type(class_name, length_node, parse_result, scope);
                let starts = Self::literal_integer_convertible_variants(&start_type)?;
                let lengths = Self::literal_integer_convertible_variants(&length_type)?;
                if method_name == "byteslice" {
                    Self::literal_byteslice_start_length_results(&receivers, &starts, &lengths)
                } else {
                    Self::literal_string_start_length_results(&receivers, &starts, &lengths)
                }
            }
            _ => None,
        }
    }

    fn literal_string_index_results(receivers: &[String], indices: &[i64]) -> Option<Type> {
        let next_len = receivers.len().checked_mul(indices.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .flat_map(|receiver| {
                    indices
                        .iter()
                        .map(move |index| Self::literal_string_index_result(receiver, *index))
                })
                .collect(),
        ))
    }

    fn literal_string_pattern_results(receivers: &[String], needles: &[String]) -> Option<Type> {
        let next_len = receivers.len().checked_mul(needles.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .flat_map(|receiver| {
                    needles.iter().map(move |needle| {
                        if receiver.contains(needle) {
                            Type::LiteralString(needle.clone())
                        } else {
                            Type::Nil
                        }
                    })
                })
                .collect(),
        ))
    }

    fn literal_string_start_length_results(
        receivers: &[String],
        starts: &[i64],
        lengths: &[i64],
    ) -> Option<Type> {
        let next_len = receivers
            .len()
            .checked_mul(starts.len())?
            .checked_mul(lengths.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .flat_map(|receiver| {
                    starts.iter().flat_map(move |start| {
                        lengths.iter().map(move |length| {
                            Self::literal_string_start_length_result(receiver, *start, *length)
                        })
                    })
                })
                .collect(),
        ))
    }

    fn literal_string_range_results(
        receivers: &[String],
        start: i64,
        end: i64,
        exclude_end: bool,
    ) -> Option<Type> {
        if receivers.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .map(|receiver| {
                    Self::literal_string_range_result(receiver, start, end, exclude_end)
                })
                .collect(),
        ))
    }

    fn literal_byteslice_index_results(receivers: &[String], indices: &[i64]) -> Option<Type> {
        let next_len = receivers.len().checked_mul(indices.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .flat_map(|receiver| {
                    indices
                        .iter()
                        .map(move |index| Self::literal_byteslice_index_result(receiver, *index))
                })
                .collect(),
        ))
    }

    fn literal_getbyte_index_results(receivers: &[String], indices: &[i64]) -> Option<Type> {
        let next_len = receivers.len().checked_mul(indices.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .flat_map(|receiver| {
                    indices
                        .iter()
                        .map(move |index| Self::literal_getbyte_index_result(receiver, *index))
                })
                .collect(),
        ))
    }

    fn literal_byteslice_start_length_results(
        receivers: &[String],
        starts: &[i64],
        lengths: &[i64],
    ) -> Option<Type> {
        let next_len = receivers
            .len()
            .checked_mul(starts.len())?
            .checked_mul(lengths.len())?;
        if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .flat_map(|receiver| {
                    starts.iter().flat_map(move |start| {
                        lengths.iter().map(move |length| {
                            Self::literal_byteslice_start_length_result(receiver, *start, *length)
                        })
                    })
                })
                .collect(),
        ))
    }

    fn literal_byteslice_range_results(
        receivers: &[String],
        start: i64,
        end: i64,
        exclude_end: bool,
    ) -> Option<Type> {
        if receivers.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
            crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
            return None;
        }
        Some(Type::from_type_vec(
            receivers
                .iter()
                .map(|receiver| {
                    Self::literal_byteslice_range_result(receiver, start, end, exclude_end)
                })
                .collect(),
        ))
    }

    fn literal_integer_range_bounds(
        &mut self,
        class_name: &str,
        range_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(i64, i64, bool)> {
        let range = range_node.as_range_node()?;
        let left = range
            .left()
            .filter(|left| !matches!(left, Node::ErrorRecoveryNode { .. }))?;
        let right = range
            .right()
            .filter(|right| !matches!(right, Node::ErrorRecoveryNode { .. }))?;
        let start = self.literal_integer_from_node(class_name, &left, parse_result, scope)?;
        let end = self.literal_integer_from_node(class_name, &right, parse_result, scope)?;
        Some((start, end, range.is_exclude_end()))
    }

    pub(in crate::inference) fn string_unpack1_result_from_template_type(
        template_type: &Type,
    ) -> Option<Type> {
        let templates = Self::literal_string_variants(template_type)?;
        let mut results = Vec::new();
        for template in templates {
            Type::merge_into_vec(
                &mut results,
                Self::string_unpack1_result_from_template(&template),
            );
        }
        Some(Type::from_type_vec_preserve_untyped(results))
    }

    pub(in crate::inference) fn string_unpack_result_from_template_type(
        template_type: &Type,
    ) -> Option<Type> {
        let templates = Self::literal_string_variants(template_type)?;
        let mut results = Vec::new();
        for template in templates {
            Type::merge_into_vec(
                &mut results,
                Self::string_unpack_result_from_template(&template),
            );
        }
        Some(Type::from_type_vec_preserve_untyped(results))
    }

    fn string_unpack1_result_from_template(template: &str) -> Type {
        let mut chars = template.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch.is_whitespace() {
                continue;
            }
            if ch == '#' {
                for comment_ch in chars.by_ref() {
                    if comment_ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            if matches!(ch, '@' | 'x' | 'X') {
                Self::consume_unpack_count(&mut chars);
                continue;
            }

            Self::consume_unpack_modifier(&mut chars);
            let count_is_zero = matches!(
                Self::consume_unpack_count(&mut chars),
                UnpackCount::Exact(0)
            );
            return Self::string_unpack1_result_from_directive(ch, count_is_zero).unwrap_or_else(
                || {
                    Type::Integer
                        .union_with(Type::Float)
                        .union_with(Type::String)
                        .union_with(Type::Nil)
                },
            );
        }
        Type::Nil
    }

    fn string_unpack_result_from_template(template: &str) -> Type {
        const MAX_STATIC_UNPACK_TUPLE_VALUES: usize = 32;

        let mut chars = template.chars().peekable();
        let mut tuple_values = Vec::new();
        let mut array_values = Vec::new();
        while let Some(ch) = chars.next() {
            if ch.is_whitespace() {
                continue;
            }
            if ch == '#' {
                for comment_ch in chars.by_ref() {
                    if comment_ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            if matches!(ch, '@' | 'x' | 'X') {
                Self::consume_unpack_count(&mut chars);
                continue;
            }

            Self::consume_unpack_modifier(&mut chars);
            let count = Self::consume_unpack_count(&mut chars);
            if let Some(value_type) = Self::string_unpack_string_directive_result(ch) {
                tuple_values.push(value_type);
                continue;
            }
            if let Some(value_type) = Self::string_unpack_numeric_directive_result(ch, count) {
                match count {
                    UnpackCount::Exact(0) => {}
                    UnpackCount::Star => array_values.push(value_type),
                    UnpackCount::Default => tuple_values.push(Self::nilable(value_type)),
                    UnpackCount::Exact(count) if count <= MAX_STATIC_UNPACK_TUPLE_VALUES => {
                        tuple_values.extend((0..count).map(|_| Self::nilable(value_type.clone())));
                    }
                    UnpackCount::Exact(_) => array_values.push(Self::nilable(value_type)),
                }
                continue;
            }

            let fallback = Type::Integer
                .union_with(Type::Float)
                .union_with(Type::String)
                .union_with(Type::Nil);
            match count {
                UnpackCount::Exact(0) => {}
                UnpackCount::Default => tuple_values.push(fallback),
                UnpackCount::Exact(count) if count <= MAX_STATIC_UNPACK_TUPLE_VALUES => {
                    tuple_values.extend((0..count).map(|_| fallback.clone()));
                }
                UnpackCount::Star | UnpackCount::Exact(_) => array_values.push(fallback),
            }
        }

        if array_values.is_empty() {
            Type::Tuple(tuple_values)
        } else {
            array_values.extend(tuple_values);
            Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(
                array_values,
            ))))
        }
    }

    fn consume_unpack_modifier(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        while matches!(chars.peek(), Some('_' | '!' | '<' | '>')) {
            chars.next();
        }
    }

    fn consume_unpack_count(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> UnpackCount {
        if matches!(chars.peek(), Some('*')) {
            chars.next();
            return UnpackCount::Star;
        }

        let mut saw_digit = false;
        let mut count = 0usize;
        while let Some(ch) = chars.peek().copied() {
            if !ch.is_ascii_digit() {
                break;
            }
            saw_digit = true;
            count = count
                .saturating_mul(10)
                .saturating_add(ch.to_digit(10).unwrap_or(0) as usize);
            chars.next();
        }
        if saw_digit {
            UnpackCount::Exact(count)
        } else {
            UnpackCount::Default
        }
    }

    fn string_unpack1_result_from_directive(directive: char, count_is_zero: bool) -> Option<Type> {
        if let Some(value_type) = Self::string_unpack_string_directive_result(directive) {
            return Some(value_type);
        }

        if count_is_zero {
            return Some(Type::Nil);
        }

        Self::string_unpack_numeric_directive_result(directive, UnpackCount::Default)
            .map(Self::nilable)
    }

    fn string_unpack_string_directive_result(directive: char) -> Option<Type> {
        if matches!(
            directive,
            'A' | 'a' | 'Z' | 'B' | 'b' | 'H' | 'h' | 'm' | 'M' | 'u' | 'P' | 'p'
        ) {
            return Some(Type::String);
        }

        None
    }

    fn string_unpack_numeric_directive_result(directive: char, count: UnpackCount) -> Option<Type> {
        if matches!(directive, 'D' | 'd' | 'F' | 'f' | 'E' | 'e' | 'G' | 'g') {
            return Some(Type::Float);
        }

        if matches!(
            directive,
            'C' | 'c'
                | 'S'
                | 's'
                | 'L'
                | 'l'
                | 'Q'
                | 'q'
                | 'J'
                | 'j'
                | 'I'
                | 'i'
                | 'n'
                | 'N'
                | 'v'
                | 'V'
                | 'U'
                | 'w'
        ) {
            return (!matches!(count, UnpackCount::Exact(0))).then_some(Type::Integer);
        }

        None
    }
}
