//! Nodes whose type does not depend on the scope.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn literal_integer_type_from_digits(
        negative: bool,
        digits: &[u32],
    ) -> Type {
        let magnitude = match digits {
            [] => return Type::LiteralInteger(0),
            [low] => *low as u64,
            [low, high] => (*low as u64) | ((*high as u64) << 32),
            _ => return Type::Integer,
        };

        if negative {
            if magnitude < (1u64 << 63) {
                Type::LiteralInteger(-(magnitude as i64))
            } else if magnitude == (1u64 << 63) {
                Type::LiteralInteger(i64::MIN)
            } else {
                Type::Integer
            }
        } else if magnitude <= i64::MAX as u64 {
            Type::LiteralInteger(magnitude as i64)
        } else {
            Type::Integer
        }
    }

    pub(in crate::inference) fn context_free_node_type_cached(
        &mut self,
        node: &Node<'_>,
    ) -> Option<Type> {
        if self.record_hover_snapshots || !self.inline_assertion_comments.is_empty() {
            return None;
        }

        if !Self::is_context_free_cache_worthy(node) {
            return Self::infer_context_free_node_type(node);
        }

        let kind = Self::context_free_node_kind_tag(node)?;
        let loc = node.location();
        let key = (loc.start_offset(), loc.end_offset(), kind);
        if let Some(cached) = self.context_free_type_cache.get(&key) {
            return Some(cached.clone());
        }

        let ty = Self::infer_context_free_node_type(node)?;
        self.context_free_type_cache.insert(key, ty.clone());
        Some(ty)
    }

    fn is_context_free_cache_worthy(node: &Node<'_>) -> bool {
        matches!(node, Node::ArrayNode { .. } | Node::HashNode { .. })
    }

    fn context_free_node_kind_tag(node: &Node<'_>) -> Option<u8> {
        Some(match node {
            Node::NilNode { .. } => 1,
            Node::TrueNode { .. } => 2,
            Node::FalseNode { .. } => 3,
            Node::IntegerNode { .. } => 4,
            Node::FloatNode { .. } => 5,
            Node::StringNode { .. } => 6,
            Node::SymbolNode { .. } => 7,
            Node::ArrayNode { .. } => 8,
            Node::HashNode { .. } => 9,
            Node::RegularExpressionNode { .. } => 10,
            Node::RationalNode { .. } => 11,
            Node::ImaginaryNode { .. } => 12,
            Node::SourceEncodingNode { .. } => 13,
            Node::SourceFileNode { .. } => 14,
            Node::SourceLineNode { .. } => 15,
            _ => return None,
        })
    }

    pub(in crate::inference) fn infer_context_free_node_type(node: &Node<'_>) -> Option<Type> {
        let Some(_infer_guard) = InferNodeGuard::enter() else {
            return Some(Type::Untyped);
        };
        match node {
            Node::NilNode { .. }
            | Node::TrueNode { .. }
            | Node::FalseNode { .. }
            | Node::IntegerNode { .. }
            | Node::FloatNode { .. }
            | Node::StringNode { .. }
            | Node::SymbolNode { .. } => Self::literal_singleton_type_from_node(node),
            Node::ArrayNode { .. } => Self::infer_context_free_array_node_type(node),
            Node::HashNode { .. } => Self::infer_context_free_hash_node_type(node),
            Node::RegularExpressionNode { .. } => Some(Type::Class(Sym::new("Regexp"))),
            Node::RationalNode { .. } => Some(Type::Class(Sym::new("Rational"))),
            Node::ImaginaryNode { .. } => Some(Type::Class(Sym::new("Complex"))),
            Node::SourceEncodingNode { .. } => Some(Type::Class(Sym::new("Encoding"))),
            Node::SourceFileNode { .. } => Some(Type::String),
            Node::SourceLineNode { .. } => Some(Type::Integer),
            _ => None,
        }
    }

    fn infer_context_free_array_node_type(node: &Node<'_>) -> Option<Type> {
        let array_node = node.as_array_node().expect("must be ArrayNode");
        let elem_types: Vec<Type> = array_node
            .elements()
            .iter()
            .map(|elem| Self::infer_context_free_node_type(&elem))
            .collect::<Option<_>>()?;

        if elem_types.is_empty() {
            return Some(Type::Tuple(Vec::new()));
        }

        let projected = elem_types.iter().map(Self::type_complexity).sum::<usize>() + 1;
        if projected > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
            let merged = Type::from_type_vec(elem_types);
            Some(Type::Array(Some(Box::new(merged))))
        } else {
            Some(Type::Tuple(elem_types))
        }
    }

    pub(in crate::inference) fn infer_class_new_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let call_node = node.as_call_node()?;
        let superclass = Self::class_new_superclass_name(node, parse_result)
            .map(|name| {
                let resolved = self.resolve_constant_type_in_scope(&name, class_name);
                match resolved {
                    Type::Singleton(sym) => Type::Singleton(sym),
                    _ => Type::Singleton(Sym::new(name.trim_scope_prefix())),
                }
            })
            .unwrap_or_else(|| Type::Singleton(Sym::new("Object")));
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let mut block_scope = scope.fork_for_block();
            // The block runs with self = the new class, which has no name to resolve methods on.
            block_scope.self_override = Some(Type::Class(Sym::new("Class")));
            if let Some(params_node) = block.parameters() {
                self.bind_call_block_param_types(
                    class_name,
                    &params_node,
                    std::slice::from_ref(&superclass),
                    parse_result,
                    &mut block_scope,
                );
            }
            if let Some(body) = block.body() {
                let _ =
                    self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
            }
        }
        Some(superclass)
    }

    pub(in crate::inference) fn infer_array_new_type(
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
        if arg_nodes.len() > 2 {
            return None;
        }

        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            if arg_nodes.len() > 1 {
                return None;
            }
            let (elem_type, control_type) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                &[Type::Integer],
                parse_result,
                scope,
            );
            return Some(Type::Array(Some(Box::new(
                Self::include_optional_control_type(elem_type, &control_type),
            ))));
        }

        match arg_nodes.as_slice() {
            [] => Some(Type::Array(None)),
            [size] => {
                let element_type = Type::Nil;
                if Self::literal_singleton_type_from_node(size) == Some(Type::LiteralInteger(1)) {
                    Some(Type::Tuple(vec![element_type]))
                } else {
                    Some(Type::Array(Some(Box::new(element_type))))
                }
            }
            [_size, default] => {
                let default_type = self.infer_node_type(class_name, default, parse_result, scope);
                if Self::literal_singleton_type_from_node(_size) == Some(Type::LiteralInteger(1)) {
                    Some(Type::Tuple(vec![default_type]))
                } else {
                    Some(Type::Array(Some(Box::new(default_type))))
                }
            }
            _ => None,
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

    fn infer_context_free_hash_node_type(node: &Node<'_>) -> Option<Type> {
        let hash_node = node.as_hash_node().expect("must be HashNode");
        let elements: Vec<_> = hash_node.elements().iter().collect();

        if elements.is_empty() {
            return Some(Type::Hash(
                Some(Box::new(Type::Untyped)),
                Some(Box::new(Type::Untyped)),
            ));
        }

        let mut all_static_keys = true;
        let preserve_record_shape = elements.len() <= Self::MAX_PRECISE_RECORD_LITERAL_FIELDS;
        if !preserve_record_shape {
            crate::guard_stats::hit(crate::guard_stats::Guard::RecordLiteralFields);
        }
        let mut record_fields = Vec::new();
        let mut key_types = Vec::new();
        let mut value_types = Vec::new();

        for elem in &elements {
            let Node::AssocNode { .. } = elem else {
                return None;
            };
            let assoc = elem.as_assoc_node().expect("must be AssocNode");
            if Self::assoc_uses_hash_value_omission(elem, &assoc) {
                return None;
            }
            let key = assoc.key();
            let value = assoc.value();

            let val_type = if preserve_record_shape {
                Self::infer_context_free_node_type(&value)?
            } else {
                Self::widened_static_literal_node_type(&value)
                    .or_else(|| Self::infer_context_free_node_type(&value).map(|ty| ty.widen()))?
            };

            if preserve_record_shape {
                if let Some(key) = Self::record_key_from_node(&key) {
                    record_fields.push(RecordField {
                        key,
                        value: val_type.clone(),
                        optional: false,
                    });
                } else {
                    all_static_keys = false;
                }
            } else if !matches!(key, Node::SymbolNode { .. } | Node::StringNode { .. }) {
                all_static_keys = false;
            }

            let key_type = if preserve_record_shape {
                Self::infer_context_free_node_type(&key)?
            } else {
                Self::widened_static_literal_node_type(&key)
                    .or_else(|| Self::infer_context_free_node_type(&key).map(|ty| ty.widen()))?
            };
            Type::merge_into_vec(&mut key_types, key_type);
            Type::merge_into_vec(&mut value_types, val_type);
        }

        if all_static_keys && !record_fields.is_empty() {
            Some(Type::Record(record_fields))
        } else {
            let k = Type::from_type_vec(key_types);
            let v = Type::from_type_vec(value_types);
            Some(Type::Hash(Some(Box::new(k)), Some(Box::new(v))))
        }
    }

    pub(in crate::inference) fn assoc_uses_hash_value_omission(
        node: &Node<'_>,
        assoc: &ruby_prism::AssocNode<'_>,
    ) -> bool {
        if matches!(assoc.value(), Node::ImplicitNode { .. }) {
            return true;
        }
        let assoc_loc = node.location();
        let key_loc = assoc.key().location();
        if assoc_loc.start_offset() == key_loc.start_offset()
            && assoc_loc.end_offset() == key_loc.end_offset()
        {
            return true;
        }
        let raw = std::str::from_utf8(node.location().as_slice()).unwrap_or_default();
        let trimmed = raw.trim_end();
        trimmed.ends_with(':') && !trimmed.contains("=>")
    }
}
