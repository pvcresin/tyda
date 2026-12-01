//! Hash methods and record types.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn key_value_types_of(ty: &Type) -> (Type, Type) {
        match ty {
            Type::Hash(Some(k), Some(v)) => (*k.clone(), *v.clone()),
            Type::Hash(_, _) => (Type::Untyped, Type::Untyped),
            Type::Record(fields) => {
                let value_types: Vec<Type> =
                    fields.iter().map(|field| field.value.clone()).collect();
                let val_type = Type::from_type_vec(value_types);
                (Type::Symbol, val_type)
            }
            _ => (Type::Untyped, Type::Untyped),
        }
    }

    pub(in crate::inference) fn infer_hash_new_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let key_type = Type::Untyped;
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let hash_param =
                Type::Hash(Some(Box::new(Type::Untyped)), Some(Box::new(Type::Untyped)));
            let (value_type, control) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                &[hash_param, key_type.clone()],
                parse_result,
                scope,
            );
            let value_type = Self::include_optional_control_type(value_type, &control);
            return Some(Type::Hash(
                Some(Box::new(key_type)),
                Some(Box::new(value_type)),
            ));
        }

        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        match arg_nodes.as_slice() {
            [] => Some(Type::Hash(
                Some(Box::new(key_type)),
                Some(Box::new(Type::Untyped)),
            )),
            [default_value] => {
                let value_type =
                    self.infer_node_type(class_name, default_value, parse_result, scope);
                Some(Type::Hash(
                    Some(Box::new(key_type)),
                    Some(Box::new(value_type)),
                ))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn enumerable_yield_block_param_types(
        yield_type: &Type,
        ruby_param_count: usize,
    ) -> Vec<Type> {
        if ruby_param_count >= 2 {
            Self::destructure_single_block_param_type(yield_type, ruby_param_count)
                .unwrap_or_else(|| vec![yield_type.clone()])
        } else {
            vec![yield_type.clone()]
        }
    }

    pub(in crate::inference) fn infer_hash_bracket_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        match arg_nodes.as_slice() {
            [] => Some(Type::Hash(
                Some(Box::new(Type::Untyped)),
                Some(Box::new(Type::Untyped)),
            )),
            [single] => {
                if let Some(hash_type) = self.infer_hash_bracket_single_splat_type(
                    class_name,
                    single,
                    parse_result,
                    scope,
                ) {
                    return Some(hash_type);
                }
                let arg_type = self.infer_node_type(class_name, single, parse_result, scope);
                match arg_type {
                    Type::Hash(_, _) | Type::Record(_) => Some(arg_type),
                    other => Self::array_pairs_to_hash_type(&other)
                        .or_else(|| Self::hash_type_from_pair(&other)),
                }
            }
            args => {
                let arg_types =
                    self.hash_bracket_expanded_arg_types(class_name, args, parse_result, scope)?;

                if !arg_types.is_empty()
                    && arg_types
                        .iter()
                        .all(|arg_type| Self::pair_key_value_type(arg_type).is_some())
                {
                    let mut key_types = Vec::new();
                    let mut value_types = Vec::new();
                    for arg_type in &arg_types {
                        let (key_type, value_type) = Self::pair_key_value_type(arg_type)?;
                        Type::merge_into_vec(&mut key_types, key_type);
                        Type::merge_into_vec(&mut value_types, value_type);
                    }
                    return Some(Type::Hash(
                        Some(Box::new(Type::from_type_vec_preserve_untyped(key_types))),
                        Some(Box::new(Type::from_type_vec_preserve_untyped(value_types))),
                    ));
                }

                if !arg_types.len().is_multiple_of(2) {
                    return None;
                }

                let mut key_types = Vec::new();
                let mut value_types = Vec::new();
                for pair in arg_types.chunks(2) {
                    let key_type = pair[0].clone();
                    let value_type = pair[1].clone();
                    Type::merge_into_vec(&mut key_types, key_type);
                    Type::merge_into_vec(&mut value_types, value_type);
                }
                Some(Type::Hash(
                    Some(Box::new(Type::from_type_vec_preserve_untyped(key_types))),
                    Some(Box::new(Type::from_type_vec_preserve_untyped(value_types))),
                ))
            }
        }
    }

    fn infer_hash_bracket_single_splat_type(
        &mut self,
        class_name: &str,
        arg: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let Node::SplatNode { .. } = arg else {
            return None;
        };
        let splat = arg.as_splat_node().expect("must be SplatNode");
        let expr = splat.expression()?;
        self.hash_type_from_splat_expression(class_name, &expr, parse_result, scope)
    }

    fn hash_type_from_splat_expression(
        &mut self,
        class_name: &str,
        expr: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let ty = self.infer_node_type(class_name, expr, parse_result, scope);
        let ty = self.resolve_receiver_method_refs(&ty);
        if let Some(hash_type) =
            Self::array_pairs_to_hash_type(&ty).or_else(|| Self::flat_hash_args_to_hash_type(&ty))
        {
            return Some(hash_type);
        }

        let call = expr.as_call_node()?;
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        match method_name.as_ref() {
            "flatten" => {
                self.hash_type_from_flatten_splat_call(class_name, &call, parse_result, scope)
            }
            "flat_map" => {
                self.hash_type_from_flat_map_splat_call(class_name, &call, parse_result, scope)
            }
            _ => None,
        }
    }

    fn hash_type_from_flatten_splat_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let receiver = call_node.receiver()?;
        let receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
        let receiver_type = self.resolve_receiver_method_refs(&receiver_type);
        let levels = self.flatten_call_levels(class_name, call_node, parse_result, scope)?;
        let mut resolved = Vec::new();
        for level in levels {
            let flat_args = Self::flatten_collection_element_types(&receiver_type, level);
            let hash_type = Self::hash_type_from_flat_arg_types(&flat_args)?;
            Type::merge_into_vec(&mut resolved, hash_type);
        }
        (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
    }

    fn hash_type_from_flat_map_splat_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let receiver = call_node.receiver()?;
        let receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
        let receiver_type = self.resolve_receiver_method_refs(&receiver_type);
        let elem_type = Self::collection_block_element_type(&receiver_type, "flat_map")
            .unwrap_or_else(|| Self::enumerable_element_type(&receiver_type));
        let ruby_param_count = Self::block_positional_param_count(&block);
        let param_types = self
            .refine_hash_entry_block_param_types(&receiver_type, "flat_map", ruby_param_count)
            .unwrap_or_else(|| {
                Self::array_block_param_types(&receiver_type, &elem_type, ruby_param_count)
            });
        let (block_return, _control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        Self::hash_type_from_pair(&block_return)
    }

    fn hash_bracket_expanded_arg_types(
        &mut self,
        class_name: &str,
        args: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        let mut arg_types = Vec::new();
        for arg in args {
            if let Node::SplatNode { .. } = arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                arg_types.extend(Self::flat_hash_arg_types_from_splat_type(&ty)?);
            } else {
                arg_types.push(self.infer_node_type(class_name, arg, parse_result, scope));
            }
        }
        Some(arg_types)
    }

    pub(in crate::inference) fn hash_type_from_pair(pair_type: &Type) -> Option<Type> {
        let (key_type, value_type) = Self::pair_key_value_type(pair_type)?;
        Some(Type::Hash(
            Some(Box::new(key_type)),
            Some(Box::new(value_type)),
        ))
    }

    fn hash_type_from_flat_arg_types(arg_types: &[Type]) -> Option<Type> {
        if arg_types.is_empty() {
            return Some(Type::Hash(
                Some(Box::new(Type::Untyped)),
                Some(Box::new(Type::Untyped)),
            ));
        }
        if !arg_types.len().is_multiple_of(2) {
            return None;
        }
        let mut key_types = Vec::new();
        let mut value_types = Vec::new();
        for pair in arg_types.chunks(2) {
            Type::merge_into_vec(&mut key_types, pair[0].clone());
            Type::merge_into_vec(&mut value_types, pair[1].clone());
        }
        Some(Type::Hash(
            Some(Box::new(Type::from_type_vec_preserve_untyped(key_types))),
            Some(Box::new(Type::from_type_vec_preserve_untyped(value_types))),
        ))
    }

    fn flat_hash_args_to_hash_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Tuple(elems) => Self::hash_type_from_flat_arg_types(elems),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::flat_hash_args_to_hash_type)
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn flat_hash_arg_types_from_splat_type(ty: &Type) -> Option<Vec<Type>> {
        match ty {
            Type::Tuple(elems) => Some(elems.clone()),
            _ => None,
        }
    }

    pub(in crate::inference) fn array_pairs_to_hash_type(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => {
                if elems.is_empty() {
                    return Some(Type::Hash(
                        Some(Box::new(Type::Untyped)),
                        Some(Box::new(Type::Untyped)),
                    ));
                }
                let mut key_types = Vec::new();
                let mut value_types = Vec::new();
                for elem in elems {
                    let (key_type, value_type) = Self::pair_key_value_type(elem)?;
                    Type::merge_into_vec(&mut key_types, key_type);
                    Type::merge_into_vec(&mut value_types, value_type);
                }
                Some(Type::Hash(
                    Some(Box::new(Type::from_type_vec_preserve_untyped(key_types))),
                    Some(Box::new(Type::from_type_vec_preserve_untyped(value_types))),
                ))
            }
            Type::Array(Some(inner)) => {
                let (key_type, value_type) = Self::pair_key_value_type(inner)?;
                Some(Type::Hash(
                    Some(Box::new(key_type)),
                    Some(Box::new(value_type)),
                ))
            }
            _ if matches!(
                Self::nominal_base_name(receiver_type),
                Some("Enumerator" | "Enumerator::Lazy" | "Enumerator::Chain")
            ) =>
            {
                let elem_type = Self::extract_type_args(receiver_type).into_iter().next()?;
                Self::hash_type_from_pair(&elem_type)
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::array_pairs_to_hash_type)
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn pair_key_value_type(pair_type: &Type) -> Option<(Type, Type)> {
        match pair_type {
            Type::Tuple(elems) if elems.len() == 2 => Some((elems[0].clone(), elems[1].clone())),
            Type::Array(Some(inner)) => Some((*inner.clone(), *inner.clone())),
            Type::Union(parts) => {
                let mut key_types = Vec::new();
                let mut value_types = Vec::new();
                for part in parts {
                    let (key_type, value_type) = Self::pair_key_value_type(part)?;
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

    pub(in crate::inference) fn exact_key_value_types_of(ty: &Type) -> (Type, Type) {
        match ty {
            Type::Hash(Some(k), Some(v)) => (*k.clone(), *v.clone()),
            Type::Hash(_, _) => (Type::Untyped, Type::Untyped),
            Type::Record(fields) => {
                let key_types: Vec<Type> = fields
                    .iter()
                    .map(|field| match &field.key {
                        RecordKey::Symbol(name) => Type::LiteralSymbol(Sym::new(name)),
                        RecordKey::String(name) => Type::LiteralString(name.clone()),
                    })
                    .collect();
                let value_types: Vec<Type> =
                    fields.iter().map(|field| field.value.clone()).collect();
                (
                    Type::from_type_vec_preserve_untyped(key_types),
                    Type::from_type_vec_preserve_untyped(value_types),
                )
            }
            _ => (Type::Untyped, Type::Untyped),
        }
    }

    pub(in crate::inference) fn resolve_record_index(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let args = call_node.arguments()?;
        let key_node = args.arguments().iter().next()?;
        let key_type = self.infer_node_type(class_name, &key_node, parse_result, scope);
        match receiver_type {
            Type::Untyped | Type::ParamRef(_) | Type::KeywordParamRef(_) => Some(Type::Untyped),
            Type::Record(fields) => {
                let matched_values: Vec<Type> = fields
                    .iter()
                    .filter(|field| match (&field.key, &key_type) {
                        (RecordKey::Symbol(name), Type::LiteralSymbol(key)) => name == key,
                        (RecordKey::String(name), Type::LiteralString(key)) => name == key,
                        (RecordKey::Symbol(_), Type::Symbol) => true,
                        (RecordKey::String(_), Type::String) => true,
                        (_, Type::Untyped | Type::ParamRef(_) | Type::KeywordParamRef(_)) => true,
                        _ => false,
                    })
                    .map(|field| {
                        if field.optional {
                            field.value.clone().union_with(Type::Nil)
                        } else {
                            field.value.clone()
                        }
                    })
                    .collect();
                if matched_values.is_empty() {
                    Some(Type::Nil)
                } else if matches!(key_type, Type::LiteralSymbol(_) | Type::LiteralString(_)) {
                    Some(Type::from_type_vec_preserve_untyped(matched_values))
                } else {
                    let mut values = matched_values;
                    values.push(Type::Nil);
                    Some(Type::from_type_vec_preserve_untyped(values))
                }
            }
            Type::Union(parts) => {
                let mut resolved = Vec::new();
                for part in parts {
                    if let Some(ty) =
                        self.resolve_record_index(class_name, part, call_node, parse_result, scope)
                    {
                        resolved.push(ty);
                    }
                }
                if resolved.is_empty() {
                    None
                } else {
                    Some(Type::from_type_vec_preserve_untyped(resolved))
                }
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn record_missing_record_key_site(
        &mut self,
        receiver_type: &Type,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        if !matches!(receiver_type, Type::Record(_) | Type::Union(_)) {
            return;
        }
        let Some(key_node) = call_node
            .arguments()
            .and_then(|args| args.arguments().iter().next())
        else {
            return;
        };
        let key_type = self.infer_node_type(class_name, &key_node, parse_result, scope);
        let receiver_has_initialized_key = call_node.receiver().is_some_and(|receiver| {
            Self::record_key_initialization_fact(&receiver, &key_type)
                .is_some_and(|fact| scope.initialized_record_keys.contains(&fact))
        });
        let receiver_may_be_mutated_by_callback = call_node
            .receiver()
            .and_then(|receiver| receiver.as_local_variable_read_node())
            .is_some_and(|receiver| {
                let name = String::from_utf8_lossy(receiver.name().as_slice());
                scope.callback_mutated_record_locals.contains(name.as_ref())
            });
        let (key, display) = match key_type {
            Type::LiteralSymbol(name) => {
                let display = format!(":{name}");
                (RecordKey::Symbol(name.to_string()), display)
            }
            Type::LiteralString(name) => {
                let display = format!("{name:?}");
                (RecordKey::String(name), display)
            }
            _ => return,
        };
        let location = key_node.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        if start >= end {
            return;
        }
        let receiver_type = (!receiver_has_initialized_key && !receiver_may_be_mutated_by_callback)
            .then(|| receiver_type.clone());
        if self.missing_record_key_sites.iter().any(|site| {
            site.start == start
                && site.end == end
                && site.record_key == key
                && site.receiver_type == receiver_type
        }) {
            return;
        }
        self.missing_record_key_sites.push(MissingRecordKeySite {
            start,
            end,
            key: display,
            record_key: key,
            receiver_type,
        });
    }

    fn type_may_be_record(ty: &Type) -> bool {
        match ty {
            Type::Record(_) => true,
            Type::Union(members) => members.iter().any(Self::type_may_be_record),
            _ => false,
        }
    }

    pub(in crate::inference) fn mark_callback_record_arguments_may_mutate(
        &self,
        call_node: &ruby_prism::CallNode<'_>,
        scope: &Scope,
        block_scope: &mut Scope,
    ) {
        let Some(arguments) = call_node.arguments() else {
            return;
        };
        let mut passed_local_names = HashSet::new();
        for argument in arguments.arguments().iter() {
            if let Some(name) = Self::extract_local_var_name_in_scope(&argument, scope) {
                passed_local_names.insert(name);
                continue;
            }
            let Some(keyword_hash) = argument.as_keyword_hash_node() else {
                continue;
            };
            for element in keyword_hash.elements().iter() {
                let Some(association) = element.as_assoc_node() else {
                    continue;
                };
                if let Some(name) =
                    Self::extract_local_var_name_in_scope(&association.value(), scope)
                {
                    passed_local_names.insert(name);
                }
            }
        }

        for name in passed_local_names {
            let Some(ty) = scope.get(&name) else {
                continue;
            };
            if Self::type_may_be_record(ty) {
                let target = scope.resolve_alias_target(&name);
                let alias_names = scope
                    .locals
                    .keys()
                    .filter(|alias| scope.resolve_alias_target(alias) == target)
                    .map(str::to_string)
                    .chain(std::iter::once(name));
                Arc::make_mut(&mut block_scope.callback_mutated_record_locals).extend(alias_names);
            }
        }
    }

    fn record_key_initialization_fact(
        receiver: &Node<'_>,
        key_type: &Type,
    ) -> Option<(String, String)> {
        let receiver_source = String::from_utf8_lossy(receiver.location().as_slice())
            .trim()
            .to_string();
        if receiver_source.is_empty() {
            return None;
        }
        let key = match key_type {
            Type::LiteralSymbol(name) => format!(":{name}"),
            Type::LiteralString(name) => format!("{name:?}"),
            _ => return None,
        };
        Some((receiver_source, key))
    }

    pub(in crate::inference) fn mark_initialized_record_key(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        key_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let receiver_type = self.infer_node_type(class_name, receiver, parse_result, scope);
        if !matches!(receiver_type, Type::Record(_)) {
            return;
        }
        let key_type = self.infer_node_type(class_name, key_node, parse_result, scope);
        if let Some(fact) = Self::record_key_initialization_fact(receiver, &key_type) {
            Arc::make_mut(&mut scope.initialized_record_keys).insert(fact);
        }
    }

    pub(in crate::inference) fn resolve_hash_like_method(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.arguments().is_none()
            && call_node.block().is_none()
            && let Some(result) =
                Self::resolve_record_shape_collection_method(receiver_type, method_name)
        {
            return Some(result);
        }
        match method_name {
            "fetch" => {
                self.resolve_hash_fetch(class_name, receiver_type, call_node, parse_result, scope)
            }
            "fetch_values" => self.resolve_hash_fetch_values(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
            ),
            "dig" => {
                self.resolve_hash_dig(class_name, receiver_type, call_node, parse_result, scope)
            }
            "slice" => {
                self.resolve_hash_slice(class_name, receiver_type, call_node, parse_result, scope)
            }
            "except" => {
                self.resolve_hash_except(class_name, receiver_type, call_node, parse_result, scope)
            }
            "values_at" => self.resolve_hash_values_at(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
            ),
            "key" | "index" => self.resolve_hash_key_lookup(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
            ),
            "merge!" | "update" if matches!(receiver_type, Type::IvarRef(_)) => {
                // `merge!`/`update` mutate the receiver and return self.
                // A deferred instance-variable receiver (`@h.merge!(...)`) isn't hash-shaped here, but its static type is the ivar's fully-accumulated hash type — the same value a plain `@h` read resolves to.
                Some(receiver_type.clone())
            }
            "merge" | "merge!" | "update" => {
                self.resolve_hash_merge(class_name, receiver_type, call_node, parse_result, scope)
            }
            "reverse_merge" | "reverse_merge!" | "with_defaults" | "with_defaults!"
                if self.rails_feature_enabled() =>
            {
                self.resolve_hash_reverse_merge(
                    class_name,
                    receiver_type,
                    call_node,
                    parse_result,
                    scope,
                )
            }
            "store"
                if Self::type_is_hash_like(receiver_type)
                    || matches!(receiver_type, Type::IvarRef(_)) =>
            {
                // `store` returns the stored value, independent of the receiver
                // shape, so a deferred ivar receiver still resolves precisely.
                self.resolve_hash_store_value(class_name, call_node, parse_result, scope)
            }
            "replace" if Self::type_is_hash_like(receiver_type) => {
                self.resolve_hash_replace(class_name, call_node, parse_result, scope)
            }
            "replace" if matches!(receiver_type, Type::IvarRef(_)) => {
                // `replace` overwrites contents and returns self; the deferred
                // ivar resolves to the accumulated hash type, matching a read.
                Some(receiver_type.clone())
            }
            "delete" => {
                self.resolve_hash_delete(class_name, receiver_type, call_node, parse_result, scope)
            }
            "transform_keys" | "transform_keys!" => self.resolve_hash_transform_keys_arg(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
            ),
            "entries" | "sort"
                if call_node.arguments().is_none()
                    && call_node.block().is_none()
                    && Self::type_is_hash_like(receiver_type) =>
            {
                Self::hash_entry_array_type(receiver_type)
            }
            "tally"
                if call_node.arguments().is_none()
                    && call_node.block().is_none()
                    && Self::type_is_hash_like(receiver_type) =>
            {
                Self::hash_entry_tally_type(receiver_type)
            }
            "min" | "max"
                if call_node.block().is_none()
                    && Self::type_is_hash_like(receiver_type)
                    && Self::hash_extreme_call_arg_count(call_node).is_some() =>
            {
                let call_arg_count = Self::hash_extreme_call_arg_count(call_node)?;
                Self::hash_entry_extreme_call_result(receiver_type, call_arg_count)
            }
            "minmax"
                if call_node.arguments().is_none()
                    && call_node.block().is_none()
                    && Self::type_is_hash_like(receiver_type) =>
            {
                Self::hash_entry_minmax_type(receiver_type)
            }
            "compact"
                if call_node.arguments().is_none()
                    && call_node.block().is_none()
                    && Self::type_is_hash_like(receiver_type) =>
            {
                Some(Self::compact_hash_type(receiver_type))
            }
            "compact!"
                if call_node.arguments().is_none()
                    && call_node.block().is_none()
                    && Self::type_is_hash_like(receiver_type) =>
            {
                Some(Self::compact_hash_bang_call_result(receiver_type))
            }
            "flatten" if call_node.block().is_none() && Self::type_is_hash_like(receiver_type) => {
                self.resolve_hash_flatten(class_name, receiver_type, call_node, parse_result, scope)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn hash_like_no_block_refinement_should_respect_rbs(
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
    ) -> bool {
        if call_node.block().is_some() {
            return false;
        }
        if method_name == "flatten" {
            return call_node.arguments().is_none();
        }
        matches!(
            method_name,
            "fetch"
                | "fetch_values"
                | "dig"
                | "slice"
                | "except"
                | "values_at"
                | "key"
                | "entries"
                | "sort"
                | "tally"
                | "min"
                | "max"
                | "minmax"
                | "compact"
        )
    }

    fn resolve_record_shape_collection_method(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        let (key_type, value_type) = Self::record_shape_key_value_types(receiver_type)?;
        match method_name {
            "keys" => Some(Type::Array(Some(Box::new(key_type)))),
            "values" => Some(Type::Array(Some(Box::new(value_type)))),
            "to_a" | "entries" => {
                let entry_type = if key_type == Type::Bot && value_type == Type::Bot {
                    Type::Bot
                } else {
                    Type::Tuple(vec![key_type, value_type])
                };
                Some(Type::Array(Some(Box::new(entry_type))))
            }
            "to_h" => Some(receiver_type.clone()),
            "invert" => Some(Type::Hash(
                Some(Box::new(value_type)),
                Some(Box::new(key_type)),
            )),
            _ => None,
        }
    }

    fn record_shape_key_value_types(receiver_type: &Type) -> Option<(Type, Type)> {
        match receiver_type {
            Type::Record(fields) if fields.is_empty() => Some((Type::Bot, Type::Bot)),
            Type::Record(fields) => {
                let key_types = fields
                    .iter()
                    .map(|field| match &field.key {
                        RecordKey::Symbol(name) => Type::LiteralSymbol(Sym::new(name)),
                        RecordKey::String(name) => Type::LiteralString(name.clone()),
                    })
                    .collect();
                let value_types = fields.iter().map(|field| field.value.clone()).collect();
                Some((
                    Type::from_type_vec_preserve_untyped(key_types),
                    Type::from_type_vec_preserve_untyped(value_types),
                ))
            }
            Type::Union(parts) => {
                let mut key_types = Vec::new();
                let mut value_types = Vec::new();
                for part in parts {
                    let (key_type, value_type) = Self::record_shape_key_value_types(part)?;
                    if key_type != Type::Bot {
                        Type::merge_into_vec(&mut key_types, key_type);
                    }
                    if value_type != Type::Bot {
                        Type::merge_into_vec(&mut value_types, value_type);
                    }
                }
                Some((
                    if key_types.is_empty() {
                        Type::Bot
                    } else {
                        Type::from_type_vec_preserve_untyped(key_types)
                    },
                    if value_types.is_empty() {
                        Type::Bot
                    } else {
                        Type::from_type_vec_preserve_untyped(value_types)
                    },
                ))
            }
            _ => None,
        }
    }

    fn resolve_hash_flatten(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let levels = self.flatten_call_levels_with_default(
            class_name,
            call_node,
            parse_result,
            scope,
            Some(1),
        )?;
        let elems: Vec<Type> = levels
            .into_iter()
            .flat_map(|level| Self::flatten_hash_entry_element_types(receiver_type, level))
            .collect();
        Some(Type::Array(Some(Box::new(
            Self::union_preserving_array_variants(elems),
        ))))
    }

    fn resolve_hash_store_value(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        let [_key_node, value_node] = arg_nodes.as_slice() else {
            return None;
        };
        Some(self.infer_node_type(class_name, value_node, parse_result, scope))
    }

    pub(in crate::inference) fn resolve_hash_replace(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        let [replacement_node] = arg_nodes.as_slice() else {
            return None;
        };
        let replacement =
            self.infer_hash_merge_arg_type(class_name, replacement_node, parse_result, scope);
        Self::type_is_hash_like(&replacement).then_some(replacement)
    }

    fn flatten_hash_entry_element_types(ty: &Type, level: Option<usize>) -> Vec<Type> {
        match ty {
            Type::Record(fields) => fields
                .iter()
                .flat_map(|field| {
                    let entry =
                        Type::Tuple(vec![Self::record_key_type(&field.key), field.value.clone()]);
                    Self::flatten_hash_entry_type(&entry, level)
                })
                .collect(),
            Type::Hash(key, value) => {
                let entry = Type::Tuple(vec![
                    key.as_deref().cloned().unwrap_or(Type::Untyped),
                    value.as_deref().cloned().unwrap_or(Type::Untyped),
                ]);
                Self::flatten_hash_entry_type(&entry, level)
            }
            Type::Union(parts) => parts
                .iter()
                .flat_map(|part| Self::flatten_hash_entry_element_types(part, level))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn flatten_hash_entry_type(entry: &Type, level: Option<usize>) -> Vec<Type> {
        match level {
            None => Self::flatten_element_types(entry),
            Some(level) => Self::flatten_nested_element_types(entry, level),
        }
    }

    fn resolve_hash_delete(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::type_is_hash_like(receiver_type) {
            return None;
        }
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        if arg_nodes.len() != 1 {
            return None;
        }
        let key_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
        let deleted_type = Self::hash_delete_value_type(receiver_type, &key_type)?;

        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return Some(deleted_type);
        };

        if Self::hash_delete_key_definitely_present(receiver_type, &key_type) {
            return Some(deleted_type);
        }

        let (block_return, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            std::slice::from_ref(&key_type),
            parse_result,
            scope,
        );
        let block_type = Self::include_optional_control_type(block_return, &control_type);
        if Self::hash_delete_key_definitely_absent(receiver_type, &key_type) {
            Some(block_type)
        } else {
            Some(Type::from_type_vec_preserve_untyped(vec![
                Self::without_nil(&deleted_type).unwrap_or(Type::Nil),
                block_type,
            ]))
        }
    }

    fn hash_delete_value_type(receiver_type: &Type, key_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => {
                let Some(key) = Self::record_key_from_literal_type(key_type) else {
                    let matched_values: Vec<Type> = fields
                        .iter()
                        .filter(|field| {
                            matches!(
                                (&field.key, key_type),
                                (RecordKey::Symbol(_), Type::Symbol)
                                    | (RecordKey::String(_), Type::String)
                                    | (
                                        _,
                                        Type::Untyped
                                            | Type::ParamRef(_)
                                            | Type::KeywordParamRef(_)
                                    )
                            )
                        })
                        .map(|field| field.value.clone())
                        .chain(std::iter::once(Type::Nil))
                        .collect();
                    return Some(Type::from_type_vec_preserve_untyped(matched_values));
                };
                match fields.iter().find(|field| field.key == key) {
                    Some(field) if field.optional => {
                        Some(field.value.clone().union_with(Type::Nil))
                    }
                    Some(field) => Some(field.value.clone()),
                    None => Some(Type::Nil),
                }
            }
            Type::Hash(_, Some(value)) => {
                Some(Type::from_type_vec(vec![value.as_ref().clone(), Type::Nil]))
            }
            Type::Hash(_, None) => Some(Type::Untyped),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::hash_delete_value_type(part, key_type))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn hash_delete_key_definitely_present(receiver_type: &Type, key_type: &Type) -> bool {
        match (receiver_type, Self::record_key_from_literal_type(key_type)) {
            (Type::Record(fields), Some(key)) => fields
                .iter()
                .any(|field| field.key == key && !field.optional),
            (Type::Union(parts), _) => parts
                .iter()
                .all(|part| Self::hash_delete_key_definitely_present(part, key_type)),
            _ => false,
        }
    }

    fn hash_delete_key_definitely_absent(receiver_type: &Type, key_type: &Type) -> bool {
        match (receiver_type, Self::record_key_from_literal_type(key_type)) {
            (Type::Record(fields), Some(key)) => !fields.iter().any(|field| field.key == key),
            (Type::Union(parts), _) => parts
                .iter()
                .all(|part| Self::hash_delete_key_definitely_absent(part, key_type)),
            _ => false,
        }
    }

    pub(in crate::inference) fn resolve_assoc_like_method(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(method_name, "assoc" | "rassoc") {
            return None;
        }
        let arg = call_node.arguments()?.arguments().iter().next()?;
        let query_type = self.infer_node_type(class_name, &arg, parse_result, scope);
        Self::resolve_assoc_like_for_type(receiver_type, method_name, &query_type)
    }

    fn resolve_assoc_like_for_type(
        receiver_type: &Type,
        method_name: &str,
        query_type: &Type,
    ) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => {
                let mut pairs = Vec::new();
                let mut may_be_missing = false;
                for field in fields {
                    let key_type = Self::record_key_type(&field.key);
                    let pair = Type::Tuple(vec![key_type.clone(), field.value.clone()]);
                    let target = if method_name == "assoc" {
                        &key_type
                    } else {
                        &field.value
                    };
                    Self::push_static_lookup_pair(
                        &mut pairs,
                        &mut may_be_missing,
                        pair,
                        target,
                        query_type,
                    );
                }
                Some(Self::static_lookup_result_type(pairs, may_be_missing))
            }
            Type::Hash(key, value) => {
                let key_type = key.as_deref().cloned().unwrap_or(Type::Untyped);
                let value_type = value.as_deref().cloned().unwrap_or(Type::Untyped);
                let target = if method_name == "assoc" {
                    &key_type
                } else {
                    &value_type
                };
                match Self::static_lookup_match(target, query_type) {
                    StaticLookupMatch::Never => Some(Type::Nil),
                    StaticLookupMatch::Always | StaticLookupMatch::Maybe => {
                        Some(Type::Tuple(vec![key_type, value_type]).union_with(Type::Nil))
                    }
                }
            }
            Type::Tuple(elems) => {
                let mut pairs = Vec::new();
                let mut may_be_missing = false;
                for elem in elems {
                    if let Some((key_type, value_type)) = Self::pair_key_value_type(elem) {
                        let pair = Type::Tuple(vec![key_type.clone(), value_type.clone()]);
                        let target = if method_name == "assoc" {
                            &key_type
                        } else {
                            &value_type
                        };
                        Self::push_static_lookup_pair(
                            &mut pairs,
                            &mut may_be_missing,
                            pair,
                            target,
                            query_type,
                        );
                    } else {
                        may_be_missing = true;
                    }
                }
                Some(Self::static_lookup_result_type(pairs, may_be_missing))
            }
            Type::Array(Some(inner)) => {
                let (key_type, value_type) = Self::pair_key_value_type(inner)?;
                let target = if method_name == "assoc" {
                    &key_type
                } else {
                    &value_type
                };
                match Self::static_lookup_match(target, query_type) {
                    StaticLookupMatch::Never => Some(Type::Nil),
                    StaticLookupMatch::Always | StaticLookupMatch::Maybe => {
                        Some(Type::Tuple(vec![key_type, value_type]).union_with(Type::Nil))
                    }
                }
            }
            Type::Array(None) => Some(Type::Nil),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        Self::resolve_assoc_like_for_type(part, method_name, query_type)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn push_static_lookup_pair(
        pairs: &mut Vec<Type>,
        may_be_missing: &mut bool,
        pair: Type,
        target: &Type,
        query_type: &Type,
    ) {
        Self::push_static_lookup_value(pairs, may_be_missing, pair, target, query_type);
    }

    fn push_static_lookup_value(
        values: &mut Vec<Type>,
        may_be_missing: &mut bool,
        value: Type,
        target: &Type,
        query_type: &Type,
    ) {
        match Self::static_lookup_match(target, query_type) {
            StaticLookupMatch::Always => values.push(value),
            StaticLookupMatch::Maybe => {
                values.push(value);
                *may_be_missing = true;
            }
            StaticLookupMatch::Never => {}
        }
    }

    fn static_lookup_result_type(mut pairs: Vec<Type>, may_be_missing: bool) -> Type {
        if may_be_missing || pairs.is_empty() {
            pairs.push(Type::Nil);
        }
        Self::union_preserving_array_variants(pairs)
    }

    pub(in crate::inference) fn static_lookup_match(
        candidate: &Type,
        query: &Type,
    ) -> StaticLookupMatch {
        if candidate == query {
            return StaticLookupMatch::Always;
        }
        match (candidate, query) {
            (Type::Union(parts), _) => Self::combine_static_lookup_matches(
                parts
                    .iter()
                    .map(|part| Self::static_lookup_match(part, query)),
            ),
            (_, Type::Union(parts)) => Self::combine_static_lookup_matches(
                parts
                    .iter()
                    .map(|part| Self::static_lookup_match(candidate, part)),
            ),
            (Type::LiteralSymbol(left), Type::LiteralSymbol(right)) => {
                Self::literal_lookup_match(left == right)
            }
            (Type::LiteralString(left), Type::LiteralString(right)) => {
                Self::literal_lookup_match(left == right)
            }
            (Type::LiteralInteger(left), Type::LiteralInteger(right)) => {
                Self::literal_lookup_match(left == right)
            }
            (Type::True, Type::True) | (Type::False, Type::False) | (Type::Nil, Type::Nil) => {
                StaticLookupMatch::Always
            }
            (Type::String, Type::LiteralString(_)) | (Type::LiteralString(_), Type::String) => {
                StaticLookupMatch::Maybe
            }
            (Type::Symbol, Type::LiteralSymbol(_)) | (Type::LiteralSymbol(_), Type::Symbol) => {
                StaticLookupMatch::Maybe
            }
            (Type::Integer, Type::LiteralInteger(_)) | (Type::LiteralInteger(_), Type::Integer) => {
                StaticLookupMatch::Maybe
            }
            (Type::Bool, Type::True | Type::False) | (Type::True | Type::False, Type::Bool) => {
                StaticLookupMatch::Maybe
            }
            (Type::True, Type::False)
            | (Type::False, Type::True)
            | (Type::Nil, Type::True | Type::False)
            | (Type::True | Type::False, Type::Nil)
            | (
                Type::Nil,
                Type::LiteralSymbol(_) | Type::LiteralString(_) | Type::LiteralInteger(_),
            )
            | (
                Type::LiteralSymbol(_) | Type::LiteralString(_) | Type::LiteralInteger(_),
                Type::Nil,
            )
            | (Type::String, Type::LiteralSymbol(_) | Type::LiteralInteger(_))
            | (Type::LiteralSymbol(_) | Type::LiteralInteger(_), Type::String)
            | (Type::Symbol, Type::LiteralString(_) | Type::LiteralInteger(_))
            | (Type::LiteralString(_) | Type::LiteralInteger(_), Type::Symbol)
            | (Type::Integer, Type::LiteralString(_) | Type::LiteralSymbol(_))
            | (Type::LiteralString(_) | Type::LiteralSymbol(_), Type::Integer)
            | (
                Type::Bool,
                Type::LiteralString(_) | Type::LiteralSymbol(_) | Type::LiteralInteger(_),
            )
            | (
                Type::LiteralString(_) | Type::LiteralSymbol(_) | Type::LiteralInteger(_),
                Type::Bool,
            )
            | (Type::LiteralSymbol(_), Type::LiteralString(_) | Type::LiteralInteger(_))
            | (Type::LiteralString(_), Type::LiteralSymbol(_) | Type::LiteralInteger(_))
            | (Type::LiteralInteger(_), Type::LiteralSymbol(_) | Type::LiteralString(_)) => {
                StaticLookupMatch::Never
            }
            _ => StaticLookupMatch::Maybe,
        }
    }

    fn literal_lookup_match(matches: bool) -> StaticLookupMatch {
        if matches {
            StaticLookupMatch::Always
        } else {
            StaticLookupMatch::Never
        }
    }

    fn combine_static_lookup_matches(
        matches: impl Iterator<Item = StaticLookupMatch>,
    ) -> StaticLookupMatch {
        let mut saw_possible = false;
        for matched in matches {
            match matched {
                StaticLookupMatch::Maybe => return StaticLookupMatch::Maybe,
                StaticLookupMatch::Always => saw_possible = true,
                StaticLookupMatch::Never => {}
            }
        }
        if saw_possible {
            StaticLookupMatch::Maybe
        } else {
            StaticLookupMatch::Never
        }
    }

    fn record_field_value(fields: &[RecordField], key: &RecordKey) -> Option<Type> {
        fields
            .iter()
            .find(|field| &field.key == key)
            .map(|field| field.value.clone())
    }

    fn call_literal_keys(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<RecordKey>> {
        let Some(args) = call_node.arguments() else {
            return Some(Vec::new());
        };
        let mut keys = Vec::new();
        for arg in args.arguments().iter() {
            if let Some(key) = Self::record_key_from_node(&arg) {
                keys.push(key);
                continue;
            }

            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                keys.extend(Self::record_keys_from_static_type(&ty)?);
                continue;
            }

            return None;
        }
        Some(keys)
    }

    pub(in crate::inference) fn call_literal_integer_args(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<i64>> {
        let Some(args) = call_node.arguments() else {
            return Some(Vec::new());
        };
        let mut indexes = Vec::new();
        for arg in args.arguments().iter() {
            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                indexes.extend(Self::integer_args_from_static_type(&ty)?);
                continue;
            }

            let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
            let index = Self::literal_integer_convertible_value(&ty)?;
            indexes.push(index);
        }
        Some(indexes)
    }

    pub(in crate::inference) fn integer_args_from_static_type(ty: &Type) -> Option<Vec<i64>> {
        match ty {
            Type::Tuple(elems) => elems
                .iter()
                .map(Self::literal_integer_convertible_value)
                .collect(),
            _ => None,
        }
    }

    pub(in crate::inference) fn call_static_fetch_key_types(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        let Some(args) = call_node.arguments() else {
            return Some(Vec::new());
        };
        let mut key_types = Vec::new();
        for arg in args.arguments().iter() {
            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                let Type::Tuple(elems) = ty else {
                    return None;
                };
                key_types.extend(elems);
                continue;
            }

            if let Some(key) = Self::record_key_from_node(&arg) {
                key_types.push(Self::record_key_type(&key));
            } else {
                key_types.push(self.infer_node_type(class_name, &arg, parse_result, scope));
            }
        }
        Some(key_types)
    }

    fn record_keys_from_static_type(ty: &Type) -> Option<Vec<RecordKey>> {
        match ty {
            Type::Tuple(elems) => elems.iter().map(Self::record_key_from_type).collect(),
            _ => None,
        }
    }

    fn record_key_from_type(ty: &Type) -> Option<RecordKey> {
        match ty {
            Type::LiteralSymbol(name) => Some(RecordKey::Symbol((name.clone()).to_string())),
            Type::LiteralString(name) => Some(RecordKey::String(name.clone())),
            _ => None,
        }
    }

    fn resolve_hash_fetch(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        let key_node = arg_nodes.first()?;
        let key = Self::record_key_from_node(key_node);
        let key_type = self.infer_node_type(class_name, key_node, parse_result, scope);
        let default_type = arg_nodes
            .get(1)
            .map(|arg| self.infer_node_type(class_name, arg, parse_result, scope));
        let block_type =
            if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
                let (ty, control) = self.infer_block_return_with_param_types(
                    class_name,
                    &block,
                    std::slice::from_ref(&key_type),
                    parse_result,
                    scope,
                );
                Some(Self::include_optional_control_type(ty, &control))
            } else {
                None
            };

        if Self::call_receiver_is_empty_hash_literal(call_node)
            && default_type.is_none()
            && block_type.is_none()
        {
            return Some(Type::Bot);
        }

        match receiver_type {
            Type::Record(fields) => {
                if let Some(ref key) = key {
                    if let Some(field) = fields.iter().find(|field| &field.key == key) {
                        if !field.optional {
                            return Some(field.value.clone());
                        }
                        let mut values = vec![field.value.clone()];
                        if let Some(fallback) = default_type.or(block_type) {
                            values.push(fallback);
                        }
                        return Some(Type::from_type_vec_preserve_untyped(values));
                    }
                    return default_type.or(block_type).or(Some(Type::Bot));
                }

                let value_type = Type::from_type_vec_preserve_untyped(
                    fields.iter().map(|f| f.value.clone()).collect(),
                );
                let mut parts = vec![value_type];
                if let Some(default_type) = default_type {
                    parts.push(default_type);
                }
                if let Some(block_type) = block_type {
                    parts.push(block_type);
                }
                Some(Type::from_type_vec_preserve_untyped(parts))
            }
            Type::Hash(_, value) => {
                let mut parts = vec![value.as_deref().cloned().unwrap_or(Type::Untyped)];
                if let Some(default_type) = default_type {
                    parts.push(default_type);
                }
                if let Some(block_type) = block_type {
                    parts.push(block_type);
                }
                Some(Type::from_type_vec_preserve_untyped(parts))
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_hash_fetch(class_name, part, call_node, parse_result, scope)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn resolve_hash_dig(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        if arg_nodes.is_empty() {
            return None;
        }
        Some(self.resolve_dig_path_type(class_name, receiver_type, &arg_nodes, parse_result, scope))
    }

    fn resolve_dig_path_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let Some((key_node, rest)) = arg_nodes.split_first() else {
            return receiver_type.clone();
        };
        match receiver_type {
            Type::Record(fields) => {
                if let Some(key) = Self::record_key_from_node(key_node) {
                    if let Some(value) = Self::record_field_value(fields, &key) {
                        if rest.is_empty() {
                            value
                        } else {
                            self.resolve_dig_path_type(
                                class_name,
                                &value,
                                rest,
                                parse_result,
                                scope,
                            )
                        }
                    } else {
                        Type::Nil
                    }
                } else {
                    let key_type = self.infer_node_type(class_name, key_node, parse_result, scope);
                    let mut values: Vec<Type> = fields
                        .iter()
                        .filter(|field| {
                            matches!(
                                (&field.key, &key_type),
                                (RecordKey::Symbol(_), Type::Symbol)
                                    | (RecordKey::String(_), Type::String)
                                    | (
                                        _,
                                        Type::Untyped
                                            | Type::ParamRef(_)
                                            | Type::KeywordParamRef(_)
                                            | Type::MethodReturnRef(..)
                                            | Type::BlockCallRef(..)
                                            | Type::ReceiverMethodRef(..)
                                    )
                            )
                        })
                        .map(|field| {
                            if rest.is_empty() {
                                field.value.clone()
                            } else {
                                self.resolve_dig_path_type(
                                    class_name,
                                    &field.value,
                                    rest,
                                    parse_result,
                                    scope,
                                )
                            }
                        })
                        .collect();
                    values.push(Type::Nil);
                    Type::from_type_vec_preserve_untyped(values)
                }
            }
            Type::Hash(_, value) => {
                let value = value.as_deref().cloned().unwrap_or(Type::Untyped);
                if rest.is_empty() {
                    value.union_with(Type::Nil)
                } else if matches!(value, Type::Untyped) {
                    Type::Untyped
                } else {
                    self.resolve_dig_path_type(class_name, &value, rest, parse_result, scope)
                        .union_with(Type::Nil)
                }
            }
            Type::Tuple(elems) => {
                let index_type = self.infer_node_type(class_name, key_node, parse_result, scope);
                match index_type {
                    Type::LiteralInteger(index) if index >= 0 => elems
                        .get(index as usize)
                        .map(|value| {
                            if rest.is_empty() {
                                value.clone()
                            } else {
                                self.resolve_dig_path_type(
                                    class_name,
                                    value,
                                    rest,
                                    parse_result,
                                    scope,
                                )
                            }
                        })
                        .unwrap_or(Type::Nil),
                    Type::Integer => {
                        let mut values: Vec<Type> = elems
                            .iter()
                            .map(|value| {
                                if rest.is_empty() {
                                    value.clone()
                                } else {
                                    self.resolve_dig_path_type(
                                        class_name,
                                        value,
                                        rest,
                                        parse_result,
                                        scope,
                                    )
                                }
                            })
                            .collect();
                        values.push(Type::Nil);
                        Type::from_type_vec_preserve_untyped(values)
                    }
                    _ => Type::Untyped,
                }
            }
            Type::Array(inner) => {
                let value = inner.as_deref().cloned().unwrap_or(Type::Untyped);
                if rest.is_empty() {
                    value.union_with(Type::Nil)
                } else if matches!(value, Type::Untyped) {
                    Type::Untyped
                } else {
                    self.resolve_dig_path_type(class_name, &value, rest, parse_result, scope)
                        .union_with(Type::Nil)
                }
            }
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| {
                        self.resolve_dig_path_type(class_name, part, arg_nodes, parse_result, scope)
                    })
                    .collect(),
            ),
            _ => Type::Untyped,
        }
    }

    fn resolve_hash_slice(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let keys = self.call_literal_keys(class_name, call_node, parse_result, scope)?;
        match receiver_type {
            Type::Record(fields) => {
                let selected: Vec<RecordField> = keys
                    .iter()
                    .filter_map(|key| fields.iter().find(|field| &field.key == key).cloned())
                    .collect();
                Some(Type::Record(selected))
            }
            Type::Hash(_, _) => Some(receiver_type.clone()),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_hash_slice(class_name, part, call_node, parse_result, scope)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn resolve_hash_except(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let keys = self.call_literal_keys(class_name, call_node, parse_result, scope)?;
        match receiver_type {
            Type::Record(fields) => {
                let remaining: Vec<RecordField> = fields
                    .iter()
                    .filter(|field| !keys.iter().any(|key| key == &field.key))
                    .cloned()
                    .collect();
                Some(Type::Record(remaining))
            }
            Type::Hash(_, _) => Some(receiver_type.clone()),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_hash_except(class_name, part, call_node, parse_result, scope)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn resolve_hash_values_at(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let keys = self.call_literal_keys(class_name, call_node, parse_result, scope)?;
        match receiver_type {
            Type::Record(fields) => Some(Type::Tuple(
                keys.iter()
                    .map(|key| {
                        fields
                            .iter()
                            .find(|field| &field.key == key)
                            .map(|field| {
                                if field.optional {
                                    field.value.clone().union_with(Type::Nil)
                                } else {
                                    field.value.clone()
                                }
                            })
                            .unwrap_or(Type::Nil)
                    })
                    .collect(),
            )),
            Type::Hash(_, Some(value)) => Some(Type::Array(Some(Box::new(
                value.as_ref().clone().union_with(Type::Nil),
            )))),
            Type::Hash(_, None) => Some(Type::Array(None)),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_hash_values_at(
                            class_name,
                            part,
                            call_node,
                            parse_result,
                            scope,
                        )
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn coalesce_tuple_variants(types: Vec<Type>) -> Type {
        let mut tuples = Vec::new();
        for ty in types {
            match ty {
                Type::Bot => {}
                Type::Tuple(values) => tuples.push(values),
                other => {
                    return Type::from_type_vec_preserve_untyped(
                        tuples
                            .into_iter()
                            .map(Type::Tuple)
                            .chain(std::iter::once(other))
                            .collect(),
                    );
                }
            }
        }
        if tuples.is_empty() {
            return Type::Bot;
        }
        let Some(first) = tuples.first() else {
            return Type::Bot;
        };
        if tuples.iter().any(|tuple| tuple.len() != first.len()) {
            return Type::from_type_vec_preserve_untyped(
                tuples.into_iter().map(Type::Tuple).collect(),
            );
        }
        Type::Tuple(
            (0..first.len())
                .map(|index| {
                    Type::from_type_vec_preserve_untyped(
                        tuples
                            .iter()
                            .filter_map(|tuple| tuple.get(index).cloned())
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    fn resolve_hash_key_lookup(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }
        let mut args = call_node.arguments()?.arguments().iter();
        let query_node = args.next()?;
        if args.next().is_some() {
            return None;
        }
        let query_type = self.infer_node_type(class_name, &query_node, parse_result, scope);
        Self::resolve_hash_key_lookup_for_type(receiver_type, &query_type)
    }

    fn resolve_hash_key_lookup_for_type(receiver_type: &Type, query_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => {
                let mut keys = Vec::new();
                let mut may_be_missing = false;
                for field in fields {
                    Self::push_static_lookup_value(
                        &mut keys,
                        &mut may_be_missing,
                        Self::record_key_type(&field.key),
                        &field.value,
                        query_type,
                    );
                }
                Some(Self::static_lookup_result_type(keys, may_be_missing))
            }
            Type::Hash(key, value) => {
                let key_type = key.as_deref().cloned().unwrap_or(Type::Untyped);
                let value_type = value.as_deref().cloned().unwrap_or(Type::Untyped);
                match Self::static_lookup_match(&value_type, query_type) {
                    StaticLookupMatch::Never => Some(Type::Nil),
                    StaticLookupMatch::Always | StaticLookupMatch::Maybe => {
                        Some(key_type.union_with(Type::Nil))
                    }
                }
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::resolve_hash_key_lookup_for_type(part, query_type))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn resolve_hash_fetch_values(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let keys = self.call_literal_keys(class_name, call_node, parse_result, scope)?;
        if Self::call_receiver_is_empty_hash_literal(call_node) && !keys.is_empty() {
            let key_types = keys.iter().map(Self::record_key_type).collect::<Vec<_>>();
            let block_type = self.fetch_values_block_return_type(
                class_name,
                call_node,
                &key_types,
                parse_result,
                scope,
            );
            return Some(match block_type {
                Some(block_type) if !Self::type_never_returns(&block_type) => {
                    Type::Tuple(vec![block_type; keys.len()])
                }
                _ => Type::Bot,
            });
        }
        match receiver_type {
            Type::Record(fields) => {
                let missing_keys: Vec<Type> = keys
                    .iter()
                    .filter(|key| {
                        fields
                            .iter()
                            .find(|field| &field.key == *key)
                            .is_none_or(|field| field.optional)
                    })
                    .map(Self::record_key_type)
                    .collect();
                let block_type = self.fetch_values_block_return_type(
                    class_name,
                    call_node,
                    &missing_keys,
                    parse_result,
                    scope,
                );
                if !missing_keys.is_empty() && block_type.is_none() {
                    return Some(Type::Bot);
                }
                Some(Type::Tuple(
                    keys.iter()
                        .map(|key| match fields.iter().find(|field| &field.key == key) {
                            Some(field) if field.optional => field
                                .value
                                .clone()
                                .union_with(block_type.clone().unwrap_or(Type::Bot)),
                            Some(field) => field.value.clone(),
                            None => block_type.clone().unwrap_or(Type::Untyped),
                        })
                        .collect(),
                ))
            }
            Type::Hash(_, Some(value)) => {
                let key_types = keys.iter().map(Self::record_key_type).collect::<Vec<_>>();
                let block_type = self.fetch_values_block_return_type(
                    class_name,
                    call_node,
                    &key_types,
                    parse_result,
                    scope,
                );
                let value_type = block_type
                    .map(|block_type| value.as_ref().clone().union_with(block_type))
                    .unwrap_or_else(|| value.as_ref().clone());
                Some(Type::Tuple(vec![value_type; keys.len()]))
            }
            Type::Hash(_, None) => Some(Type::Tuple(vec![Type::Untyped; keys.len()])),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_hash_fetch_values(
                            class_name,
                            part,
                            call_node,
                            parse_result,
                            scope,
                        )
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Self::coalesce_tuple_variants(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn fetch_values_block_return_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        key_types: &[Type],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if key_types.is_empty() {
            return None;
        }
        let block = call_node.block().and_then(|block| block.as_block_node())?;
        let key_type = Type::from_type_vec_preserve_untyped(key_types.to_vec());
        let (ty, control) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            std::slice::from_ref(&key_type),
            parse_result,
            scope,
        );
        Some(Self::include_optional_control_type(ty, &control))
    }

    pub(in crate::inference) fn resolve_hash_merge(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let Some(args) = call_node.arguments() else {
            return match receiver_type {
                Type::Record(_) | Type::Hash(_, _) => Some(receiver_type.clone()),
                Type::Union(parts) => {
                    let resolved: Vec<Type> = parts
                        .iter()
                        .filter_map(|part| {
                            self.resolve_hash_merge(
                                class_name,
                                part,
                                call_node,
                                parse_result,
                                scope,
                            )
                        })
                        .collect();
                    (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
                }
                _ => None,
            };
        };

        let mut result = receiver_type.clone();
        for arg in args.arguments().iter() {
            let other = self.infer_hash_merge_arg_type(class_name, &arg, parse_result, scope);
            result = self.apply_hash_merge_type(
                class_name,
                result,
                other,
                call_node,
                parse_result,
                scope,
            )?;
        }
        Some(result)
    }

    /// Active Support's `h.reverse_merge(other)` is `other.merge(h)`.
    fn resolve_hash_reverse_merge(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(receiver_type, Type::Record(_) | Type::Hash(_, _))
            || call_node.block().is_some()
        {
            return None;
        }
        let args = call_node.arguments()?;
        let mut arg_nodes = args.arguments().iter();
        let (Some(arg), None) = (arg_nodes.next(), arg_nodes.next()) else {
            return None;
        };
        let defaults = self.infer_hash_merge_arg_type(class_name, &arg, parse_result, scope);
        self.apply_hash_merge_type(
            class_name,
            defaults,
            receiver_type.clone(),
            call_node,
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn resolve_hash_transform_keys_arg(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }
        let args = call_node.arguments()?;
        let mut arg_nodes = args.arguments().iter();
        let arg = arg_nodes.next()?;
        if arg_nodes.next().is_some() {
            return None;
        }

        let mapping = self.infer_hash_merge_arg_type(class_name, &arg, parse_result, scope);
        let Type::Record(mapping_fields) = mapping else {
            return None;
        };
        match receiver_type {
            Type::Record(fields) => {
                let mut result: Vec<RecordField> = Vec::with_capacity(fields.len());
                for field in fields {
                    let key = mapping_fields
                        .iter()
                        .find(|candidate| candidate.key == field.key)
                        .and_then(|candidate| Self::record_key_from_literal_type(&candidate.value))
                        .unwrap_or_else(|| field.key.clone());
                    if let Some(existing) = result.iter_mut().find(|existing| existing.key == key) {
                        existing.value = field.value.clone();
                        existing.optional = field.optional;
                    } else {
                        result.push(RecordField {
                            key,
                            value: field.value.clone(),
                            optional: field.optional,
                        });
                    }
                }
                Some(Type::Record(result))
            }
            Type::Hash(key_type, value_type) => {
                let mapped_key_type = Type::from_type_vec(
                    mapping_fields
                        .iter()
                        .filter_map(|field| {
                            Self::record_key_from_literal_type(&field.value)
                                .map(|key| Self::record_key_type(&key))
                        })
                        .collect(),
                );
                Some(Type::Hash(
                    Some(Box::new(
                        key_type
                            .as_deref()
                            .cloned()
                            .unwrap_or(Type::Untyped)
                            .union_with(mapped_key_type),
                    )),
                    value_type.clone(),
                ))
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.resolve_hash_transform_keys_arg(
                            class_name,
                            part,
                            call_node,
                            parse_result,
                            scope,
                        )
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn infer_hash_merge_arg_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        self.infer_keyword_hash_record(class_name, node, parse_result, scope)
            .unwrap_or_else(|| self.infer_node_type(class_name, node, parse_result, scope))
    }

    fn infer_keyword_hash_record(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let hash = node.as_keyword_hash_node()?;
        let mut fields = Vec::new();
        for elem in hash.elements().iter() {
            match &elem {
                Node::AssocNode { .. } => {
                    let assoc = elem.as_assoc_node().expect("must be AssocNode");
                    if Self::assoc_uses_hash_value_omission(&elem, &assoc) {
                        return None;
                    }
                    let key = Self::record_key_from_node(&assoc.key())?;
                    let value =
                        self.infer_node_type(class_name, &assoc.value(), parse_result, scope);
                    Self::push_or_replace_record_field(
                        &mut fields,
                        RecordField {
                            key,
                            value,
                            optional: false,
                        },
                    );
                }
                Node::AssocSplatNode { .. } => {
                    let assoc = elem.as_assoc_splat_node().expect("must be AssocSplatNode");
                    let value_node = assoc.value()?;
                    let value_type =
                        self.infer_node_type(class_name, &value_node, parse_result, scope);
                    for field in Self::keyword_fields_from_splat_type(&value_type)? {
                        Self::push_or_replace_record_field(&mut fields, field);
                    }
                }
                _ => return None,
            }
        }
        Some(Type::Record(fields))
    }

    pub(in crate::inference) fn push_or_replace_record_field(
        fields: &mut Vec<RecordField>,
        field: RecordField,
    ) {
        if let Some(existing) = fields.iter_mut().find(|known| known.key == field.key) {
            *existing = field;
        } else {
            fields.push(field);
        }
    }

    fn apply_hash_merge_type(
        &mut self,
        class_name: &str,
        left: Type,
        right: Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let right_unknown = Self::is_unknown_hash_merge_candidate(&right);
        match (left, right) {
            (Type::Record(fields), Type::Record(other_fields)) => Some(self.merge_record_fields(
                class_name,
                fields,
                other_fields,
                call_node,
                parse_result,
                scope,
            )),
            (Type::Hash(key_type, value_type), Type::Record(other_fields)) => {
                Some(self.merge_hash_with_record(
                    class_name,
                    (key_type, value_type),
                    other_fields,
                    call_node,
                    parse_result,
                    scope,
                ))
            }
            (Type::Record(fields), Type::Hash(key_type, value_type)) => {
                Some(self.merge_record_with_hash(
                    class_name,
                    fields,
                    (key_type, value_type),
                    call_node,
                    parse_result,
                    scope,
                ))
            }
            (Type::Hash(key_type, value_type), Type::Hash(other_key, other_value)) => {
                Some(self.merge_hash_with_hash(
                    class_name,
                    (key_type, value_type),
                    (other_key, other_value),
                    call_node,
                    parse_result,
                    scope,
                ))
            }
            (left, _) if right_unknown && Self::type_is_hash_like(&left) => {
                Some(Type::Hash(None, None))
            }
            (Type::Union(parts), other) => {
                let resolved: Vec<Type> = parts
                    .into_iter()
                    .flat_map(|part| {
                        let unresolved = Self::is_unknown_hash_merge_candidate(&part);
                        let merged = self.apply_hash_merge_type(
                            class_name,
                            part.clone(),
                            other.clone(),
                            call_node,
                            parse_result,
                            scope,
                        );
                        match (merged, unresolved) {
                            (Some(merged), true) => vec![merged, part],
                            (Some(merged), false) => vec![merged],
                            (None, true) => vec![part],
                            (None, false) => Vec::new(),
                        }
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            (left, Type::Union(parts)) => {
                let resolved: Vec<Type> = parts
                    .into_iter()
                    .flat_map(|part| {
                        let unresolved = Self::is_unknown_hash_merge_candidate(&part);
                        let merged = self.apply_hash_merge_type(
                            class_name,
                            left.clone(),
                            part.clone(),
                            call_node,
                            parse_result,
                            scope,
                        );
                        match (merged, unresolved) {
                            (Some(merged), true) => vec![merged, part],
                            (Some(merged), false) => vec![merged],
                            (None, true) => vec![part],
                            (None, false) => Vec::new(),
                        }
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn is_unknown_hash_merge_candidate(ty: &Type) -> bool {
        matches!(ty, Type::Untyped) || Self::contains_unresolved_ref(ty)
    }

    fn merge_record_fields(
        &mut self,
        class_name: &str,
        fields: Vec<RecordField>,
        other_fields: Vec<RecordField>,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let conflict_value = self.infer_hash_merge_conflict_block_type(
            class_name,
            &fields,
            &other_fields,
            call_node,
            parse_result,
            scope,
        );
        let mut result = Type::Record(fields);
        for field in other_fields {
            let was_present = matches!(
                &result,
                Type::Record(fields) if Self::record_field_value(fields, &field.key).is_some()
            );
            let value = if was_present {
                conflict_value.clone().unwrap_or(field.value)
            } else {
                field.value
            };
            result = Self::apply_record_write(result, field.key, value);
        }
        result
    }

    fn infer_hash_merge_conflict_block_type(
        &mut self,
        class_name: &str,
        fields: &[RecordField],
        other_fields: &[RecordField],
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let conflicts: Vec<_> = other_fields
            .iter()
            .filter_map(|field| {
                Self::record_field_value(fields, &field.key)
                    .map(|old_value| (&field.key, old_value, field.value.clone()))
            })
            .collect();
        if conflicts.is_empty() {
            return None;
        }
        let key_type = Type::from_type_vec(
            conflicts
                .iter()
                .map(|(key, _, _)| Self::record_key_type(key))
                .collect(),
        );
        let old_type =
            Type::from_type_vec(conflicts.iter().map(|(_, old, _)| old.clone()).collect());
        let new_type = Type::from_type_vec(conflicts.into_iter().map(|(_, _, new)| new).collect());
        Some(self.infer_hash_merge_block_type(
            class_name,
            &block,
            [key_type, old_type, new_type],
            parse_result,
            scope,
        ))
    }

    fn infer_hash_merge_block_type(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        param_types: [Type; 3],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let (ty, control) = self.infer_block_return_with_param_types(
            class_name,
            block,
            &param_types,
            parse_result,
            scope,
        );
        Self::include_optional_control_type(ty, &control)
    }

    fn merge_hash_with_record(
        &mut self,
        class_name: &str,
        hash_types: (Option<Box<Type>>, Option<Box<Type>>),
        other_fields: Vec<RecordField>,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let (key_type, value_type) = hash_types;
        let other_key = Self::record_fields_key_type(&other_fields);
        let other_value = Self::record_fields_value_type(other_fields);
        let merged_key = Self::merge_optional_boxed_type(key_type, other_key.clone());
        let mut merged_value =
            Self::merge_optional_boxed_type(value_type.clone(), other_value.clone());
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let conflict_value = self.infer_hash_merge_block_type(
                class_name,
                &block,
                [
                    other_key,
                    value_type.map(|value| *value).unwrap_or(Type::Untyped),
                    other_value,
                ],
                parse_result,
                scope,
            );
            merged_value = Type::from_type_vec_preserve_untyped(vec![merged_value, conflict_value]);
        }
        Type::Hash(Some(Box::new(merged_key)), Some(Box::new(merged_value)))
    }

    fn merge_record_with_hash(
        &mut self,
        class_name: &str,
        fields: Vec<RecordField>,
        hash_types: (Option<Box<Type>>, Option<Box<Type>>),
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let (key_type, value_type) = hash_types;
        let record_key = Self::record_fields_key_type(&fields);
        let record_value = Self::record_fields_value_type(fields);
        let other_key = key_type.map(|value| *value).unwrap_or(Type::Untyped);
        let other_value = value_type.map(|value| *value).unwrap_or(Type::Untyped);
        let merged_key =
            Type::from_type_vec_preserve_untyped(vec![record_key.clone(), other_key.clone()]);
        let mut merged_value =
            Type::from_type_vec_preserve_untyped(vec![record_value.clone(), other_value.clone()]);
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let conflict_value = self.infer_hash_merge_block_type(
                class_name,
                &block,
                [
                    Type::from_type_vec_preserve_untyped(vec![record_key, other_key]),
                    record_value,
                    other_value,
                ],
                parse_result,
                scope,
            );
            merged_value = Type::from_type_vec_preserve_untyped(vec![merged_value, conflict_value]);
        }
        Type::Hash(Some(Box::new(merged_key)), Some(Box::new(merged_value)))
    }

    fn merge_hash_with_hash(
        &mut self,
        class_name: &str,
        left_types: (Option<Box<Type>>, Option<Box<Type>>),
        right_types: (Option<Box<Type>>, Option<Box<Type>>),
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let (key_type, value_type) = left_types;
        let (other_key, other_value) = right_types;
        let left_key = key_type.map(|value| *value).unwrap_or(Type::Untyped);
        let left_value = value_type.map(|value| *value).unwrap_or(Type::Untyped);
        let right_key = other_key.map(|value| *value).unwrap_or(Type::Untyped);
        let right_value = other_value.map(|value| *value).unwrap_or(Type::Untyped);
        let merged_key =
            Type::from_type_vec_preserve_untyped(vec![left_key.clone(), right_key.clone()]);
        let mut merged_value =
            Type::from_type_vec_preserve_untyped(vec![left_value.clone(), right_value.clone()]);
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let conflict_value = self.infer_hash_merge_block_type(
                class_name,
                &block,
                [
                    Type::from_type_vec_preserve_untyped(vec![left_key, right_key]),
                    left_value,
                    right_value,
                ],
                parse_result,
                scope,
            );
            merged_value = Type::from_type_vec_preserve_untyped(vec![merged_value, conflict_value]);
        }
        Type::Hash(Some(Box::new(merged_key)), Some(Box::new(merged_value)))
    }

    pub(in crate::inference) fn record_fields_key_type(fields: &[RecordField]) -> Type {
        Type::from_type_vec(
            fields
                .iter()
                .map(|field| Self::record_key_type(&field.key))
                .collect(),
        )
    }

    pub(in crate::inference) fn record_fields_value_type(fields: Vec<RecordField>) -> Type {
        Type::from_type_vec(fields.into_iter().map(|field| field.value).collect())
    }

    pub(in crate::inference) fn record_key_from_literal_type(ty: &Type) -> Option<RecordKey> {
        match ty {
            Type::LiteralSymbol(name) => Some(RecordKey::Symbol((name.clone()).to_string())),
            Type::LiteralString(name) => Some(RecordKey::String(name.clone())),
            _ => None,
        }
    }

    fn merge_optional_boxed_type(existing: Option<Box<Type>>, other: Type) -> Type {
        existing
            .map(|value| value.union_with(other.clone()))
            .unwrap_or(other)
    }

    pub(in crate::inference) fn merge_optional_boxed_type_refining_untyped(
        existing: Option<Box<Type>>,
        other: Type,
    ) -> Type {
        match existing.as_deref() {
            Some(Type::Untyped) => other,
            Some(value) => value.clone().union_with(other),
            None => other,
        }
    }
}
