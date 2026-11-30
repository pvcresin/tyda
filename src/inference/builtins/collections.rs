//! Element types shared by collection methods.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn extract_element_type(ty: &Type) -> Type {
        match ty {
            Type::Array(Some(inner)) => *inner.clone(),
            Type::Tuple(elems) => Type::from_type_vec(elems.clone()),
            Type::Class(_) | Type::Generic { .. } => {
                if let Some(elem) = Self::active_record_relation_element_type(ty) {
                    return elem;
                }
                if matches!(ty, Type::Class(name) if name == "Enumerator::ArithmeticSequence") {
                    return Type::Class(Sym::new("Numeric"));
                }
                if matches!(
                    Self::nominal_base_name(ty),
                    Some("Enumerator" | "Enumerator::Lazy" | "Enumerator::Chain" | "Range" | "Set")
                ) && let Some(first) = Self::extract_type_args(ty).into_iter().next()
                {
                    return first;
                }
                Type::Untyped
            }
            _ => Type::Untyped,
        }
    }

    pub(in crate::inference) fn static_tuple_row_element_type(
        receiver_type: &Type,
    ) -> Option<Type> {
        let rows = Self::static_array_elements(receiver_type)?;
        Self::tuple_rows_element_type(&rows)
    }

    pub(in crate::inference) fn tuple_rows_element_type(rows: &[Type]) -> Option<Type> {
        if rows.is_empty() {
            return None;
        }
        if !rows.iter().all(|row| matches!(row, Type::Tuple(_))) {
            return None;
        }

        let max_len = rows
            .iter()
            .filter_map(|row| match row {
                Type::Tuple(slots) => Some(slots.len()),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let mut merged_slots = Vec::with_capacity(max_len);
        for index in 0..max_len {
            let mut slot_types = Vec::new();
            for row in rows {
                if let Type::Tuple(slots) = row {
                    let slot = slots.get(index).cloned().unwrap_or(Type::Nil);
                    Type::merge_into_vec(&mut slot_types, slot);
                }
            }
            merged_slots.push(Type::from_type_vec_preserve_untyped(slot_types));
        }
        Some(Type::Tuple(merged_slots))
    }

    pub(in crate::inference) fn array_block_param_types(
        receiver_type: &Type,
        elem_type: &Type,
        ruby_param_count: usize,
    ) -> Vec<Type> {
        if ruby_param_count >= 2
            && let Some(row_type) = Self::static_tuple_row_element_type(receiver_type)
            && let Some(params) =
                Self::destructure_single_block_param_type(&row_type, ruby_param_count)
        {
            return params;
        }
        if ruby_param_count >= 2
            && let Some(params) =
                Self::destructure_single_block_param_type(elem_type, ruby_param_count)
        {
            return params;
        }
        vec![elem_type.clone()]
    }

    /// A user class `include Enumerable` carries no element type arg, so the element type
    /// comes from the class's own `each` yields.
    pub(in crate::inference) fn seed_source_each_elem_type_var(
        &self,
        receiver_class: &str,
        vars: &mut HashMap<String, Type>,
    ) {
        if !Self::enumerable_elem_type_var_bound(vars)
            && let Some(elem) = self.enumerable_elem_from_class_each(receiver_class)
        {
            Self::insert_enumerable_elem_type_vars(vars, elem);
        }
    }

    fn enumerable_elem_from_class_each(&self, class_name: &str) -> Option<Type> {
        let meta = self
            .registry
            .lookup_method_block_meta(class_name, "each", false)?;
        match meta.yield_param_types.as_slice() {
            [] => None,
            [single] => Some(single.clone()),
            many => Some(Type::Tuple(many.to_vec())),
        }
    }

    pub(in crate::inference) fn enumerable_element_type(ty: &Type) -> Type {
        match ty {
            Type::Hash(_, _) | Type::Record(_) => {
                let (key_type, value_type) = Self::exact_key_value_types_of(ty);
                Type::Tuple(vec![key_type, value_type])
            }
            _ => Self::extract_type_args(ty)
                .into_iter()
                .next()
                .unwrap_or_else(|| Self::extract_element_type(ty)),
        }
    }

    pub(in crate::inference) fn enumerator_type(yield_type: Type, return_type: &Type) -> Type {
        Type::Generic {
            base: Sym::new("Enumerator"),
            args: vec![yield_type, return_type.clone()].into(),
        }
    }

    pub(in crate::inference) fn enumerable_window_enumerator_type(
        receiver_type: &Type,
        method_name: &str,
        window_size: Option<usize>,
    ) -> Type {
        let yield_type =
            Self::enumerable_window_yield_type(receiver_type, method_name, window_size);
        Self::enumerator_type(yield_type, receiver_type)
    }

    fn enumerable_window_yield_type(
        receiver_type: &Type,
        method_name: &str,
        window_size: Option<usize>,
    ) -> Type {
        if method_name == "each_slice"
            && let Type::Tuple(elems) = receiver_type
            && let Some(window_size) = window_size.filter(|size| *size > 0)
        {
            return Self::tuple_slice_yield_type(elems, window_size);
        }
        if let Some(window_size) = window_size
            && let Some(types) = Self::exact_tuple_window_block_param_types(
                receiver_type,
                method_name,
                window_size,
                window_size,
            )
        {
            return Type::Tuple(types);
        }

        let elem_type = Self::enumerable_element_type(receiver_type);
        Type::Array(Some(Box::new(elem_type)))
    }

    /// The last slice is shorter when the size does not divide the tuple, so it is a
    /// tuple of its own rather than a full slice with `nil` slots.
    fn tuple_slice_yield_type(elems: &[Type], window_size: usize) -> Type {
        let full_count = elems.len() / window_size;
        let mut slices = Vec::with_capacity(2);
        if full_count > 0 {
            slices.push(Type::Tuple(
                (0..window_size)
                    .map(|position| {
                        Self::union_preserving_array_shapes(
                            (0..full_count)
                                .map(|slice| elems[slice * window_size + position].clone())
                                .collect(),
                        )
                    })
                    .collect(),
            ));
        }
        let rest = &elems[full_count * window_size..];
        if !rest.is_empty() {
            slices.push(Type::Tuple(rest.to_vec()));
        }
        Self::union_preserving_array_shapes(slices)
    }

    pub(in crate::inference) fn rebuild_array_with_elem(
        receiver_type: &Type,
        elem_type: &Type,
    ) -> Type {
        match receiver_type {
            Type::Array(_) | Type::Tuple(_) => Type::Array(Some(Box::new(elem_type.clone()))),
            // Non-Array enumerables (Range/Set/Enumerator) yield an Array from `select`/`reject`/`filter`, so rebuild as `Array[elem]` instead of echoing the receiver (which left `(1..10).select(&:even?)` typed as `Range[Integer]`).
            // Hash is `Type::Hash`/`Record`, not a nominal type, so it still falls through and keeps its own shape.
            _ if Self::is_array_yielding_enumerable_class(receiver_type) => {
                Type::Array(Some(Box::new(elem_type.clone())))
            }
            _ => receiver_type.clone(),
        }
    }

    pub(in crate::inference) fn is_array_yielding_enumerable_class(ty: &Type) -> bool {
        matches!(
            Self::nominal_base_name(ty),
            Some("Range" | "Set" | "Enumerator" | "Enumerator::Lazy" | "Enumerator::Chain")
        )
    }

    pub(in crate::inference) fn compacted_array_type(receiver_type: &Type) -> Type {
        let compacted = Self::strip_nil_from_array(receiver_type);
        let elem_type = Self::extract_element_type(&compacted);
        Self::rebuild_array_with_elem(&compacted, &elem_type)
    }

    pub(in crate::inference) fn compact_bang_call_result(receiver_type: &Type) -> Type {
        Self::compacted_array_type(receiver_type).union_with(Type::Nil)
    }

    pub(in crate::inference) fn resolve_array_mutating_identity_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::is_array_mutating_identity_method(method_name) {
            return None;
        }
        let block = call_node.block()?.as_block_node()?;
        let elem_type = Self::extract_element_type(receiver_type);
        let param_types = if method_name == "sort!" {
            vec![elem_type.clone(), elem_type]
        } else {
            vec![elem_type]
        };
        let (_, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        let result = Self::array_mutating_identity_call_result(receiver_type, method_name)?;
        let result = Self::include_optional_control_type(result, &control_type);
        let arg_types =
            self.call_node_positional_arg_types(class_name, call_node, parse_result, scope);
        self.rbs_return_allows_refined_result_inner(
            receiver_type,
            method_name,
            &arg_types,
            true,
            &result,
        )
        .then_some(result)
    }

    pub(in crate::inference) fn is_array_mutating_identity_method(method_name: &str) -> bool {
        matches!(
            method_name,
            "uniq!" | "sort!" | "sort_by!" | "reverse!" | "rotate!" | "shuffle!"
        )
    }

    pub(in crate::inference) fn array_mutating_identity_call_result(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        let receiver = Self::array_mutating_identity_receiver_type(receiver_type, method_name)?;
        if method_name == "uniq!" {
            Some(receiver.union_with(Type::Nil))
        } else {
            Some(receiver)
        }
    }

    pub(in crate::inference) fn array_mutating_identity_receiver_type(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        if !Self::is_array_mutating_identity_method(method_name)
            || !Self::is_array_like_type(receiver_type)
        {
            return None;
        }
        if method_name == "uniq!" {
            return Some(Self::unique_array_type(receiver_type));
        }
        let elem_type = Self::extract_element_type(receiver_type);
        Some(Self::rebuild_array_with_elem(receiver_type, &elem_type))
    }

    fn unique_array_type(receiver_type: &Type) -> Type {
        if let Some(elems) = Self::static_array_elements(receiver_type) {
            let mut unique = Vec::new();
            for elem in elems {
                Self::push_unique_static_elem(&mut unique, elem);
            }
            return Self::array_type_from_static_elements(unique);
        }
        let elem_type = Self::extract_element_type(receiver_type);
        Self::rebuild_array_with_elem(receiver_type, &elem_type)
    }

    pub(in crate::inference) fn compact_hash_bang_call_result(receiver_type: &Type) -> Type {
        Self::compact_hash_type(receiver_type).union_with(Type::Nil)
    }

    pub(in crate::inference) fn compact_hash_type(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Record(fields) => {
                let compacted = fields
                    .iter()
                    .filter_map(|field| {
                        Self::without_nil(&field.value).map(|value| RecordField {
                            key: field.key.clone(),
                            value,
                            optional: field.optional || Self::contains_nil(&field.value),
                        })
                    })
                    .collect();
                Type::Record(compacted)
            }
            Type::Hash(key, Some(value)) => Self::without_nil(value)
                .map(|value| Type::Hash(key.clone(), Some(Box::new(value))))
                .unwrap_or_else(|| Type::Record(Vec::new())),
            Type::Hash(_, None) => receiver_type.clone(),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts.iter().map(Self::compact_hash_type).collect(),
            ),
            _ => receiver_type.clone(),
        }
    }

    pub(in crate::inference) fn type_is_hash_like(ty: &Type) -> bool {
        match ty {
            Type::Record(_) | Type::Hash(_, _) => true,
            Type::Union(parts) => parts.iter().all(Self::type_is_hash_like),
            _ => false,
        }
    }

    pub(in crate::inference) fn type_is_string_like(ty: &Type) -> bool {
        match ty {
            Type::String | Type::LiteralString(_) => true,
            Type::Union(parts) => parts.iter().all(Self::type_is_string_like),
            _ => false,
        }
    }

    pub(in crate::inference) fn rebuild_hash_with_value_type(
        receiver_type: &Type,
        value_type: &Type,
    ) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => Some(Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: value_type.clone(),
                        optional: field.optional,
                    })
                    .collect(),
            )),
            Type::Hash(key_type, _) => Some(Type::Hash(
                Some(Box::new(
                    key_type.as_deref().cloned().unwrap_or(Type::Untyped),
                )),
                Some(Box::new(value_type.clone())),
            )),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::rebuild_hash_with_value_type(part, value_type))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn rebuild_hash_with_key_type(
        receiver_type: &Type,
        key_type: &Type,
    ) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => Some(Type::Hash(
                Some(Box::new(key_type.clone())),
                Some(Box::new(Self::record_fields_value_type(fields.clone()))),
            )),
            Type::Hash(_, value_type) => Some(Type::Hash(
                Some(Box::new(key_type.clone())),
                Some(Box::new(
                    value_type.as_deref().cloned().unwrap_or(Type::Untyped),
                )),
            )),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::rebuild_hash_with_key_type(part, key_type))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn type_definitely_covers(container: &Type, member: &Type) -> bool {
        match container {
            Type::Union(parts) => parts
                .iter()
                .any(|part| Self::type_definitely_covers(part, member)),
            Type::Integer => matches!(member, Type::Integer | Type::LiteralInteger(_)),
            Type::Float => matches!(member, Type::Float | Type::LiteralFloat(_)),
            Type::String => matches!(member, Type::String | Type::LiteralString(_)),
            Type::Symbol => matches!(member, Type::Symbol | Type::LiteralSymbol(_)),
            Type::Bool => matches!(member, Type::Bool | Type::True | Type::False),
            Type::Untyped | Type::Top => true,
            other => other == member,
        }
    }

    pub(in crate::inference) fn type_may_overlap(left: &Type, right: &Type) -> bool {
        if Self::type_definitely_covers(left, right) || Self::type_definitely_covers(right, left) {
            return true;
        }
        match (left, right) {
            (Type::Union(parts), other) | (other, Type::Union(parts)) => {
                parts.iter().any(|part| Self::type_may_overlap(part, other))
            }
            (Type::Untyped, _) | (_, Type::Untyped) | (Type::Top, _) | (_, Type::Top) => true,
            _ => match (
                Self::instance_base_name(left),
                Self::instance_base_name(right),
            ) {
                (Some(left), Some(right)) => left == right,
                _ => false,
            },
        }
    }

    fn collect_union_parts_preserving_array_variants(ty: Type, parts: &mut Vec<Type>) {
        if let Type::Union(inner) = ty {
            for part in inner {
                Self::collect_union_parts_preserving_array_variants(part, parts);
            }
            return;
        }
        if !parts.contains(&ty) {
            parts.push(ty);
        }
    }

    pub(in crate::inference) fn union_preserving_array_variants(types: Vec<Type>) -> Type {
        let mut parts = Vec::new();
        for ty in types {
            Self::collect_union_parts_preserving_array_variants(ty, &mut parts);
        }
        match parts.len() {
            0 => Type::Untyped,
            1 => parts.into_iter().next().unwrap(),
            _ => Type::Union(parts),
        }
    }

    pub(in crate::inference) fn is_tuple_shape_union(ty: &Type) -> bool {
        match ty {
            Type::Tuple(_) => true,
            Type::Union(parts) => parts.iter().all(Self::is_tuple_shape_union),
            _ => false,
        }
    }
}
