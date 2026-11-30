//! More precise block parameter types for known methods.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn destructure_hash_block_params(
        receiver_type: &Type,
        _elem_type: &Type,
        param_count: usize,
    ) -> Vec<Type> {
        if param_count >= 2 {
            let (k, v) = Self::key_value_types_of(receiver_type);
            let mut result = vec![k, v];
            while result.len() < param_count {
                result.push(Type::Untyped);
            }
            result
        } else {
            vec![_elem_type.clone()]
        }
    }

    pub(in crate::inference) fn destructure_single_block_param_type(
        param_type: &Type,
        param_count: usize,
    ) -> Option<Vec<Type>> {
        if param_count < 2 || !Self::block_param_type_is_array_like(param_type) {
            return None;
        }

        let mut result = Vec::with_capacity(param_count);
        for index in 0..param_count {
            let (present, may_be_missing) =
                Self::destructured_leading_slot(param_type, index, param_count, 0);
            result.push(Self::materialize_destructured_slot(
                present,
                may_be_missing,
                Type::Nil,
            ));
        }
        Some(result)
    }

    fn block_param_type_is_array_like(ty: &Type) -> bool {
        match ty {
            Type::Tuple(_) | Type::Array(_) => true,
            Type::Union(parts) => parts.iter().all(Self::block_param_type_is_array_like),
            _ => false,
        }
    }

    pub(in crate::inference) fn resolve_to_h_block_from_pair_receiver(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let param_count = Self::block_positional_param_count(&block);
        let pair_types = call_node
            .receiver()
            .and_then(|receiver| {
                self.pair_block_param_types_from_to_h_receiver_node(
                    class_name,
                    &receiver,
                    parse_result,
                    scope,
                )
            })
            .or_else(|| match Self::array_pairs_to_hash_type(receiver_type) {
                Some(Type::Hash(Some(key_type), Some(value_type))) => {
                    Some((*key_type, *value_type))
                }
                _ => None,
            })?;
        let (key_type, value_type) = pair_types;
        let param_types = if param_count >= 2 {
            let mut params = vec![key_type, value_type];
            while params.len() < param_count {
                params.push(Type::Untyped);
            }
            params.truncate(param_count);
            params
        } else {
            vec![Type::Tuple(vec![key_type, value_type])]
        };
        let (block_return, control) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        let hash_result = Self::hash_type_from_pair(&block_return)?;
        Some(Self::include_optional_control_type(hash_result, &control))
    }

    fn pair_block_param_types_from_to_h_receiver_node(
        &mut self,
        class_name: &str,
        receiver_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(Type, Type)> {
        let call = receiver_node.as_call_node()?;
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        if method_name == "each_with_index" {
            let source_receiver = call.receiver()?;
            let source_type =
                self.infer_node_type(class_name, &source_receiver, parse_result, scope);
            let source_type = self.resolve_receiver_method_refs(&source_type);
            let elem_type = Self::extract_element_type(&source_type);
            if !matches!(elem_type, Type::Untyped) {
                return Some((elem_type, Type::Integer));
            }
        }

        if method_name == "with_index" {
            let source_call_node = call.receiver()?;
            let source_call = source_call_node.as_call_node()?;
            let source_method = String::from_utf8_lossy(source_call.name().as_slice());
            if matches!(source_method.as_ref(), "each" | "reverse_each") {
                let source_receiver = source_call.receiver()?;
                let source_type =
                    self.infer_node_type(class_name, &source_receiver, parse_result, scope);
                let source_type = self.resolve_receiver_method_refs(&source_type);
                let elem_type = Self::extract_element_type(&source_type);
                if !matches!(elem_type, Type::Untyped) {
                    return Some((elem_type, Type::Integer));
                }
            }
        }

        None
    }

    pub(in crate::inference) fn hover_block_shape(
        block: &ruby_prism::BlockNode<'_>,
    ) -> HoverBlockShape {
        let Some(params_node) = block.parameters() else {
            return HoverBlockShape::default();
        };
        if let Some(bp) = params_node.as_block_parameters_node()
            && let Some(inner) = bp.parameters()
        {
            let mut shape = HoverBlockShape {
                required_positionals: inner.requireds().iter().count(),
                rest_positionals: inner.rest().is_some(),
                trailing_positionals: inner.posts().iter().count(),
                rest_keywords: inner.keyword_rest().is_some(),
                ..HoverBlockShape::default()
            };
            for keyword in inner.keywords().iter() {
                let Some((name, _, _, _)) = Self::extract_method_keyword_hover_target(&keyword)
                else {
                    continue;
                };
                if matches!(keyword, Node::RequiredKeywordParameterNode { .. }) {
                    shape.required_keywords.push(name);
                } else {
                    shape.optional_keywords.push(name);
                }
            }
            return shape;
        }
        if let Some(np) = params_node.as_numbered_parameters_node() {
            return HoverBlockShape {
                required_positionals: usize::from(np.maximum()),
                ..HoverBlockShape::default()
            };
        }
        if params_node.as_it_parameters_node().is_some() {
            return HoverBlockShape {
                required_positionals: 1,
                ..HoverBlockShape::default()
            };
        }
        HoverBlockShape::default()
    }

    pub(in crate::inference) fn block_positional_param_count(
        block: &ruby_prism::BlockNode<'_>,
    ) -> usize {
        if let Some(params_node) = block.parameters() {
            if let Some(bp) = params_node.as_block_parameters_node()
                && let Some(inner) = bp.parameters()
            {
                inner.requireds().iter().count()
            } else if let Some(np) = params_node.as_numbered_parameters_node() {
                usize::from(np.maximum())
            } else if params_node.as_it_parameters_node().is_some() {
                1
            } else {
                0
            }
        } else {
            0
        }
    }

    pub(in crate::inference) fn refine_hash_entry_block_param_types(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        ruby_param_count: usize,
    ) -> Option<Vec<Type>> {
        if !Self::hash_entry_block_method(method_name) {
            return None;
        }

        let (key_type, value_type) =
            if let Some(exact_types) = Self::exact_hash_key_value_types(receiver_type) {
                exact_types
            } else {
                let resolved_receiver = self.resolve_receiver_method_refs(receiver_type);
                if Self::type_contains_receiver_resolution_ref(&resolved_receiver) {
                    return None;
                }
                Self::exact_hash_key_value_types(&resolved_receiver)?
            };

        if ruby_param_count >= 2 {
            let mut result = vec![key_type, value_type];
            while result.len() < ruby_param_count {
                result.push(Type::Untyped);
            }
            Some(result)
        } else {
            Some(vec![Type::Tuple(vec![key_type, value_type])])
        }
    }

    fn hash_entry_block_method(method_name: &str) -> bool {
        matches!(
            method_name,
            "each"
                | "each_pair"
                | "map"
                | "collect"
                | "flat_map"
                | "collect_concat"
                | "filter_map"
                | "sort_by"
                | "min_by"
                | "max_by"
                | "minmax_by"
                | "group_by"
                | "find"
                | "detect"
                | "partition"
                | "select"
                | "filter"
                | "find_all"
                | "reject"
                | "any?"
                | "all?"
                | "none?"
                | "one?"
                | "count"
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn refine_fetch_block_param_types(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        ruby_param_count: usize,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        if !matches!(method_name, "fetch" | "fetch_values")
            || !matches!(
                receiver_type,
                Type::Array(_)
                    | Type::Tuple(_)
                    | Type::Hash(_, _)
                    | Type::Record(_)
                    | Type::Union(_)
            )
        {
            return None;
        }

        let key_type = if method_name == "fetch" {
            let key_arg = call_node
                .arguments()
                .and_then(|args| args.arguments().iter().next())?;
            self.infer_node_type(class_name, &key_arg, parse_result, scope)
        } else {
            Type::from_type_vec_preserve_untyped(self.call_static_fetch_key_types(
                class_name,
                call_node,
                parse_result,
                scope,
            )?)
        };
        let mut result = vec![key_type];
        while result.len() < ruby_param_count {
            result.push(Type::Untyped);
        }
        Some(result)
    }

    pub(in crate::inference) fn fetch_block_definitely_skipped(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        if method_name == "fetch" {
            let Some(key_arg) = call_node
                .arguments()
                .and_then(|args| args.arguments().iter().next())
            else {
                return false;
            };
            let key_type = self.infer_node_type(class_name, &key_arg, parse_result, scope);
            return Self::fetch_key_definitely_present(receiver_type, &key_type);
        }

        if method_name != "fetch_values" {
            return false;
        }

        let Some(key_types) =
            self.call_static_fetch_key_types(class_name, call_node, parse_result, scope)
        else {
            return false;
        };
        key_types
            .iter()
            .all(|key_type| Self::fetch_key_definitely_present(receiver_type, key_type))
    }

    fn fetch_key_definitely_present(receiver_type: &Type, key_type: &Type) -> bool {
        match key_type {
            Type::Union(parts) => parts
                .iter()
                .all(|part| Self::fetch_key_definitely_present(receiver_type, part)),
            _ => match receiver_type {
                Type::Record(fields) => Self::record_key_from_literal_type(key_type)
                    .is_some_and(|key| fields.iter().any(|field| field.key == key)),
                Type::Tuple(elems) => Self::tuple_fetch_index(key_type, elems.len()).is_some(),
                Type::Union(parts) => parts
                    .iter()
                    .all(|part| Self::fetch_key_definitely_present(part, key_type)),
                _ => false,
            },
        }
    }

    pub(in crate::inference) fn tuple_fetch_index(key_type: &Type, len: usize) -> Option<usize> {
        let Type::LiteralInteger(index) = key_type else {
            return None;
        };
        let normalized = if *index < 0 {
            i64::try_from(len).ok()?.checked_add(*index)?
        } else {
            *index
        };
        let normalized = usize::try_from(normalized).ok()?;
        (normalized < len).then_some(normalized)
    }

    fn exact_hash_key_value_types(receiver_type: &Type) -> Option<(Type, Type)> {
        match receiver_type {
            Type::Record(fields) => {
                if fields.is_empty() {
                    return None;
                }
                let key_types: Vec<Type> = fields
                    .iter()
                    .map(|field| match &field.key {
                        RecordKey::Symbol(name) => Type::LiteralSymbol(Sym::new(name)),
                        RecordKey::String(name) => Type::LiteralString(name.clone()),
                    })
                    .collect();
                let value_types: Vec<Type> =
                    fields.iter().map(|field| field.value.clone()).collect();
                Some((
                    Type::from_type_vec_preserve_untyped(key_types),
                    Type::from_type_vec_preserve_untyped(value_types),
                ))
            }
            Type::Hash(key, value) => Some((
                key.as_deref().cloned().unwrap_or(Type::Untyped),
                value.as_deref().cloned().unwrap_or(Type::Untyped),
            )),
            Type::Class(name) if name.as_str() == "Hash" => Some((Type::Untyped, Type::Untyped)),
            Type::Generic { base, args } if base.as_str() == "Hash" => Some((
                args.first().cloned().unwrap_or(Type::Untyped),
                args.get(1).cloned().unwrap_or(Type::Untyped),
            )),
            Type::Union(parts) => {
                let mut key_types = Vec::new();
                let mut value_types = Vec::new();
                for part in parts {
                    let (key_type, value_type) = Self::exact_hash_key_value_types(part)?;
                    Type::merge_into_vec(&mut key_types, key_type);
                    Type::merge_into_vec(&mut value_types, value_type);
                }
                Some((
                    Type::from_type_vec_preserve_untyped(key_types),
                    Type::from_type_vec_preserve_untyped(value_types),
                ))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn exact_hash_entry_type(receiver_type: &Type) -> Option<Type> {
        let (key_type, value_type) = Self::exact_hash_key_value_types(receiver_type)?;
        Some(Type::Tuple(vec![key_type, value_type]))
    }

    pub(in crate::inference) fn hash_entry_array_type(receiver_type: &Type) -> Option<Type> {
        let entry_type = Self::exact_hash_entry_type(receiver_type)?;
        Some(Type::Array(Some(Box::new(entry_type))))
    }

    pub(in crate::inference) fn hash_entry_tally_type(receiver_type: &Type) -> Option<Type> {
        let entry_type = Self::exact_hash_entry_type(receiver_type)?;
        Some(Type::Hash(
            Some(Box::new(entry_type)),
            Some(Box::new(Type::Integer)),
        ))
    }

    pub(in crate::inference) fn hash_entry_minmax_type(receiver_type: &Type) -> Option<Type> {
        let entry_type = Self::exact_hash_entry_type(receiver_type)?;
        let entry_or_nil = entry_type.union_with(Type::Nil);
        Some(Type::Tuple(vec![entry_or_nil.clone(), entry_or_nil]))
    }

    pub(in crate::inference) fn hash_entry_extreme_call_result(
        receiver_type: &Type,
        call_arg_count: usize,
    ) -> Option<Type> {
        let entry_type = Self::exact_hash_entry_type(receiver_type)?;
        match call_arg_count {
            0 => Some(entry_type.union_with(Type::Nil)),
            1 => Some(Type::Array(Some(Box::new(entry_type)))),
            _ => None,
        }
    }

    pub(in crate::inference) fn hash_extreme_call_arg_count(
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Option<usize> {
        let count = call_node
            .arguments()
            .map(|args| args.arguments().iter().count())
            .unwrap_or(0);
        (count <= 1).then_some(count)
    }

    pub(in crate::inference) fn collection_block_element_type(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        if Self::hash_entry_block_method(method_name)
            && let Some(entry_type) = Self::exact_hash_entry_type(receiver_type)
        {
            return Some(entry_type);
        }

        let elem_type = Self::enumerable_element_type(receiver_type);
        (!matches!(elem_type, Type::Untyped)).then_some(elem_type)
    }

    pub(in crate::inference) fn hash_entry_block_call_result(
        receiver_type: &Type,
        method_name: &str,
        block_return_type: &Type,
        call_arg_count: usize,
    ) -> Option<Type> {
        let entry_type = Self::exact_hash_entry_type(receiver_type)?;
        match method_name {
            "map" | "collect" if call_arg_count == 0 && Self::is_concrete(block_return_type) => {
                Some(Type::Array(Some(Box::new(block_return_type.clone()))))
            }
            "flat_map" | "collect_concat"
                if call_arg_count == 0 && Self::is_concrete(block_return_type) =>
            {
                Some(Type::Array(Some(Box::new(
                    Self::flat_map_block_element_type(block_return_type.clone()),
                ))))
            }
            "sort_by" if call_arg_count == 0 => Some(Type::Array(Some(Box::new(entry_type)))),
            "min_by" | "max_by" => {
                Self::hash_entry_extreme_call_result(receiver_type, call_arg_count)
            }
            "minmax_by" if call_arg_count == 0 => Self::hash_entry_minmax_type(receiver_type),
            "group_by" if call_arg_count == 0 && Self::is_concrete(block_return_type) => {
                Some(Type::Hash(
                    Some(Box::new(block_return_type.clone())),
                    Some(Box::new(Type::Array(Some(Box::new(entry_type))))),
                ))
            }
            "find" | "detect" if call_arg_count <= 1 => Some(entry_type.union_with(Type::Nil)),
            "partition" if call_arg_count == 0 => {
                Some(Self::partition_tuple_type(entry_type.clone(), entry_type))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn refine_to_h_block_param_types(
        receiver_type: &Type,
        method_name: &str,
        ruby_param_count: usize,
    ) -> Option<Vec<Type>> {
        if method_name != "to_h" {
            return None;
        }

        if ruby_param_count >= 2
            && let Some(Type::Hash(Some(key_type), Some(value_type))) =
                Self::array_pairs_to_hash_type(receiver_type)
        {
            let mut result = vec![*key_type, *value_type];
            while result.len() < ruby_param_count {
                result.push(Type::Untyped);
            }
            result.truncate(ruby_param_count);
            return Some(result);
        }

        let elem_type = Self::enumerable_element_type(receiver_type);
        if matches!(elem_type, Type::Untyped) {
            return None;
        }

        if ruby_param_count >= 2 {
            match elem_type {
                Type::Tuple(elems) => {
                    let mut result = elems;
                    while result.len() < ruby_param_count {
                        result.push(Type::Untyped);
                    }
                    result.truncate(ruby_param_count);
                    Some(result)
                }
                Type::Array(Some(inner)) => Some(vec![*inner; ruby_param_count]),
                _ => Some(vec![elem_type]),
            }
        } else {
            Some(vec![elem_type])
        }
    }

    pub(in crate::inference) fn refine_enumerable_window_block_param_types(
        receiver_type: &Type,
        method_name: &str,
        ruby_param_count: usize,
        window_size: Option<usize>,
    ) -> Option<Vec<Type>> {
        if matches!(method_name, "each_slice" | "each_cons") {
            Some(Self::enumerable_window_block_param_types(
                receiver_type,
                method_name,
                ruby_param_count,
                window_size,
            ))
        } else {
            None
        }
    }

    pub(in crate::inference) fn enumerable_window_block_param_types(
        receiver_type: &Type,
        method_name: &str,
        ruby_param_count: usize,
        window_size: Option<usize>,
    ) -> Vec<Type> {
        if ruby_param_count >= 2
            && let Some(window_size) = window_size
            && let Some(types) = Self::exact_tuple_window_block_param_types(
                receiver_type,
                method_name,
                ruby_param_count,
                window_size,
            )
        {
            return types;
        }

        let elem_type = Self::enumerable_element_type(receiver_type);
        if ruby_param_count >= 2 {
            vec![elem_type; ruby_param_count]
        } else {
            vec![Type::Array(Some(Box::new(elem_type)))]
        }
    }

    pub(in crate::inference) fn exact_tuple_window_block_param_types(
        receiver_type: &Type,
        method_name: &str,
        ruby_param_count: usize,
        window_size: usize,
    ) -> Option<Vec<Type>> {
        let Type::Tuple(elems) = receiver_type else {
            return None;
        };
        if window_size == 0 {
            return None;
        }

        let mut result = Vec::with_capacity(ruby_param_count);
        for param_idx in 0..ruby_param_count {
            let mut values = Vec::new();
            let mut may_be_missing = false;

            match method_name {
                "each_slice" => {
                    let mut start = 0;
                    while start < elems.len() {
                        if param_idx < window_size && start + param_idx < elems.len() {
                            values.push(elems[start + param_idx].clone());
                        } else {
                            may_be_missing = true;
                        }
                        start += window_size;
                    }
                }
                "each_cons" => {
                    if elems.len() < window_size {
                        return None;
                    }
                    if param_idx < window_size {
                        for start in 0..=elems.len() - window_size {
                            values.push(elems[start + param_idx].clone());
                        }
                    } else {
                        may_be_missing = true;
                    }
                }
                _ => return None,
            }

            if may_be_missing {
                values.push(Type::Nil);
            }
            result.push(Self::union_preserving_array_shapes(values));
        }

        Some(result)
    }

    pub(in crate::inference) fn union_preserving_array_shapes(types: Vec<Type>) -> Type {
        let array_like_count = types
            .iter()
            .filter(|part| matches!(part, Type::Array(_) | Type::Tuple(_)))
            .count();
        if array_like_count > 1 {
            Self::union_preserving_array_variants(types)
        } else {
            Type::from_type_vec_preserve_untyped(types)
        }
    }

    pub(in crate::inference) fn enumerable_window_size(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<usize> {
        let arg = call_node.arguments()?.arguments().iter().next()?;
        self.enumerable_window_size_from_node(class_name, &arg, parse_result, scope)
    }

    pub(in crate::inference) fn enumerable_window_size_from_node(
        &mut self,
        class_name: &str,
        arg: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<usize> {
        match self.infer_node_type(class_name, arg, parse_result, scope) {
            Type::LiteralInteger(value) if value > 0 => usize::try_from(value).ok(),
            _ => None,
        }
    }

    pub(in crate::inference) fn get_init_arg_type(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        call_node.arguments().and_then(|args| {
            args.arguments()
                .iter()
                .next()
                .map(|arg| self.infer_node_type(class_name, &arg, parse_result, scope))
        })
    }

    pub(in crate::inference) fn mutable_accumulator_seed_type(
        arg: &Node<'_>,
        inferred: Type,
    ) -> Type {
        match arg {
            Node::ArrayNode { .. } => {
                if arg
                    .as_array_node()
                    .is_some_and(|array| array.elements().is_empty())
                {
                    Type::Array(None)
                } else {
                    inferred
                }
            }
            Node::HashNode { .. } => {
                if arg
                    .as_hash_node()
                    .is_some_and(|hash| hash.elements().is_empty())
                {
                    Type::Hash(None, None)
                } else {
                    inferred
                }
            }
            _ => inferred,
        }
    }

    pub(in crate::inference) fn get_mutable_init_arg_type(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        call_node.arguments().and_then(|args| {
            args.arguments().iter().next().map(|arg| {
                let inferred = self.infer_node_type(class_name, &arg, parse_result, scope);
                Self::mutable_accumulator_seed_type(&arg, inferred)
            })
        })
    }

    pub(in crate::inference) fn get_init_arg_alias(
        &self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<AliasTarget> {
        call_node.arguments().and_then(|args| {
            args.arguments().iter().next().and_then(|arg| {
                self.resolve_alias_assignment_source(class_name, &arg, parse_result, scope)
                    .map(|(target, _)| target)
            })
        })
    }

    pub(in crate::inference) fn set_block_param_or_alias(
        block_scope: &mut Scope,
        name: &str,
        ty: Type,
        alias_target: Option<AliasTarget>,
    ) {
        if let Some(target) = alias_target {
            block_scope.set_alias(name, target, ty);
        } else {
            block_scope.set(name, ty);
        }
    }

    pub(in crate::inference) fn finalize_each_with_object_result(
        seed_type: Option<Type>,
        original_type: Option<Type>,
        result_type: Type,
    ) -> Type {
        if seed_type.as_ref() == Some(&result_type) {
            return original_type.unwrap_or(result_type);
        }
        match result_type {
            Type::Tuple(_) => result_type.widen_tuple_to_array(),
            other => other,
        }
    }
}
