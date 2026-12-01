//! Enumerator and Enumerable methods.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_literal_string_each_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(method_name, "each_line" | "each_char" | "each_byte") {
            return None;
        }

        let block = call_node.block()?.as_block_node()?;
        let param_type = self.literal_string_each_yield_type_for_call(
            class_name,
            receiver_type,
            call_node,
            method_name,
            parse_result,
            scope,
        )?;
        let (_, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            std::slice::from_ref(&param_type),
            parse_result,
            scope,
        );
        let result = Self::include_optional_control_type(receiver_type.clone(), &control_type);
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

    pub(in crate::inference) fn resolve_numeric_step_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let elem_type = self.numeric_step_element_type(
            class_name,
            receiver_type,
            call_node,
            parse_result,
            scope,
        )?;
        let param_types = Self::enumerable_yield_block_param_types(
            &elem_type,
            Self::block_positional_param_count(&block),
        );
        let (_, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        let result = Self::include_optional_control_type(receiver_type.clone(), &control_type);
        let arg_types =
            self.call_node_positional_arg_types(class_name, call_node, parse_result, scope);
        self.rbs_return_allows_refined_result_inner(
            receiver_type,
            "step",
            &arg_types,
            true,
            &result,
        )
        .then_some(result)
    }

    pub(in crate::inference) fn resolve_numeric_step_no_block_call(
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
        let elem_type = self.numeric_step_element_type(
            class_name,
            receiver_type,
            call_node,
            parse_result,
            scope,
        )?;
        Some(Self::enumerator_type(elem_type, &receiver_type.widen()))
    }

    pub(in crate::inference) fn resolve_to_enum_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(method_name, "to_enum" | "enum_for") || call_node.block().is_some() {
            return None;
        }

        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        let (target_name, target_args) = if let Some(first_arg) = arg_nodes.first() {
            let names =
                self.static_dispatch_names_from_arg(class_name, first_arg, parse_result, scope)?;
            if names.len() != 1 {
                return None;
            }
            (names[0].clone(), &arg_nodes[1..])
        } else {
            ("each".to_string(), &[][..])
        };

        let skip_positionals = if arg_nodes.is_empty() { 0 } else { 1 };
        let (target_arg_types, target_kw_types) = self.collect_call_arg_types_with_kw_skip(
            call_node,
            parse_result,
            class_name,
            scope,
            skip_positionals,
        );
        if let Some(owner_class) = self.type_to_class_name(receiver_type) {
            let method_is_singleton = matches!(receiver_type, Type::Singleton(_));
            if let Some(yield_type) = self.user_defined_method_yield_type_for_call(
                &owner_class,
                &target_name,
                method_is_singleton,
                &target_arg_types,
                &target_kw_types,
            ) {
                return Some(Self::enumerator_type(yield_type, &Type::Untyped));
            }
        }

        let builtin_result = match target_name.as_str() {
            "each" if target_args.is_empty() => Some(Self::enumerator_type(
                Self::enumerable_element_type(receiver_type),
                receiver_type,
            )),
            "each_with_index" if target_args.is_empty() => {
                let elem_type = Self::enumerable_element_type(receiver_type);
                Some(Self::enumerator_type(
                    Type::Tuple(vec![elem_type, Type::Integer]),
                    receiver_type,
                ))
            }
            "each_key" if target_args.is_empty() && Self::type_is_hash_like(receiver_type) => {
                let (key_type, _) = Self::exact_key_value_types_of(receiver_type);
                Some(Self::enumerator_type(key_type, receiver_type))
            }
            "each_value" if target_args.is_empty() && Self::type_is_hash_like(receiver_type) => {
                let (_, value_type) = Self::exact_key_value_types_of(receiver_type);
                Some(Self::enumerator_type(value_type, receiver_type))
            }
            "each_pair" if target_args.is_empty() && Self::type_is_hash_like(receiver_type) => {
                let (key_type, value_type) = Self::exact_key_value_types_of(receiver_type);
                Some(Self::enumerator_type(
                    Type::Tuple(vec![key_type, value_type]),
                    receiver_type,
                ))
            }
            "each_slice" | "each_cons" if target_args.len() == 1 => {
                let window_size = self.enumerable_window_size_from_node(
                    class_name,
                    &target_args[0],
                    parse_result,
                    scope,
                );
                Some(Self::enumerable_window_enumerator_type(
                    receiver_type,
                    &target_name,
                    window_size,
                ))
            }
            "scan" if target_args.len() == 1 && Self::type_is_string_like(receiver_type) => {
                let capture_count = self.string_scan_capture_count_from_pattern(
                    &target_args[0],
                    class_name,
                    parse_result,
                    scope,
                )?;
                Some(Self::enumerator_type(
                    Self::string_scan_match_type(capture_count),
                    receiver_type,
                ))
            }
            "each_line" if target_args.len() <= 2 && Self::type_is_string_like(receiver_type) => {
                Some(Self::enumerator_type(Type::String, receiver_type))
            }
            "each_char" if target_args.is_empty() && Self::type_is_string_like(receiver_type) => {
                Some(Self::enumerator_type(Type::String, receiver_type))
            }
            "each_byte" | "each_codepoint"
                if target_args.is_empty() && Self::type_is_string_like(receiver_type) =>
            {
                Some(Self::enumerator_type(Type::Integer, receiver_type))
            }
            _ => None,
        };
        if builtin_result.is_some() {
            return builtin_result;
        }

        None
    }

    pub(in crate::inference) fn resolve_each_entry_no_block_call(
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Option<Type> {
        if method_name != "each_entry" || call_node.block().is_some() {
            return None;
        }

        Some(Self::enumerator_type(
            Self::enumerable_element_type(receiver_type),
            receiver_type,
        ))
    }

    pub(in crate::inference) fn resolve_enumerator_singleton_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(receiver_type, Type::Singleton(name) if name == "Enumerator") {
            return None;
        }

        match method_name {
            "produce" => {
                self.resolve_enumerator_produce_call(class_name, call_node, parse_result, scope)
            }
            "product" => {
                self.resolve_enumerator_product_call(class_name, call_node, parse_result, scope)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_object_space_each_object_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if method_name != "each_object"
            || !matches!(receiver_type, Type::Singleton(name) if name == "ObjectSpace")
        {
            return None;
        }

        let (positionals, kw_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        if positionals.len() > 1 || !kw_types.is_empty() {
            return None;
        }

        let elem_type = self.object_space_each_object_element_type(positionals.first());
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let (_block_return, control_type) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                std::slice::from_ref(&elem_type),
                parse_result,
                scope,
            );
            return Some(Self::include_optional_control_type(
                Type::Integer,
                &control_type,
            ));
        }

        if call_node.block().is_some() {
            return Some(Type::Integer);
        }

        Some(Self::enumerator_type(elem_type, &Type::Integer))
    }

    fn object_space_each_object_element_type(&mut self, module_type: Option<&Type>) -> Type {
        match module_type {
            Some(Type::Singleton(name)) => {
                self.ensure_class_available(name);
                Self::class_name_to_type(name)
            }
            Some(Type::Union(parts)) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| self.object_space_each_object_element_type(Some(part)))
                    .collect(),
            ),
            _ => Type::Untyped,
        }
    }

    fn resolve_enumerator_produce_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let (positionals, _) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        if positionals.len() > 1 {
            return None;
        }

        let previous_type = positionals.first().cloned().unwrap_or(Type::Nil);
        let yielded_type = if let Some(block) = call_node.block()?.as_block_node() {
            let (block_return, control_type) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                std::slice::from_ref(&previous_type),
                parse_result,
                scope,
            );
            Self::include_optional_control_type(block_return, &control_type)
        } else {
            self.resolve_enumerator_produce_block_argument(
                class_name,
                call_node,
                &previous_type,
                parse_result,
                scope,
            )?
        };

        let yielded_type = if let Some(initial_type) = positionals.first() {
            Type::from_type_vec_preserve_untyped(vec![initial_type.clone(), yielded_type])
        } else {
            yielded_type
        };

        Some(Self::enumerator_type(yielded_type, &Type::Bot))
    }

    fn resolve_enumerator_produce_block_argument(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        previous_type: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block_arg = call_node.block()?.as_block_argument_node()?;
        let expr = block_arg.expression()?;

        if let Some(sym_name) = Self::extract_symbol_literal_name(&expr) {
            return Some(self.resolve_symbol_proc_return_type(previous_type, &sym_name));
        }

        if let Type::Proc(proc_type) = self.infer_node_type(class_name, &expr, parse_result, scope)
        {
            let ProcType {
                params,
                return_type,
                ..
            } = *proc_type;
            let resolved = if params.is_empty() {
                return_type
            } else {
                Self::substitute_param_refs(&return_type, std::slice::from_ref(previous_type))
            };
            return Some(self.resolve_receiver_method_refs(&resolved));
        }

        None
    }

    fn resolve_enumerator_product_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let elem_type =
            self.enumerator_product_element_type(class_name, call_node, parse_result, scope)?;

        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let param_types = Self::single_yield_array_block_param_types(
                &elem_type,
                Self::block_positional_param_count(&block),
            );
            let (_, control_type) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                &param_types,
                parse_result,
                scope,
            );
            return Some(Self::include_optional_control_type(
                Type::Nil,
                &control_type,
            ));
        }

        Some(Self::enumerator_type(
            elem_type,
            &Type::Class(Sym::new("Enumerator::Product")),
        ))
    }

    pub(in crate::inference) fn enumerator_product_block_param_types(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        param_count: usize,
    ) -> Option<Vec<Type>> {
        if !matches!(receiver_type, Type::Singleton(name) if name == "Enumerator")
            || String::from_utf8_lossy(call_node.name().as_slice()) != "product"
        {
            return None;
        }

        let elem_type =
            self.enumerator_product_element_type(class_name, call_node, parse_result, scope)?;
        Some(Self::single_yield_array_block_param_types(
            &elem_type,
            param_count,
        ))
    }

    fn enumerator_product_element_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let mut slots = Vec::new();
        let Some(args) = call_node.arguments() else {
            return Some(Type::Tuple(slots));
        };

        for arg in args.arguments().iter() {
            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                slots.extend(Self::product_splat_each_entry_types(&ty)?);
                continue;
            }

            let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
            let ty = self.resolve_receiver_method_refs(&ty);
            slots.push(Self::each_entry_element_type(&ty)?);
        }

        Some(Type::Tuple(slots))
    }

    fn product_splat_each_entry_types(ty: &Type) -> Option<Vec<Type>> {
        match ty {
            Type::Tuple(elems) => elems.iter().map(Self::each_entry_element_type).collect(),
            Type::Union(parts) => {
                let mut elem_types = Vec::new();
                for part in parts {
                    for elem in Self::product_splat_each_entry_types(part)? {
                        Type::merge_into_vec(&mut elem_types, elem);
                    }
                }
                Some(elem_types)
            }
            _ => None,
        }
    }

    fn each_entry_element_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Array(_) | Type::Tuple(_) | Type::Hash(_, _) | Type::Record(_) => {
                Some(Self::enumerable_element_type(ty))
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(Self::each_entry_element_type)
                    .collect::<Option<_>>()?;
                Some(Type::from_type_vec_preserve_untyped(resolved))
            }
            Type::Class(_) | Type::Generic { .. } => {
                let elem = Self::enumerable_element_type(ty);
                if matches!(elem, Type::Untyped) && Self::nominal_base_name(ty) != Some("Range") {
                    None
                } else {
                    Some(elem)
                }
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_enumerable_chain_call(
        &self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_types: &[Type],
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Option<Type> {
        if method_name != "chain" || call_node.block().is_some() {
            return None;
        }
        if !Self::is_known_enumerable_chain_receiver(receiver_type) {
            return None;
        }

        let receiver_elem = Self::enumerable_element_type(receiver_type);
        if matches!(receiver_elem, Type::Untyped) && call_arg_types.is_empty() {
            return None;
        }

        let mut elem_types = vec![receiver_elem];
        for arg_type in call_arg_types {
            elem_types.push(Self::enumerable_element_type(arg_type));
        }
        let elem_type = Self::union_preserving_array_variants(elem_types);
        Some(Type::Generic {
            base: Sym::new("Enumerator::Chain"),
            args: vec![elem_type].into(),
        })
    }

    pub(in crate::inference) fn is_known_enumerable_chain_receiver(ty: &Type) -> bool {
        match ty {
            Type::Array(_) | Type::Tuple(_) | Type::Hash(_, _) | Type::Record(_) => true,
            Type::Union(parts) => parts.iter().all(Self::is_known_enumerable_chain_receiver),
            _ => matches!(
                Self::nominal_base_name(ty),
                Some("Enumerator" | "Enumerator::Lazy" | "Enumerator::Chain" | "Range" | "Set")
            ),
        }
    }

    pub(in crate::inference) fn resolve_lazy_enumerator_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::type_is_lazy_enumerator(receiver_type) {
            return None;
        }
        let block = call_node.block()?.as_block_node()?;
        let elem_type = Self::enumerable_element_type(receiver_type);
        if matches!(elem_type, Type::Untyped) {
            return None;
        }

        match method_name {
            "map" | "collect" | "filter_map" | "flat_map" | "collect_concat" => {
                let param_types = Self::enumerable_yield_block_param_types(
                    &elem_type,
                    Self::block_positional_param_count(&block),
                );
                let (block_return, control) = self.infer_block_return_with_param_types(
                    class_name,
                    &block,
                    &param_types,
                    parse_result,
                    scope,
                );
                let mapped = match method_name {
                    "filter_map" => Self::strip_filter_map_falsy(block_return),
                    "flat_map" | "collect_concat" => Type::from_type_vec_preserve_untyped(
                        Self::flatten_nested_element_types(&block_return, 1),
                    ),
                    _ => block_return,
                };
                Some(Self::include_optional_control_type(
                    Self::lazy_enumerator_type(mapped, receiver_type),
                    &control,
                ))
            }
            "select" | "filter" | "find_all" | "reject" | "take_while" | "drop_while" => {
                let param_types = Self::enumerable_yield_block_param_types(
                    &elem_type,
                    Self::block_positional_param_count(&block),
                );
                let (_block_return, control) = self.infer_block_return_with_param_types(
                    class_name,
                    &block,
                    &param_types,
                    parse_result,
                    scope,
                );
                Some(Self::include_optional_control_type(
                    Self::lazy_enumerator_type(elem_type, receiver_type),
                    &control,
                ))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_lazy_enumerator_no_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::type_is_lazy_enumerator(receiver_type) {
            return None;
        }
        let elem_type = Self::enumerable_element_type(receiver_type);
        if matches!(elem_type, Type::Untyped) {
            return None;
        }

        match method_name {
            "force" if call_node.arguments().is_none() => {
                Some(Type::Array(Some(Box::new(elem_type))))
            }
            "eager" if call_node.arguments().is_none() => {
                let return_type = Self::lazy_enumerator_return_type(receiver_type);
                Some(Self::enumerator_type(elem_type, &return_type))
            }
            "take" | "drop"
                if call_node
                    .arguments()
                    .is_some_and(|args| args.arguments().iter().count() == 1) =>
            {
                Some(Self::lazy_enumerator_type(elem_type, receiver_type))
            }
            "compact" if call_node.arguments().is_none() => Some(Self::lazy_enumerator_type(
                Self::without_nil(&elem_type).unwrap_or(elem_type),
                receiver_type,
            )),
            "grep" | "grep_v"
                if call_node
                    .arguments()
                    .is_some_and(|args| args.arguments().iter().count() == 1) =>
            {
                let narrowed = self
                    .resolve_grep_no_block(
                        class_name,
                        receiver_type,
                        call_node,
                        method_name,
                        parse_result,
                        scope,
                    )
                    .map(|ty| Self::extract_element_type(&ty))
                    .unwrap_or(elem_type);
                Some(Self::lazy_enumerator_type(narrowed, receiver_type))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn type_is_lazy_enumerator(ty: &Type) -> bool {
        Self::nominal_base_name(ty) == Some("Enumerator::Lazy")
    }

    pub(in crate::inference) fn lazy_enumerator_type(
        elem_type: Type,
        receiver_type: &Type,
    ) -> Type {
        Type::Generic {
            base: Sym::new("Enumerator::Lazy"),
            args: vec![elem_type, Self::lazy_enumerator_return_type(receiver_type)].into(),
        }
    }

    fn lazy_enumerator_return_type(receiver_type: &Type) -> Type {
        if Self::nominal_base_name(receiver_type) == Some("Enumerator::Lazy") {
            Self::extract_type_args(receiver_type)
                .into_iter()
                .nth(1)
                .unwrap_or(Type::Void)
        } else {
            Type::Void
        }
    }

    pub(in crate::inference) fn infer_enumerator_new_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let mut block_scope = scope.fork_for_branch();
        let yielder_type = Type::Class(Sym::new("Enumerator::Yielder"));

        if let Some(params_node) = block.parameters() {
            self.bind_block_param_types(
                class_name,
                &params_node,
                std::slice::from_ref(&yielder_type),
                parse_result,
                &mut block_scope,
            );
            Self::mark_enumerator_yielder_params(&params_node, &mut block_scope);
        } else if self.supports_it_parameter() {
            block_scope.set("it", yielder_type);
            block_scope.mark_enumerator_yielder("it");
        }

        let return_type = if let Some(body) = block.body() {
            self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope)
        } else {
            Type::Nil
        };
        let return_type = Self::include_optional_control_type(
            return_type,
            &(!block_scope.break_types.is_empty())
                .then(|| Self::merge_reachable_types(block_scope.break_types.clone())),
        );
        let yield_type = if block_scope.enumerator_yielded_types.is_empty() {
            Type::Untyped
        } else {
            Self::merge_enumerator_yielded_types(block_scope.enumerator_yielded_types)
        };
        Some(Self::enumerator_type(yield_type, &return_type))
    }

    pub(in crate::inference) fn infer_lazy_enumerator_new_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let arg_nodes: Vec<_> = call_node.arguments()?.arguments().iter().collect();
        if arg_nodes.is_empty() || arg_nodes.len() > 2 {
            return None;
        }
        let source_node = arg_nodes.first()?;
        if matches!(source_node, Node::SplatNode { .. }) {
            return None;
        }
        let source_type = self.infer_node_type(class_name, source_node, parse_result, scope);
        if !Self::is_known_enumerable_chain_receiver(&source_type) {
            return None;
        }
        let source_elem_type = Self::enumerable_element_type(&source_type);
        if matches!(source_elem_type, Type::Untyped) {
            return None;
        }
        if let Some(size_node) = arg_nodes.get(1) {
            let _ = self.infer_node_type(class_name, size_node, parse_result, scope);
        }

        let mut block_scope = scope.fork_for_branch();
        let yielder_type = Type::Class(Sym::new("Enumerator::Yielder"));
        let source_param_types = match &source_type {
            Type::Hash(_, _) | Type::Record(_) => {
                let (key_type, value_type) = Self::exact_key_value_types_of(&source_type);
                vec![key_type, value_type]
            }
            _ => Self::enumerable_yield_block_param_types(
                &source_elem_type,
                Self::block_positional_param_count(&block).saturating_sub(1),
            ),
        };
        let mut block_param_types = vec![yielder_type.clone()];
        block_param_types.extend(source_param_types);

        if let Some(params_node) = block.parameters() {
            self.bind_block_param_types(
                class_name,
                &params_node,
                &block_param_types,
                parse_result,
                &mut block_scope,
            );
            if let Some(numbered) = params_node.as_numbered_parameters_node() {
                for (index, ty) in block_param_types
                    .iter()
                    .take(usize::from(numbered.maximum()))
                    .enumerate()
                {
                    block_scope.set(&format!("_{}", index.saturating_add(1)), ty.clone());
                }
            }
            Self::mark_enumerator_yielder_params(&params_node, &mut block_scope);
        } else if self.supports_it_parameter() {
            block_scope.set("it", yielder_type);
            block_scope.mark_enumerator_yielder("it");
        }

        if let Some(body) = block.body() {
            let _ = self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
        }
        let yield_type = if block_scope.enumerator_yielded_types.is_empty() {
            Type::Untyped
        } else {
            Self::merge_enumerator_yielded_types(block_scope.enumerator_yielded_types)
        };
        Some(Type::Generic {
            base: Sym::new("Enumerator::Lazy"),
            args: vec![yield_type, Type::Void].into(),
        })
    }

    fn merge_enumerator_yielded_types(types: Vec<Type>) -> Type {
        if types.is_empty() {
            return Type::Untyped;
        }
        let tuple_len = types
            .iter()
            .map(|ty| match ty {
                Type::Tuple(slots) => Some(slots.len()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .and_then(|lengths| {
                let first = *lengths.first()?;
                lengths.iter().all(|len| *len == first).then_some(first)
            });
        if let Some(tuple_len) = tuple_len {
            let mut merged_slots = Vec::with_capacity(tuple_len);
            for index in 0..tuple_len {
                let mut slot_types = Vec::new();
                for ty in &types {
                    if let Type::Tuple(slots) = ty
                        && let Some(slot) = slots.get(index)
                    {
                        Type::merge_into_vec(&mut slot_types, slot.clone());
                    }
                }
                merged_slots.push(Type::from_type_vec_preserve_untyped(slot_types));
            }
            return Type::Tuple(merged_slots);
        }
        Type::from_type_vec_preserve_untyped(types)
    }

    fn mark_enumerator_yielder_params(params_node: &Node<'_>, scope: &mut Scope) {
        if let Some(bp) = params_node.as_block_parameters_node() {
            if let Some(inner_params) = bp.parameters()
                && let Some(first) = inner_params.requireds().iter().next()
                && let Some(name) = Self::extract_param_name(&first)
            {
                scope.mark_enumerator_yielder(&name);
            }
        } else if let Some(np) = params_node.as_numbered_parameters_node() {
            if np.maximum() >= 1 {
                scope.mark_enumerator_yielder("_1");
            }
        } else if params_node.as_it_parameters_node().is_some() {
            scope.mark_enumerator_yielder("it");
        }
    }

    pub(in crate::inference) fn record_enumerator_yielder_emissions_from_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> bool {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if !matches!(method_name.as_ref(), "<<" | "yield") {
            return false;
        }

        let Some(receiver) = call_node.receiver() else {
            return false;
        };
        let receiver_is_yielder = self.record_enumerator_yielder_emissions_from_receiver(
            class_name,
            &receiver,
            parse_result,
            scope,
        );
        let receiver_is_direct_yielder = Self::extract_local_var_name(&receiver)
            .is_some_and(|name| scope.is_enumerator_yielder(&name));

        if method_name == "<<" && receiver_is_yielder {
            let emitted =
                self.enumerator_yielder_append_arg_type(class_name, call_node, parse_result, scope);
            scope.add_enumerator_yielded_type(emitted);
            return true;
        }
        if method_name == "yield" && receiver_is_direct_yielder {
            let emitted =
                self.enumerator_yielder_yield_arg_type(class_name, call_node, parse_result, scope);
            scope.add_enumerator_yielded_type(emitted);
        }

        false
    }

    fn record_enumerator_yielder_emissions_from_receiver(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> bool {
        if let Some(name) = Self::extract_local_var_name(receiver) {
            return scope.is_enumerator_yielder(&name);
        }
        if let Some(call_node) = receiver.as_call_node() {
            return self.record_enumerator_yielder_emissions_from_call(
                class_name,
                &call_node,
                parse_result,
                scope,
            );
        }
        false
    }

    fn enumerator_yielder_append_arg_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0)
            .0
            .into_iter()
            .next()
            .unwrap_or(Type::Nil)
    }

    fn enumerator_yielder_yield_arg_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let (arg_types, _) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        match arg_types.len() {
            0 => Type::Nil,
            1 => arg_types.into_iter().next().unwrap(),
            _ => Type::Tuple(arg_types),
        }
    }

    pub(in crate::inference) fn record_enumerator_yielder_block_argument_emission(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<()> {
        let block_arg = call_node.block()?.as_block_argument_node()?;
        let expr = block_arg.expression()?;
        let yielder_name = Self::extract_local_var_name(&expr)?;
        if !scope.is_enumerator_yielder(&yielder_name) {
            return None;
        }

        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let receiver_type = if let Some(receiver) = call_node.receiver() {
            self.infer_node_type(class_name, &receiver, parse_result, scope)
        } else {
            scope.current_self_type(class_name)
        };
        let receiver_type = self.resolve_receiver_method_refs(&receiver_type);
        let param_count = Self::enumerator_yielder_block_argument_param_count(
            &receiver_type,
            method_name.as_ref(),
        );
        let param_types = if method_name == "zip" {
            self.array_zip_block_param_types(
                class_name,
                &receiver_type,
                call_node,
                parse_result,
                scope,
                param_count,
            )
        } else if let Some(param_types) = self.refine_hash_entry_block_param_types(
            &receiver_type,
            method_name.as_ref(),
            param_count,
        ) {
            Some(param_types)
        } else if let Some(param_types) = self.refine_fetch_block_param_types(
            class_name,
            &receiver_type,
            method_name.as_ref(),
            call_node,
            param_count,
            parse_result,
            scope,
        ) {
            Some(param_types)
        } else if method_name == "scan" && Self::type_is_string_like(&receiver_type) {
            self.string_scan_side_effect_param_types(
                call_node,
                class_name,
                parse_result,
                scope,
                param_count,
            )
        } else {
            self.rbs_block_seed_for_side_effects(
                class_name,
                &receiver_type,
                method_name.as_ref(),
                call_node,
                param_count,
                parse_result,
                scope,
            )
            .map(|seed| seed.param_types)
        }?;

        scope.add_enumerator_yielded_type(Self::enumerator_yielder_emit_type_from_params(
            param_types,
        ));
        Some(())
    }

    fn enumerator_yielder_block_argument_param_count(
        receiver_type: &Type,
        method_name: &str,
    ) -> usize {
        if matches!(
            method_name,
            "zip" | "each_with_index" | "with_index" | "scan"
        ) {
            return 2;
        }
        if matches!(receiver_type, Type::Hash(_, _) | Type::Record(_))
            && matches!(
                method_name,
                "each"
                    | "each_pair"
                    | "map"
                    | "collect"
                    | "flat_map"
                    | "collect_concat"
                    | "filter_map"
                    | "sort"
                    | "sort_by"
                    | "min"
                    | "max"
                    | "minmax"
                    | "min_by"
                    | "max_by"
                    | "minmax_by"
                    | "group_by"
                    | "partition"
            )
        {
            return 2;
        }
        1
    }

    pub(in crate::inference) fn enumerator_yielder_emit_type_from_params(
        param_types: Vec<Type>,
    ) -> Type {
        match param_types.len() {
            0 => Type::Nil,
            1 => param_types.into_iter().next().unwrap(),
            _ => Type::Tuple(param_types),
        }
    }
}
