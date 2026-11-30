//! Predicates and counts known from static collection shapes.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_static_predicate_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }

        if method_name == "empty?"
            && call_node
                .arguments()
                .is_none_or(|arguments| arguments.arguments().is_empty())
        {
            if self.static_empty_predicate_has_source_override(receiver_type) {
                return None;
            }
            return Self::static_empty_predicate_type(receiver_type);
        }

        let query_type = match method_name {
            "key?" | "has_key?" | "include?" | "member?"
                if Self::type_is_hash_like(receiver_type) =>
            {
                self.single_positional_arg_type(class_name, call_node, parse_result, scope)?
            }
            "value?" | "has_value?" if Self::type_is_hash_like(receiver_type) => {
                self.single_positional_arg_type(class_name, call_node, parse_result, scope)?
            }
            "include?" | "member?" => {
                self.single_positional_arg_type(class_name, call_node, parse_result, scope)?
            }
            _ => return None,
        };

        match method_name {
            "key?" | "has_key?" | "include?" | "member?"
                if Self::type_is_hash_like(receiver_type) =>
            {
                Some(Self::hash_key_predicate_type(receiver_type, &query_type))
            }
            "value?" | "has_value?" if Self::type_is_hash_like(receiver_type) => {
                Some(Self::hash_value_predicate_type(receiver_type, &query_type))
            }
            "include?" | "member?" => {
                Self::collection_member_predicate_type(receiver_type, &query_type)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_static_cardinality_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }

        let arg_nodes: Vec<Node<'_>> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        match method_name {
            "length" | "size" if arg_nodes.is_empty() => {
                Self::static_cardinality_type(receiver_type)
            }
            "bytesize" if arg_nodes.is_empty() => Self::static_string_bytesize_type(receiver_type),
            "count" if arg_nodes.is_empty() => Self::static_collection_count_type(receiver_type),
            "count" if arg_nodes.len() == 1 => {
                let query_type =
                    self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Self::static_count_argument_type(receiver_type, &query_type)
            }
            _ => None,
        }
    }

    fn static_string_bytesize_type(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::LiteralString(value) => i64::try_from(value.len()).ok().map(Type::LiteralInteger),
            Type::Union(parts) => {
                let resolved: Option<Vec<Type>> = parts
                    .iter()
                    .map(Self::static_string_bytesize_type)
                    .collect();
                resolved.map(Type::from_type_vec_preserve_untyped)
            }
            _ => None,
        }
    }

    fn static_cardinality_type(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::LiteralString(value) => i64::try_from(value.chars().count())
                .ok()
                .map(Type::LiteralInteger),
            Type::Tuple(elems) => i64::try_from(elems.len()).ok().map(Type::LiteralInteger),
            Type::Record(fields) if fields.iter().all(|field| !field.optional) => {
                i64::try_from(fields.len()).ok().map(Type::LiteralInteger)
            }
            Type::Union(parts) => {
                let resolved: Option<Vec<Type>> =
                    parts.iter().map(Self::static_cardinality_type).collect();
                resolved.map(Type::from_type_vec_preserve_untyped)
            }
            _ => None,
        }
    }

    fn static_collection_count_type(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => i64::try_from(elems.len()).ok().map(Type::LiteralInteger),
            Type::Record(fields) if fields.iter().all(|field| !field.optional) => {
                i64::try_from(fields.len()).ok().map(Type::LiteralInteger)
            }
            Type::Union(parts) => {
                let resolved: Option<Vec<Type>> = parts
                    .iter()
                    .map(Self::static_collection_count_type)
                    .collect();
                resolved.map(Type::from_type_vec_preserve_untyped)
            }
            _ => None,
        }
    }

    fn static_count_argument_type(receiver_type: &Type, query_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => Self::static_count_for_elements(elems, query_type),
            Type::Union(parts) => {
                let resolved: Option<Vec<Type>> = parts
                    .iter()
                    .map(|part| Self::static_count_argument_type(part, query_type))
                    .collect();
                resolved.map(Type::from_type_vec_preserve_untyped)
            }
            _ => None,
        }
    }

    fn static_count_for_elements(elements: &[Type], query_type: &Type) -> Option<Type> {
        let mut count = 0i64;
        for elem in elements {
            match Self::static_value_lookup_match(elem, query_type) {
                StaticLookupMatch::Always => count += 1,
                StaticLookupMatch::Never => {}
                StaticLookupMatch::Maybe => return None,
            }
        }
        Some(Type::LiteralInteger(count))
    }

    fn static_value_lookup_match(candidate: &Type, query: &Type) -> StaticLookupMatch {
        let matched = Self::static_lookup_match(candidate, query);
        if matched == StaticLookupMatch::Always && !Self::is_exact_value_type(candidate) {
            StaticLookupMatch::Maybe
        } else {
            matched
        }
    }

    fn is_exact_value_type(ty: &Type) -> bool {
        matches!(
            ty,
            Type::LiteralSymbol(_)
                | Type::LiteralString(_)
                | Type::LiteralInteger(_)
                | Type::True
                | Type::False
                | Type::Nil
        )
    }

    fn single_positional_arg_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let mut args = call_node.arguments()?.arguments().iter();
        let arg = args.next()?;
        if args.next().is_some() {
            return None;
        }
        Some(self.infer_node_type(class_name, &arg, parse_result, scope))
    }

    fn static_empty_predicate_type(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => Some(Self::bool_literal(elems.is_empty())),
            Type::Record(fields) => {
                if fields.iter().any(|field| !field.optional) {
                    Some(Type::False)
                } else if fields.is_empty() {
                    Some(Type::True)
                } else {
                    Some(Type::Bool)
                }
            }
            Type::Union(parts) => {
                let results: Option<Vec<Type>> = parts
                    .iter()
                    .map(Self::static_empty_predicate_type)
                    .collect();
                results.map(Self::predicate_result_union)
            }
            _ => None,
        }
    }

    fn static_empty_predicate_has_source_override(&self, receiver_type: &Type) -> bool {
        match receiver_type {
            Type::Tuple(_) => self.instance_method_has_source_override("Array", "empty?"),
            Type::Record(_) => self.instance_method_has_source_override("Hash", "empty?"),
            Type::Union(parts) => parts
                .iter()
                .any(|part| self.static_empty_predicate_has_source_override(part)),
            _ => false,
        }
    }

    fn hash_key_predicate_type(receiver_type: &Type, query_type: &Type) -> Type {
        match receiver_type {
            Type::Record(fields) => {
                Self::record_fields_static_predicate(fields, query_type, |field| {
                    Self::record_key_type(&field.key)
                })
            }
            Type::Hash(key, _) => {
                let key_type = key.as_deref().cloned().unwrap_or(Type::Untyped);
                Self::open_collection_static_predicate(&key_type, query_type)
            }
            Type::Union(parts) => Self::predicate_result_union(
                parts
                    .iter()
                    .map(|part| Self::hash_key_predicate_type(part, query_type))
                    .collect(),
            ),
            _ => Type::Bool,
        }
    }

    fn hash_value_predicate_type(receiver_type: &Type, query_type: &Type) -> Type {
        match receiver_type {
            Type::Record(fields) => {
                Self::record_fields_static_predicate(fields, query_type, |field| {
                    field.value.clone()
                })
            }
            Type::Hash(_, value) => {
                let value_type = value.as_deref().cloned().unwrap_or(Type::Untyped);
                Self::open_collection_static_predicate(&value_type, query_type)
            }
            Type::Union(parts) => Self::predicate_result_union(
                parts
                    .iter()
                    .map(|part| Self::hash_value_predicate_type(part, query_type))
                    .collect(),
            ),
            _ => Type::Bool,
        }
    }

    fn record_fields_static_predicate(
        fields: &[RecordField],
        query_type: &Type,
        candidate_type: impl Fn(&RecordField) -> Type,
    ) -> Type {
        let mut saw_maybe = false;
        for field in fields {
            match Self::static_lookup_match(&candidate_type(field), query_type) {
                StaticLookupMatch::Always if !field.optional => return Type::True,
                StaticLookupMatch::Always | StaticLookupMatch::Maybe => saw_maybe = true,
                StaticLookupMatch::Never => {}
            }
        }
        if saw_maybe { Type::Bool } else { Type::False }
    }

    fn collection_member_predicate_type(receiver_type: &Type, query_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => Some(Self::static_member_predicate_for_elements(
                elems, query_type,
            )),
            Type::Array(Some(elem)) => {
                Some(Self::open_collection_static_predicate(elem, query_type))
            }
            Type::Union(parts) => {
                let results: Option<Vec<Type>> = parts
                    .iter()
                    .map(|part| Self::collection_member_predicate_type(part, query_type))
                    .collect();
                results.map(Self::predicate_result_union)
            }
            _ => None,
        }
    }

    fn static_member_predicate_for_elements(elements: &[Type], query_type: &Type) -> Type {
        let mut saw_maybe = false;
        for elem in elements {
            match Self::static_lookup_match(elem, query_type) {
                StaticLookupMatch::Always => return Type::True,
                StaticLookupMatch::Maybe => saw_maybe = true,
                StaticLookupMatch::Never => {}
            }
        }
        if saw_maybe { Type::Bool } else { Type::False }
    }

    fn open_collection_static_predicate(candidate_type: &Type, query_type: &Type) -> Type {
        match Self::static_lookup_match(candidate_type, query_type) {
            StaticLookupMatch::Never => Type::False,
            StaticLookupMatch::Always | StaticLookupMatch::Maybe => Type::Bool,
        }
    }

    fn predicate_result_union(results: Vec<Type>) -> Type {
        let mut saw_true = false;
        let mut saw_false = false;
        for result in results {
            match result {
                Type::True => saw_true = true,
                Type::False => saw_false = true,
                Type::Bool => return Type::Bool,
                Type::Union(parts) => {
                    let folded = Self::predicate_result_union(parts);
                    match folded {
                        Type::True => saw_true = true,
                        Type::False => saw_false = true,
                        Type::Bool => return Type::Bool,
                        _ => return Type::Bool,
                    }
                }
                _ => return Type::Bool,
            }
            if saw_true && saw_false {
                return Type::Bool;
            }
        }
        match (saw_true, saw_false) {
            (true, false) => Type::True,
            (false, true) => Type::False,
            _ => Type::Bool,
        }
    }
}
