//! Regexp, MatchData, and `String#scan`.

use crate::inference::*;

#[derive(Clone, Debug, PartialEq, Eq)]
enum MatchDataKey {
    Index(i64),
    Name(String),
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_string_scan_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "scan"
            || !Self::type_is_string_like(receiver_type)
        {
            return None;
        }
        let capture_count =
            self.string_scan_capture_count(call_node, class_name, parse_result, scope)?;
        let match_type = Self::string_scan_match_type(capture_count);

        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            let result = Type::Array(Some(Box::new(match_type)));
            let arg_types =
                self.call_node_positional_arg_types(class_name, call_node, parse_result, scope);
            return self
                .rbs_return_allows_refined_result_inner(
                    receiver_type,
                    "scan",
                    &arg_types,
                    false,
                    &result,
                )
                .then_some(result);
        };

        let param_types = Self::string_scan_block_param_types(
            capture_count,
            Self::block_positional_param_count(&block),
        );
        let (_block_return, control) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        let result = Self::include_optional_control_type(receiver_type.clone(), &control);
        let arg_types =
            self.call_node_positional_arg_types(class_name, call_node, parse_result, scope);
        self.rbs_return_allows_refined_result_inner(
            receiver_type,
            "scan",
            &arg_types,
            true,
            &result,
        )
        .then_some(result)
    }

    pub(in crate::inference) fn string_scan_side_effect_param_types(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        ruby_param_count: usize,
    ) -> Option<Vec<Type>> {
        let capture_count =
            self.string_scan_capture_count(call_node, class_name, parse_result, scope)?;
        Some(Self::string_scan_block_param_types(
            capture_count,
            ruby_param_count,
        ))
    }

    fn string_scan_capture_count(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<usize> {
        let args = call_node.arguments()?;
        let mut arg_iter = args.arguments().iter();
        let pattern = arg_iter.next()?;
        if arg_iter.next().is_some() {
            return None;
        }
        self.string_scan_capture_count_from_pattern(&pattern, class_name, parse_result, scope)
    }

    pub(in crate::inference) fn string_scan_capture_count_from_pattern(
        &mut self,
        pattern: &Node<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<usize> {
        Self::static_scan_pattern_capture_count(pattern).or_else(|| {
            let pattern_type = self.infer_node_type(class_name, pattern, parse_result, scope);
            matches!(pattern_type, Type::String | Type::LiteralString(_)).then_some(0)
        })
    }

    fn static_scan_pattern_capture_count(pattern: &Node<'_>) -> Option<usize> {
        Self::static_scan_pattern_capture_info(pattern).map(|info| info.count)
    }

    fn static_scan_pattern_capture_info(pattern: &Node<'_>) -> Option<StaticRegexpCaptures> {
        match pattern {
            Node::RegularExpressionNode { .. } => {
                let regex = pattern.as_regular_expression_node()?;
                Some(Self::regexp_capture_info(regex.unescaped()))
            }
            Node::StringNode { .. } => Some(StaticRegexpCaptures::default()),
            _ => None,
        }
    }

    pub(in crate::inference) fn string_scan_match_type(capture_count: usize) -> Type {
        if capture_count == 0 {
            Type::String
        } else {
            Type::Tuple(vec![Self::nilable(Type::String); capture_count])
        }
    }

    fn string_scan_block_param_types(capture_count: usize, ruby_param_count: usize) -> Vec<Type> {
        if capture_count == 0 {
            return vec![Type::String];
        }
        let capture_type = Self::nilable(Type::String);
        if ruby_param_count >= 2 {
            let mut params = vec![capture_type; capture_count];
            while params.len() < ruby_param_count {
                params.push(Type::Untyped);
            }
            params
        } else {
            vec![Type::Tuple(vec![capture_type; capture_count])]
        }
    }

    pub(in crate::inference) fn resolve_regexp_match_call(
        &mut self,
        class_name: &str,
        receiver_node: &Node<'_>,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "match" {
            return None;
        }

        let capture_info = self.match_call_capture_info(
            receiver_node,
            receiver_type,
            call_node,
            class_name,
            parse_result,
            scope,
        )?;
        let match_type = Self::match_data_type(&capture_info);
        let rbs_call_arg_types =
            self.call_node_positional_arg_types(class_name, call_node, parse_result, scope);
        let rbs_has_block = call_node.block().is_some();

        if let Some(sym_name) = Self::block_argument_symbol_name(call_node) {
            let mapped = self.resolve_symbol_proc_return_type(&match_type, &sym_name);
            let result = Self::nilable(mapped);
            return self
                .rbs_return_allows_refined_result_inner(
                    receiver_type,
                    "match",
                    &rbs_call_arg_types,
                    rbs_has_block,
                    &result,
                )
                .then_some(result);
        }

        if let Some(block_raw) = call_node.block() {
            let block = block_raw.as_block_node()?;
            let (block_return, control) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                &[match_type],
                parse_result,
                scope,
            );
            let result = Self::include_optional_control_type(Self::nilable(block_return), &control);
            return self
                .rbs_return_allows_refined_result_inner(
                    receiver_type,
                    "match",
                    &rbs_call_arg_types,
                    rbs_has_block,
                    &result,
                )
                .then_some(result);
        }

        let result = Self::nilable(match_type);
        self.rbs_return_allows_refined_result_inner(
            receiver_type,
            "match",
            &rbs_call_arg_types,
            rbs_has_block,
            &result,
        )
        .then_some(result)
    }

    fn match_call_capture_info(
        &mut self,
        receiver_node: &Node<'_>,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<StaticRegexpCaptures> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        if Self::type_is_string_or_symbol_like(receiver_type) {
            if !(1..=2).contains(&arg_nodes.len()) {
                return None;
            }
            return self.match_pattern_capture_info(&arg_nodes[0], class_name, parse_result, scope);
        }

        if Self::type_is_regexp_like(receiver_type) {
            if !(1..=2).contains(&arg_nodes.len()) {
                return None;
            }
            return Self::static_match_pattern_capture_info(receiver_node);
        }

        None
    }

    fn match_pattern_capture_info(
        &mut self,
        pattern: &Node<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<StaticRegexpCaptures> {
        Self::static_match_pattern_capture_info(pattern).or_else(|| {
            let pattern_type = self.infer_node_type(class_name, pattern, parse_result, scope);
            matches!(pattern_type, Type::String | Type::LiteralString(_))
                .then(StaticRegexpCaptures::default)
        })
    }

    fn static_match_pattern_capture_info(pattern: &Node<'_>) -> Option<StaticRegexpCaptures> {
        Self::static_scan_pattern_capture_info(pattern)
    }

    fn type_is_string_or_symbol_like(ty: &Type) -> bool {
        match ty {
            Type::String | Type::LiteralString(_) | Type::Symbol | Type::LiteralSymbol(_) => true,
            Type::Union(parts) => parts.iter().all(Self::type_is_string_or_symbol_like),
            _ => false,
        }
    }

    pub(in crate::inference) fn type_is_regexp_like(ty: &Type) -> bool {
        match ty {
            Type::Class(name) => Self::class_name_base(name) == "Regexp",
            Type::Union(parts) => parts.iter().all(Self::type_is_regexp_like),
            _ => false,
        }
    }

    pub(in crate::inference) fn match_data_type(capture_info: &StaticRegexpCaptures) -> Type {
        let captures = Type::Tuple(vec![Self::nilable(Type::String); capture_info.count]);
        if capture_info.names.is_empty() {
            Type::Generic {
                base: Sym::new("MatchData"),
                args: vec![captures].into(),
            }
        } else {
            let names = Type::Tuple(
                capture_info
                    .names
                    .iter()
                    .map(|name| Type::LiteralSymbol(Sym::new(name)))
                    .collect(),
            );
            Type::Generic {
                base: Sym::new("MatchData"),
                args: vec![captures, names].into(),
            }
        }
    }

    pub(in crate::inference) fn match_data_capture_types(
        receiver_type: &Type,
    ) -> Option<Vec<Type>> {
        if Self::nominal_base_name(receiver_type) != Some("MatchData") {
            return None;
        }
        let args = Self::extract_type_args(receiver_type);
        match args.first() {
            Some(Type::Tuple(captures)) => Some(captures.clone()),
            _ => None,
        }
    }

    fn match_data_capture_names(receiver_type: &Type) -> Vec<String> {
        if Self::nominal_base_name(receiver_type) != Some("MatchData") {
            return Vec::new();
        }
        let args = Self::extract_type_args(receiver_type);
        match args.get(1) {
            Some(Type::Tuple(names)) => names
                .iter()
                .filter_map(|name| match name {
                    Type::LiteralSymbol(name) => Some(name.to_string()),
                    Type::LiteralString(name) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    pub(in crate::inference) fn resolve_match_data_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match receiver_type {
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_match_data_call(
                            class_name,
                            part,
                            call_node,
                            method_name,
                            parse_result,
                            scope,
                        )
                    })
                    .collect();
                return (!resolved.is_empty())
                    .then(|| Type::from_type_vec_preserve_untyped(resolved));
            }
            _ if Self::nominal_base_name(receiver_type) == Some("MatchData") => {}
            _ => return None,
        }

        if call_node.block().is_some() {
            return None;
        }

        let captures = Self::match_data_capture_types(receiver_type)?;
        let names = Self::match_data_capture_names(receiver_type);
        match method_name {
            "captures" | "deconstruct" if call_node.arguments().is_none() => {
                Some(Type::Tuple(captures))
            }
            "named_captures" if call_node.arguments().is_none() => {
                Some(Self::match_data_named_captures_type(&names))
            }
            "names" if call_node.arguments().is_none() => Some(Type::Tuple(
                names
                    .iter()
                    .map(|name| Type::LiteralString(name.clone()))
                    .collect(),
            )),
            "to_a" if call_node.arguments().is_none() => {
                let mut slots = vec![Type::String];
                slots.extend(captures);
                Some(Type::Tuple(slots))
            }
            "values_at" => {
                let keys =
                    self.call_match_data_literal_keys(class_name, call_node, parse_result, scope)?;
                Some(Self::match_data_values_at_result(&captures, &names, &keys)?)
            }
            "[]" => self.resolve_match_data_index_call(
                class_name,
                call_node,
                parse_result,
                scope,
                &captures,
                &names,
            ),
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_regexp_last_match_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if method_name != "last_match"
            || !matches!(receiver_type, Type::Singleton(name) if name == "Regexp")
            || call_node.block().is_some()
        {
            return None;
        }

        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        match arg_nodes.as_slice() {
            [] => Some(Self::nilable(Type::Class(Sym::new("MatchData")))),
            [arg] => {
                self.infer_node_type(class_name, arg, parse_result, scope);
                Some(Self::nilable(Type::String))
            }
            _ => None,
        }
    }

    fn resolve_match_data_index_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        captures: &[Type],
        names: &[String],
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        match arg_nodes.as_slice() {
            [index] => {
                let key = self.infer_match_data_key(class_name, index, parse_result, scope)?;
                Self::match_data_static_key_result(captures, names, &key)
            }
            [start, length] => {
                let start_type = self.infer_node_type(class_name, start, parse_result, scope);
                let length_type = self.infer_node_type(class_name, length, parse_result, scope);
                let (Type::LiteralInteger(start), Type::LiteralInteger(length)) =
                    (start_type, length_type)
                else {
                    return None;
                };
                Some(Self::match_data_static_slice_result(
                    captures, start, length,
                ))
            }
            _ => None,
        }
    }

    fn call_match_data_literal_keys(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<MatchDataKey>> {
        let args = call_node.arguments()?;
        args.arguments()
            .iter()
            .map(|arg| self.infer_match_data_key(class_name, &arg, parse_result, scope))
            .collect()
    }

    fn infer_match_data_key(
        &mut self,
        class_name: &str,
        key: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<MatchDataKey> {
        match self.infer_node_type(class_name, key, parse_result, scope) {
            Type::LiteralInteger(index) => Some(MatchDataKey::Index(index)),
            Type::LiteralSymbol(name) => Some(MatchDataKey::Name(name.to_string())),
            Type::LiteralString(name) => Some(MatchDataKey::Name(name.clone())),
            _ => None,
        }
    }

    fn match_data_values_at_result(
        captures: &[Type],
        names: &[String],
        keys: &[MatchDataKey],
    ) -> Option<Type> {
        let mut values = Vec::new();
        for key in keys {
            values.push(Self::match_data_static_key_result(captures, names, key)?);
        }
        Some(Type::Tuple(values))
    }

    fn match_data_static_key_result(
        captures: &[Type],
        names: &[String],
        key: &MatchDataKey,
    ) -> Option<Type> {
        match key {
            MatchDataKey::Index(index) => {
                Some(Self::match_data_static_index_result(captures, *index))
            }
            MatchDataKey::Name(name) => names
                .iter()
                .any(|known| known == name)
                .then(|| Self::nilable(Type::String)),
        }
    }

    fn match_data_named_captures_type(names: &[String]) -> Type {
        if names.is_empty() {
            return Type::Hash(
                Some(Box::new(Type::String)),
                Some(Box::new(Self::nilable(Type::String))),
            );
        }
        Type::Record(
            names
                .iter()
                .map(|name| RecordField {
                    key: RecordKey::String(name.clone()),
                    value: Self::nilable(Type::String),
                    optional: false,
                })
                .collect(),
        )
    }

    fn match_data_static_index_result(captures: &[Type], index: i64) -> Type {
        let slots = Self::match_data_slots(captures);
        Self::tuple_fetch_index(&Type::LiteralInteger(index), slots.len())
            .map(|idx| slots[idx].clone())
            .unwrap_or(Type::Nil)
    }

    fn match_data_static_slice_result(captures: &[Type], start: i64, length: i64) -> Type {
        if length < 0 {
            return Type::Nil;
        }
        let slots = Self::match_data_slots(captures);
        let Some(start) = Self::match_data_slice_start(start, slots.len()) else {
            return Type::Nil;
        };
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let end = start.saturating_add(length).min(slots.len());
        Type::Tuple(slots[start..end].to_vec())
    }

    fn match_data_slice_start(index: i64, len: usize) -> Option<usize> {
        let normalized = if index < 0 {
            i64::try_from(len).ok()?.checked_add(index)?
        } else {
            index
        };
        let normalized = usize::try_from(normalized).ok()?;
        (normalized <= len).then_some(normalized)
    }

    fn match_data_slots(captures: &[Type]) -> Vec<Type> {
        let mut slots = Vec::with_capacity(captures.len() + 1);
        slots.push(Type::String);
        slots.extend(captures.iter().cloned());
        slots
    }

    fn regexp_capture_info(pattern: &[u8]) -> StaticRegexpCaptures {
        let mut captures = StaticRegexpCaptures::default();
        let mut escaped = false;
        let mut in_character_class = false;
        let mut i = 0;
        while i < pattern.len() {
            let byte = pattern[i];
            if escaped {
                escaped = false;
                i += 1;
                continue;
            }
            if byte == b'\\' {
                escaped = true;
                i += 1;
                continue;
            }
            if in_character_class {
                if byte == b']' {
                    in_character_class = false;
                }
                i += 1;
                continue;
            }
            match byte {
                b'[' => {
                    in_character_class = true;
                    i += 1;
                }
                b'(' => {
                    if Self::regexp_group_is_capturing(pattern, i) {
                        captures.count += 1;
                        if let Some(name) = Self::regexp_named_capture_name(pattern, i)
                            && !captures.names.iter().any(|known| known == &name)
                        {
                            captures.names.push(name);
                        }
                    }
                    i += 1;
                }
                _ => i += 1,
            }
        }
        captures
    }

    fn regexp_group_is_capturing(pattern: &[u8], open_index: usize) -> bool {
        if pattern.get(open_index + 1) != Some(&b'?') {
            return true;
        }
        match pattern.get(open_index + 2).copied() {
            Some(b'<') => !matches!(pattern.get(open_index + 3), Some(b'=') | Some(b'!')),
            Some(b'\'') => true,
            _ => false,
        }
    }

    fn regexp_named_capture_name(pattern: &[u8], open_index: usize) -> Option<String> {
        match pattern.get(open_index + 2).copied() {
            Some(b'<') if !matches!(pattern.get(open_index + 3), Some(b'=') | Some(b'!')) => {
                Self::regexp_capture_name_until(pattern, open_index + 3, b'>')
            }
            Some(b'\'') => Self::regexp_capture_name_until(pattern, open_index + 3, b'\''),
            _ => None,
        }
    }

    fn regexp_capture_name_until(pattern: &[u8], start: usize, terminator: u8) -> Option<String> {
        let end = pattern[start..]
            .iter()
            .position(|byte| *byte == terminator)
            .map(|offset| start + offset)?;
        if end == start {
            return None;
        }
        std::str::from_utf8(&pattern[start..end])
            .ok()
            .map(ToString::to_string)
    }
}
