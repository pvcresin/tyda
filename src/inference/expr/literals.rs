//! Array, hash, range, and string literals.

use crate::inference::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnpackCount {
    Default,
    Exact(usize),
    Star,
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_array_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let array_node = node.as_array_node().expect("must be ArrayNode");
        let elements: Vec<_> = array_node.elements().iter().collect();

        if elements.is_empty() {
            return Type::Tuple(Vec::new());
        }

        if let Some(parts) =
            self.infer_splat_element_parts(class_name, &elements, parse_result, scope)
        {
            return self.splat_array_capped(parts);
        }
        let elems: Vec<Type> = elements
            .iter()
            .map(|elem| self.infer_node_type(class_name, elem, parse_result, scope))
            .collect();
        if let Some(correlated) = Self::correlated_tuple_from_local_reads(scope, &elements)
            && Self::tuple_fits_complexity(&elems)
        {
            return correlated;
        }
        Self::cap_tuple_complexity(elems)
    }

    /// Elements with a splat as splat parts: `[a, *xs, b]` splats `[a]`, `xs`, and `[b]`.
    /// `None` when no element is a splat.
    pub(in crate::inference) fn infer_splat_element_parts(
        &mut self,
        class_name: &str,
        elements: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        if !elements
            .iter()
            .any(|elem| matches!(elem, Node::SplatNode { .. }))
        {
            return None;
        }
        let mut parts: Vec<Type> = Vec::new();
        let mut fixed: Vec<Type> = Vec::new();
        for elem in elements {
            if let Some(splat) = elem.as_splat_node() {
                if !fixed.is_empty() {
                    parts.push(Type::Tuple(std::mem::take(&mut fixed)));
                }
                parts.push(
                    splat
                        .expression()
                        .map(|expr| self.infer_node_type(class_name, &expr, parse_result, scope))
                        .unwrap_or(Type::Untyped),
                );
            } else {
                fixed.push(self.infer_node_type(class_name, elem, parse_result, scope));
            }
        }
        if !fixed.is_empty() {
            parts.push(Type::Tuple(fixed));
        }
        Some(parts)
    }

    pub(in crate::inference) fn splat_array_capped(&mut self, parts: Vec<Type>) -> Type {
        match self.splat_array(parts) {
            Type::Tuple(elems) => Self::cap_tuple_complexity(elems),
            other => other,
        }
    }

    fn tuple_fits_complexity(elems: &[Type]) -> bool {
        elems.iter().map(Self::type_complexity).sum::<usize>() < Self::TUPLE_PUSH_COMPLEXITY_LIMIT
    }

    /// A literal too complex to keep its exact shape degrades to `Array[union]`.
    fn cap_tuple_complexity(elems: Vec<Type>) -> Type {
        if Self::tuple_fits_complexity(&elems) {
            Type::Tuple(elems)
        } else {
            Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(elems))))
        }
    }

    fn correlated_tuple_from_local_reads(scope: &Scope, elements: &[Node<'_>]) -> Option<Type> {
        let correlated = scope.exclusive_local_alts.as_ref()?;
        if elements.len() < 2 {
            return None;
        }
        let mut names = Vec::with_capacity(elements.len());
        for elem in elements {
            let read = elem.as_local_variable_read_node()?;
            names.push(String::from_utf8_lossy(read.name().as_slice()).into_owned());
        }
        let positions: Vec<Option<usize>> =
            names.iter().map(|name| correlated.index_of(name)).collect();
        if positions.iter().flatten().count() < 2 {
            return None;
        }
        let tuples = correlated
            .worlds
            .iter()
            .map(|world| {
                names
                    .iter()
                    .zip(&positions)
                    .map(|(name, position)| match position {
                        Some(index) => Some(world[*index].clone()),
                        None => scope.get(name).cloned(),
                    })
                    .collect::<Option<Vec<Type>>>()
                    .map(Type::Tuple)
            })
            .collect::<Option<Vec<Type>>>()?;
        Some(Type::from_type_vec_preserve_untyped(tuples))
    }

    pub(in crate::inference) fn infer_range_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let range_node = node.as_range_node().expect("must be RangeNode");
        let left_ty = range_node
            .left()
            .filter(|left| !matches!(left, Node::ErrorRecoveryNode { .. }))
            .map(|left| self.infer_node_type(class_name, &left, parse_result, scope));
        let right_ty = range_node
            .right()
            .filter(|right| !matches!(right, Node::ErrorRecoveryNode { .. }))
            .map(|right| self.infer_node_type(class_name, &right, parse_result, scope));

        let inner = match (left_ty.as_ref(), right_ty.as_ref()) {
            (Some(left), Some(right)) => {
                let left = Self::range_endpoint_name(left);
                let right = Self::range_endpoint_name(right);
                match (left, right) {
                    (Some(left), Some(right)) if left == right => Some(left),
                    _ => None,
                }
            }
            // Endless (`1..`) / beginless (`..10`) ranges: the element type is the present endpoint's type.
            // The absent endpoint being `nil` is a property of `#begin`/`#end`, not of the iterated elements, so it must NOT leak a `?` into the element type (`(1..)` is `Range[Integer]`, not `Range[Integer?]`).
            (Some(ty), None) | (None, Some(ty)) => Self::range_endpoint_name(ty),
            (None, None) => None,
        };

        if let Some(inner) = inner {
            return Type::Generic {
                base: Sym::new("Range"),
                args: vec![Self::parse_type_string(&inner)].into(),
            };
        }
        // An endpoint given by a parameter (`1..limit`) is known once the callers are.
        let is_param = |ty: &Type| matches!(ty, Type::ParamRef(_) | Type::KeywordParamRef(_));
        let known_and_param = match (&left_ty, &right_ty) {
            (Some(left), Some(right)) if is_param(right) => Some((left, right)),
            (Some(left), Some(right)) if is_param(left) => Some((right, left)),
            _ => None,
        };
        if let Some((known, deferred)) = known_and_param
            && let Some(known) = Self::range_endpoint_name(known)
        {
            return Type::Generic {
                base: Sym::new("Range"),
                args: vec![Type::from_type_vec(vec![
                    Self::parse_type_string(&known),
                    (*deferred).clone(),
                ])]
                .into(),
            };
        }
        Type::Class(Sym::new("Range"))
    }

    pub(in crate::inference) fn infer_hash_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let hash_node = node.as_hash_node().expect("must be HashNode");
        let elements: Vec<_> = hash_node.elements().iter().collect();

        if elements.is_empty() {
            return Type::Hash(Some(Box::new(Type::Untyped)), Some(Box::new(Type::Untyped)));
        }

        let mut all_static_keys = true;
        let preserve_record_shape = elements.len() <= Self::MAX_PRECISE_RECORD_LITERAL_FIELDS;
        if !preserve_record_shape {
            crate::guard_stats::hit(crate::guard_stats::Guard::RecordLiteralFields);
        }
        let mut record_fields: Vec<RecordField> = Vec::new();
        let mut key_types = Vec::new();
        let mut value_types = Vec::new();

        for elem in &elements {
            if let Node::AssocNode { .. } = elem {
                let assoc = elem.as_assoc_node().expect("must be AssocNode");
                let key = assoc.key();
                let value = assoc.value();

                let val_type = if preserve_record_shape {
                    self.infer_node_type(class_name, &value, parse_result, scope)
                } else {
                    Self::widened_static_literal_node_type(&value).unwrap_or_else(|| {
                        self.infer_node_type(class_name, &value, parse_result, scope)
                            .widen()
                    })
                };

                if preserve_record_shape {
                    match &key {
                        Node::SymbolNode { .. } => {
                            let sym = key.as_symbol_node().expect("must be SymbolNode");
                            let key_name = String::from_utf8_lossy(sym.unescaped()).to_string();
                            Self::upsert_record_field(
                                &mut record_fields,
                                RecordField {
                                    key: RecordKey::Symbol(key_name),
                                    value: val_type.clone(),
                                    optional: false,
                                },
                            );
                        }
                        Node::StringNode { .. } => {
                            let str_node = key.as_string_node().expect("must be StringNode");
                            let key_str = String::from_utf8_lossy(str_node.unescaped()).to_string();
                            Self::upsert_record_field(
                                &mut record_fields,
                                RecordField {
                                    key: RecordKey::String(key_str),
                                    value: val_type.clone(),
                                    optional: false,
                                },
                            );
                        }
                        _ => {
                            all_static_keys = false;
                        }
                    }
                } else if !matches!(key, Node::SymbolNode { .. } | Node::StringNode { .. }) {
                    all_static_keys = false;
                }

                let key_type = if preserve_record_shape {
                    self.infer_node_type(class_name, &key, parse_result, scope)
                } else {
                    Self::widened_static_literal_node_type(&key).unwrap_or_else(|| {
                        self.infer_node_type(class_name, &key, parse_result, scope)
                            .widen()
                    })
                };
                Type::merge_into_vec(&mut key_types, key_type);
                Type::merge_into_vec(&mut value_types, val_type);
            } else if let Node::AssocSplatNode { .. } = elem {
                // `{ **other, k: v }` merges `other`'s entries. A record splat keeps the exact shape (last-wins on key collisions);
                // a dynamic hash splat contributes its key/value types but drops the exact shape;
                let assoc = elem.as_assoc_splat_node().expect("must be AssocSplatNode");
                let splatted = assoc.value().map(|v| {
                    let ty = self.infer_node_type(class_name, &v, parse_result, scope);
                    self.try_resolve_receiver_inline(class_name, &ty)
                });
                match splatted {
                    Some(Type::Record(fields)) => {
                        for field in fields {
                            let key_type = Self::record_key_type(&field.key);
                            Type::merge_into_vec(&mut key_types, key_type);
                            Type::merge_into_vec(&mut value_types, field.value.clone());
                            if preserve_record_shape {
                                Self::upsert_record_field(&mut record_fields, field);
                            } else {
                                all_static_keys = false;
                            }
                        }
                    }
                    Some(Type::Hash(key, value)) => {
                        all_static_keys = false;
                        if let Some(k) = key {
                            Type::merge_into_vec(&mut key_types, *k);
                        }
                        if let Some(v) = value {
                            Type::merge_into_vec(&mut value_types, *v);
                        }
                    }
                    _ => {
                        all_static_keys = false;
                        Type::merge_into_vec(&mut key_types, Type::Untyped);
                        Type::merge_into_vec(&mut value_types, Type::Untyped);
                    }
                }
            } else {
                all_static_keys = false;
            }
        }

        if all_static_keys && !record_fields.is_empty() {
            Type::Record(record_fields)
        } else {
            let k = Type::from_type_vec(key_types);
            let v = Type::from_type_vec(value_types);
            Type::Hash(Some(Box::new(k)), Some(Box::new(v)))
        }
    }

    pub(in crate::inference) fn infer_interpolated_string_type(
        &mut self,
        class_name: &str,
        parts: ruby_prism::NodeList<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        self.infer_interpolated_literal_values(class_name, parts, parse_result, scope)
            .map(|values| {
                Type::from_type_vec(values.into_iter().map(Type::LiteralString).collect())
            })
            .unwrap_or(Type::String)
    }

    pub(in crate::inference) fn is_heredoc_interpolated_string(
        node: &ruby_prism::InterpolatedStringNode<'_>,
    ) -> bool {
        node.opening_loc()
            .is_some_and(|loc| loc.as_slice().starts_with(b"<<"))
    }

    pub(in crate::inference) fn infer_interpolated_symbol_type(
        &mut self,
        class_name: &str,
        parts: ruby_prism::NodeList<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        self.infer_interpolated_literal_values(class_name, parts, parse_result, scope)
            .filter(|values| values.iter().all(|value| Self::is_bare_symbol_name(value)))
            .map(|values| {
                Type::from_type_vec(
                    values
                        .into_iter()
                        .map(|value| Type::LiteralSymbol(Sym::new(value)))
                        .collect(),
                )
            })
            .unwrap_or(Type::Symbol)
    }

    pub(in crate::inference) fn is_bare_symbol_name(value: &str) -> bool {
        let mut chars = value.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !(first == '_' || first.is_ascii_alphabetic()) {
            return false;
        }
        let mut saw_suffix = false;
        for ch in chars {
            if ch == '?' || ch == '!' || ch == '=' {
                saw_suffix = true;
                continue;
            }
            if saw_suffix || !(ch == '_' || ch.is_ascii_alphanumeric()) {
                return false;
            }
        }
        true
    }

    pub(in crate::inference) fn infer_interpolated_literal_values(
        &mut self,
        class_name: &str,
        parts: ruby_prism::NodeList<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<String>> {
        let mut variants = Some(vec![String::new()]);
        for part in parts.iter() {
            let part_type =
                self.infer_interpolated_part_value_type(class_name, &part, parse_result, scope);
            let part_type = self.registry.resolve_deferred_refs_for_context_owned(
                class_name,
                scope.singleton_dispatch,
                part_type,
            );
            let Some(current) = variants.take() else {
                continue;
            };
            let Some(part_values) = Self::interpolation_string_values(&part_type) else {
                variants = None;
                continue;
            };
            let Some(next_len) = current.len().checked_mul(part_values.len()) else {
                variants = None;
                continue;
            };
            if next_len > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                variants = None;
                continue;
            }
            let mut next = Vec::with_capacity(next_len);
            for prefix in &current {
                for suffix in &part_values {
                    let mut value = String::with_capacity(prefix.len() + suffix.len());
                    value.push_str(prefix);
                    value.push_str(suffix);
                    next.push(value);
                }
            }
            next.sort();
            next.dedup();
            variants = Some(next);
        }
        variants.filter(|values| !values.is_empty())
    }

    pub(in crate::inference) fn infer_interpolated_part(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let _ = self.infer_interpolated_part_value_type(class_name, node, parse_result, scope);
    }

    fn infer_interpolated_part_value_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        match node {
            Node::EmbeddedStatementsNode { .. } => {
                let embedded = node
                    .as_embedded_statements_node()
                    .expect("must be EmbeddedStatementsNode");
                let mut last = Type::Nil;
                if let Some(statements) = embedded.statements() {
                    for stmt in statements.body().iter() {
                        last = self.infer_node_type(class_name, &stmt, parse_result, scope);
                    }
                }
                last
            }
            Node::EmbeddedVariableNode { .. } => {
                let embedded = node
                    .as_embedded_variable_node()
                    .expect("must be EmbeddedVariableNode");
                self.infer_node_type(class_name, &embedded.variable(), parse_result, scope)
            }
            _ => self.infer_node_type(class_name, node, parse_result, scope),
        }
    }

    fn interpolation_string_values(ty: &Type) -> Option<Vec<String>> {
        let mut values = match ty {
            Type::LiteralInteger(value) => vec![value.to_string()],
            Type::LiteralString(value) => vec![value.clone()],
            Type::LiteralSymbol(value) => vec![value.to_string()],
            Type::True => vec!["true".to_string()],
            Type::False => vec!["false".to_string()],
            Type::Bool => vec!["false".to_string(), "true".to_string()],
            Type::Nil => vec![String::new()],
            Type::Union(parts) => {
                let mut values = Vec::new();
                for part in parts {
                    values.extend(Self::interpolation_string_values(part)?);
                    if values.len() > Self::MAX_INTERPOLATED_LITERAL_VARIANTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::LiteralVariants);
                        return None;
                    }
                }
                values
            }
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
