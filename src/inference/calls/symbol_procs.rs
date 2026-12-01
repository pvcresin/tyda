//! `&:symbol` blocks.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_inject_symbol_proc(
        &mut self,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let args = call_node.arguments()?;
        let arg_list: Vec<_> = args.arguments().iter().collect();
        if arg_list.is_empty() {
            return None;
        }
        let sym_name = Self::extract_symbol_literal_name(arg_list.last().unwrap())?;
        let elem_type = Self::extract_element_type(receiver_type);
        let init_type = if arg_list.len() >= 2 {
            Some(self.infer_node_type(class_name, &arg_list[0], parse_result, scope))
        } else {
            None
        };
        let base = match init_type {
            Some(init) => Type::from_type_vec(vec![init, elem_type.clone()]),
            None => elem_type.clone(),
        };
        // Resolve binary op overload like `Int#+(Int) -> Int` by treating the
        // accumulator *and* the element as the argument candidate.
        if let Some(ty) =
            self.resolve_binary_op_via_overloads(&base, &sym_name, std::slice::from_ref(&elem_type))
        {
            return Some(ty);
        }
        let result = self.resolve_method_on_type(&base, &sym_name);
        if result == Type::Untyped {
            None
        } else {
            Some(result)
        }
    }

    pub(in crate::inference) fn resolve_symbol_to_proc(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block_raw = call_node.block()?;
        let block_arg = block_raw.as_block_argument_node()?;
        let expr = block_arg.expression()?;
        let normalized_receiver_type = Self::normalize_union_receiver(receiver_type);
        if let Some(receiver_class) = self.type_to_class_name(&normalized_receiver_type) {
            let method_is_singleton = matches!(normalized_receiver_type, Type::Singleton(_));
            if self.registry.method_call_has_user_source_definition(
                &receiver_class,
                method_name,
                method_is_singleton,
            ) {
                return None;
            }
        }
        let (call_arg_types, call_kw_arg_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        let call_arg_count = call_arg_types
            .len()
            .max(Self::call_node_positional_arg_count(call_node));

        let receiver_type = &normalized_receiver_type;

        if let Node::LocalVariableReadNode { .. } = &expr {
            let lvar = expr.as_local_variable_read_node()?;
            let var_name = String::from_utf8_lossy(lvar.name().as_slice()).to_string();
            let var_type = scope.get(&var_name)?.clone();
            if let Type::Proc(proc_type) = &var_type {
                let resolved = self.proc_block_argument_return_type(
                    &proc_type.return_type,
                    proc_type.param_count(),
                    receiver_type,
                    method_name,
                );
                return Some(self.rebuild_method_return_with_block_result(
                    receiver_type,
                    method_name,
                    &resolved,
                    call_arg_count,
                    &call_arg_types,
                    &call_kw_arg_types,
                ));
            }
            return None;
        }

        if let Node::CallNode { .. } = &expr {
            if let Type::Proc(proc_type) =
                self.infer_node_type(class_name, &expr, parse_result, scope)
            {
                let resolved = self.proc_block_argument_return_type(
                    &proc_type.return_type,
                    proc_type.param_count(),
                    receiver_type,
                    method_name,
                );
                return Some(self.rebuild_method_return_with_block_result(
                    receiver_type,
                    method_name,
                    &resolved,
                    call_arg_count,
                    &call_arg_types,
                    &call_kw_arg_types,
                ));
            }
            return None;
        }

        let sym_name = if let Node::SymbolNode { .. } = &expr {
            let sym = expr.as_symbol_node()?;
            String::from_utf8_lossy(sym.unescaped()).to_string()
        } else {
            return None;
        };

        self.resolve_sym_to_proc_with_name(
            receiver_type,
            method_name,
            &sym_name,
            call_arg_count,
            &call_arg_types,
            &call_kw_arg_types,
        )
    }

    fn resolve_sym_to_proc_with_name(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        sym_name: &str,
        call_arg_count: usize,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
    ) -> Option<Type> {
        let rbs_block_context = self.rbs_block_overload_context_for_call(
            receiver_type,
            method_name,
            call_arg_count,
            call_arg_types,
            call_kw_arg_types,
        );
        let elem_type = rbs_block_context
            .as_ref()
            .and_then(|(overload, type_vars)| {
                let rbs_block = overload.method_type.block.as_ref()?;
                Self::substitute_rbs_function_positional_param_types(
                    &rbs_block.function_type,
                    type_vars,
                    receiver_type,
                    1,
                )
                .into_iter()
                .next()
            })
            .filter(|ty| *ty != Type::Untyped)
            .unwrap_or_else(|| Self::symbol_proc_subject_type(receiver_type, method_name));
        let sym_return_type = self.resolve_symbol_proc_return_type(&elem_type, sym_name);

        if matches!(method_name, "transform_values" | "transform_values!")
            && let Some(result) =
                self.rebuild_hash_transform_values_symbol_proc(receiver_type, sym_name)
        {
            return Some(result);
        }

        if matches!(method_name, "transform_keys" | "transform_keys!")
            && let Some(result) =
                self.rebuild_hash_transform_keys_symbol_proc(receiver_type, sym_name)
        {
            return Some(result);
        }

        if self.rails_feature_enabled() {
            match method_name {
                "index_by" => {
                    return Some(Type::Hash(
                        Some(Box::new(sym_return_type)),
                        Some(Box::new(elem_type)),
                    ));
                }
                "index_with" => {
                    return Some(Type::Hash(
                        Some(Box::new(elem_type)),
                        Some(Box::new(sym_return_type)),
                    ));
                }
                _ => {}
            }
        }

        if let Some(result) = Self::hash_entry_symbol_proc_call_result(
            receiver_type,
            method_name,
            &sym_return_type,
            call_arg_count,
        ) {
            return Some(result);
        }

        if method_name == "sort_by"
            && call_arg_count == 0
            && matches!(receiver_type, Type::Array(_) | Type::Tuple(_))
        {
            return Some(Self::rebuild_array_with_elem(receiver_type, &elem_type));
        }

        if matches!(method_name, "map!" | "collect!") {
            return Some(Type::Array(Some(Box::new(sym_return_type))));
        }

        if Self::type_is_lazy_enumerator(receiver_type) {
            match method_name {
                "map" | "collect" => {
                    return Some(Self::lazy_enumerator_type(sym_return_type, receiver_type));
                }
                "filter_map" => {
                    return Some(Self::lazy_enumerator_type(
                        Self::strip_filter_map_falsy(sym_return_type),
                        receiver_type,
                    ));
                }
                "flat_map" | "collect_concat" => {
                    return Some(Self::lazy_enumerator_type(
                        Type::from_type_vec_preserve_untyped(Self::flatten_nested_element_types(
                            &sym_return_type,
                            1,
                        )),
                        receiver_type,
                    ));
                }
                "select" | "filter" | "find_all" | "reject" | "take_while" | "drop_while" => {
                    return Some(Self::lazy_enumerator_type(elem_type, receiver_type));
                }
                _ => {}
            }
        }

        if method_name == "filter_map" {
            return Some(Type::Array(Some(Box::new(Self::strip_filter_map_falsy(
                sym_return_type,
            )))));
        }

        if method_name == "sum" && sym_return_type != Type::Untyped {
            return Some(sym_return_type.widen());
        }

        if method_name == "transform_values!"
            && let Some(result) =
                Self::rebuild_hash_with_value_type(receiver_type, &sym_return_type)
        {
            return Some(result);
        }

        if method_name == "transform_keys!"
            && let Some(result) = Self::rebuild_hash_with_key_type(receiver_type, &sym_return_type)
        {
            return Some(result);
        }

        let (overload, mut type_vars) = rbs_block_context?;
        let rbs_mt = overload.method_type;

        if let Some(rbs_block) = &rbs_mt.block {
            self.resolve_method_type_params_from_block_return(
                &rbs_mt,
                &rbs_block.function_type.return_type,
                &sym_return_type,
                receiver_type,
                &mut type_vars,
            );
        }

        let method_return = Self::substitute_rbs_return_type_vars(
            &rbs_mt.function_type.return_type,
            &type_vars,
            receiver_type,
        );

        if let Some(refined) =
            self.refine_symbol_proc_filter_call_return(receiver_type, method_name, sym_name)
        {
            return Some(refined);
        }

        if Self::array_filter_keeps_predicate_true(method_name).is_some()
            && (matches!(receiver_type, Type::Array(_) | Type::Tuple(_))
                || Self::is_array_yielding_enumerable_class(receiver_type)
                || !Self::is_concrete(&method_return))
        {
            return Some(Self::array_filter_call_result(
                method_name,
                Self::rebuild_array_with_elem(receiver_type, &elem_type),
            ));
        }

        // As with a block, a return bound from the symbol's method keeps its references.
        if Self::is_concrete(&method_return) || !Self::is_concrete(&sym_return_type) {
            Some(method_return)
        } else {
            None
        }
    }

    pub(in crate::inference) fn resolve_rbs_no_arg_method_return_on_type(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        include_universal_fallbacks: bool,
    ) -> Option<Type> {
        let cls = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&cls);
        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut base_type_vars = self.class_type_vars_from_args(&cls, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(&cls, &receiver_type_args, &mut base_type_vars);
        self.seed_source_each_elem_type_var(&cls, &mut base_type_vars);
        let overloads = self.collect_owned_rbs_overloads(
            &cls,
            method_name,
            matches!(receiver_type, Type::Singleton(_)),
            include_universal_fallbacks,
        );
        let empty_arg_types = Vec::new();
        let empty_kw_arg_types = HashMap::new();
        let mut relation_cache = HashMap::new();

        for wants_blockless in [true, false] {
            for overload in overloads.iter().filter(|overload| {
                if wants_blockless {
                    overload.method_type.block.is_none()
                } else {
                    overload.method_type.block.is_some()
                        && Self::rbs_method_type_callable_without_block(&overload.method_type)
                }
            }) {
                let mt = &overload.method_type;
                if !Self::rbs_function_type_accepts_positional_arg_count(&mt.function_type, 0)
                    || !self.rbs_method_type_accepts_call(
                        mt,
                        &empty_arg_types,
                        &empty_kw_arg_types,
                        receiver_type,
                        &mut relation_cache,
                    )
                {
                    continue;
                }

                let mut type_vars = self.class_type_vars_for_method_owner(
                    &cls,
                    receiver_type,
                    &overload.owner_class,
                );
                for (name, ty) in &base_type_vars {
                    type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
                }
                if !mt.type_params.is_empty() {
                    self.resolve_method_type_params_from_arg_types(
                        mt,
                        &empty_arg_types,
                        &empty_kw_arg_types,
                        receiver_type,
                        &mut type_vars,
                    );
                    if !mt
                        .type_params
                        .iter()
                        .all(|param| type_vars.contains_key(param.as_str()))
                    {
                        continue;
                    }
                }

                let mut return_type = Self::substitute_rbs_return_type_vars(
                    &mt.function_type.return_type,
                    &type_vars,
                    receiver_type,
                );
                if return_type != Type::Untyped
                    && mt
                        .annotations
                        .iter()
                        .any(|annotation| annotation == "implicitly-returns-nil")
                {
                    return_type = return_type.union_with(Type::Nil);
                }
                if return_type != Type::Untyped && Self::is_concrete(&return_type) {
                    return Some(return_type);
                }
            }
        }

        None
    }

    pub(in crate::inference) fn resolve_symbol_proc_return_type(
        &mut self,
        elem_type: &Type,
        sym_name: &str,
    ) -> Type {
        if sym_name == "itself" {
            return elem_type.clone();
        }

        if let Some(array_edge_type) = Self::resolve_array_edge_no_arg_call(elem_type, sym_name) {
            return array_edge_type;
        }

        if let Some(match_data_type) =
            Self::resolve_match_data_symbol_proc_return(elem_type, sym_name)
        {
            return match_data_type;
        }

        if let Some(literal_type) = Self::resolve_literal_no_arg_method(elem_type, sym_name) {
            return literal_type;
        }

        let sym_return_type = self.resolve_method_on_type(elem_type, sym_name);
        let sym_return_type = self.resolve_receiver_method_refs(&sym_return_type);
        let waits_on_method_return = matches!(
            sym_return_type,
            Type::ReceiverMethodRef(_, _) | Type::MethodReturnRef(_, _) | Type::BlockCallRef(..)
        );
        if sym_return_type != Type::Untyped && !waits_on_method_return {
            return sym_return_type;
        }

        if let Some(return_type) =
            self.resolve_rbs_no_arg_method_return_on_type(elem_type, sym_name, true)
        {
            return return_type;
        }

        // A class written in Ruby may define the method in another file, so it resolves once
        // every return is known. A class that RBS declares (a core class, say) and that
        // lacks the method does not have it.
        if waits_on_method_return
            && self
                .type_to_class_name(elem_type)
                .is_some_and(|class_name| {
                    self.registry
                        .class_data_for(&class_name)
                        .is_none_or(|data| {
                            data.methods
                                .iter()
                                .all(|method| method.origin != MethodOrigin::RbsFile)
                        })
                })
        {
            return sym_return_type;
        }

        Type::Untyped
    }

    fn resolve_match_data_symbol_proc_return(receiver_type: &Type, sym_name: &str) -> Option<Type> {
        let captures = Self::match_data_capture_types(receiver_type)?;
        match sym_name {
            "captures" | "deconstruct" => Some(Type::Tuple(captures)),
            "to_a" => {
                let mut slots = vec![Type::String];
                slots.extend(captures);
                Some(Type::Tuple(slots))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn symbol_proc_subject_type(
        receiver_type: &Type,
        method_name: &str,
    ) -> Type {
        match method_name {
            "then" | "yield_self" => receiver_type.clone(),
            "transform_keys" | "transform_keys!" => {
                let (key_type, _) = Self::exact_key_value_types_of(receiver_type);
                key_type
            }
            "transform_values" | "transform_values!" => {
                let (_, value_type) = Self::exact_key_value_types_of(receiver_type);
                value_type
            }
            _ => Self::enumerable_element_type(receiver_type),
        }
    }

    fn hash_entry_symbol_proc_call_result(
        receiver_type: &Type,
        method_name: &str,
        sym_return_type: &Type,
        call_arg_count: usize,
    ) -> Option<Type> {
        let entry_type = Self::exact_hash_entry_type(receiver_type)?;
        match method_name {
            "map" | "collect" if Self::is_concrete(sym_return_type) => {
                Some(Type::Array(Some(Box::new(sym_return_type.clone()))))
            }
            "filter_map" if Self::is_concrete(sym_return_type) => Some(Type::Array(Some(
                Box::new(Self::strip_filter_map_falsy(sym_return_type.clone())),
            ))),
            "sort_by" | "uniq" => Some(Type::Array(Some(Box::new(entry_type)))),
            "min_by" | "max_by" => {
                Self::hash_entry_extreme_call_result(receiver_type, call_arg_count)
            }
            "minmax_by" if call_arg_count == 0 => Self::hash_entry_minmax_type(receiver_type),
            "find" | "detect" => Some(entry_type.union_with(Type::Nil)),
            "group_by" if Self::is_concrete(sym_return_type) => Some(Type::Hash(
                Some(Box::new(sym_return_type.clone())),
                Some(Box::new(Type::Array(Some(Box::new(entry_type))))),
            )),
            "partition" => Some(Self::partition_tuple_type(entry_type.clone(), entry_type)),
            _ => None,
        }
    }

    pub(in crate::inference) fn rebuild_hash_transform_values_symbol_proc(
        &mut self,
        receiver_type: &Type,
        sym_name: &str,
    ) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => Some(Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_symbol_proc_return_type(&field.value, sym_name),
                        optional: field.optional,
                    })
                    .collect(),
            )),
            Type::Hash(_, _) => {
                let (_, value_type) = Self::exact_key_value_types_of(receiver_type);
                let mapped = self.resolve_symbol_proc_return_type(&value_type, sym_name);
                Self::rebuild_hash_with_value_type(receiver_type, &mapped)
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.rebuild_hash_transform_values_symbol_proc(part, sym_name)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn rebuild_hash_transform_keys_symbol_proc(
        &mut self,
        receiver_type: &Type,
        sym_name: &str,
    ) -> Option<Type> {
        match receiver_type {
            Type::Record(fields) => {
                let mut mapped_fields = Vec::with_capacity(fields.len());
                for field in fields {
                    let key_type = Self::record_key_type(&field.key);
                    let mapped_key_type = self.resolve_symbol_proc_return_type(&key_type, sym_name);
                    let Some(mapped_key) = Self::record_key_from_literal_type(&mapped_key_type)
                    else {
                        let all_key_type = Self::record_fields_key_type(fields);
                        let mapped_key_type =
                            self.resolve_symbol_proc_return_type(&all_key_type, sym_name);
                        return Self::rebuild_hash_with_key_type(receiver_type, &mapped_key_type);
                    };
                    Self::push_or_replace_record_field(
                        &mut mapped_fields,
                        RecordField {
                            key: mapped_key,
                            value: field.value.clone(),
                            optional: field.optional,
                        },
                    );
                }
                Some(Type::Record(mapped_fields))
            }
            Type::Hash(_, _) => {
                let (key_type, _) = Self::exact_key_value_types_of(receiver_type);
                let mapped = self.resolve_symbol_proc_return_type(&key_type, sym_name);
                Self::rebuild_hash_with_key_type(receiver_type, &mapped)
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| self.rebuild_hash_transform_keys_symbol_proc(part, sym_name))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn rebuild_method_return_with_block_result(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        block_result_type: &Type,
        call_arg_count: usize,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
    ) -> Type {
        let elem_type = Self::extract_element_type(receiver_type);
        if matches!(method_name, "then" | "yield_self") {
            return block_result_type.clone();
        }
        if matches!(method_name, "map!" | "collect!") {
            return Type::Array(Some(Box::new(block_result_type.clone())));
        }
        if method_name == "filter_map" {
            return Type::Array(Some(Box::new(Self::strip_filter_map_falsy(
                block_result_type.clone(),
            ))));
        }
        if method_name == "sum" && block_result_type != &Type::Untyped {
            return block_result_type.clone().widen();
        }
        if let Some(result) = Self::rebuild_hash_with_value_type(receiver_type, block_result_type)
            && matches!(method_name, "transform_values" | "transform_values!")
        {
            return result;
        }
        if let Some(result) = Self::rebuild_hash_with_key_type(receiver_type, block_result_type)
            && matches!(method_name, "transform_keys" | "transform_keys!")
        {
            return result;
        }
        if Self::array_filter_keeps_predicate_true(method_name).is_some() {
            return Self::array_filter_call_result(
                method_name,
                Self::rebuild_array_with_elem(receiver_type, &elem_type),
            );
        }

        let (overload, mut type_vars) = match self.rbs_block_overload_context_for_call(
            receiver_type,
            method_name,
            call_arg_count,
            call_arg_types,
            call_kw_arg_types,
        ) {
            Some(context) => context,
            None => {
                return self
                    .synthetic_active_record_block_method_return(
                        receiver_type,
                        method_name,
                        Some(block_result_type),
                    )
                    .unwrap_or(Type::Untyped);
            }
        };
        let rbs_mt = overload.method_type;

        if let Some(rbs_block) = &rbs_mt.block {
            self.resolve_method_type_params_from_block_return(
                &rbs_mt,
                &rbs_block.function_type.return_type,
                block_result_type,
                receiver_type,
                &mut type_vars,
            );
        }

        let method_return = Self::substitute_rbs_return_type_vars(
            &rbs_mt.function_type.return_type,
            &type_vars,
            receiver_type,
        );

        if Self::is_concrete(&method_return) {
            method_return
        } else {
            Type::Untyped
        }
    }

    pub(in crate::inference) fn refine_symbol_proc_filter_call_return(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        sym_name: &str,
    ) -> Option<Type> {
        if method_name != "partition"
            && !matches!(method_name, "find" | "detect")
            && Self::array_filter_keeps_predicate_true(method_name).is_none()
        {
            return None;
        }

        let elem_type = Self::enumerable_element_type(receiver_type);
        let (matched, remaining) = match sym_name {
            "nil?" => {
                let matched = self.narrow_type_by_kind_of_filter(&elem_type, "NilClass");
                let remaining = self.remaining_after_kind_of_target(&elem_type, "NilClass");
                (matched, remaining)
            }
            "itself" => {
                let truthy = Self::truthy_only(&elem_type);
                let falsy = Self::falsy_only(&elem_type);
                (truthy, falsy)
            }
            _ => return None,
        };
        if matches!(method_name, "find" | "detect") {
            return Some(matched.unwrap_or(Type::Nil).union_with(Type::Nil));
        }
        let predicate = (matched?, remaining?);
        if method_name == "partition" {
            return Some(Self::partition_tuple_type(predicate.0, predicate.1));
        }
        let narrowed_elem = if Self::array_filter_keeps_predicate_true(method_name)? {
            predicate.0
        } else {
            predicate.1
        };
        Some(Self::array_filter_call_result(
            method_name,
            Type::Array(Some(Box::new(narrowed_elem))),
        ))
    }
}
