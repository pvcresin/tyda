//! Effects of blocks passed to calls.

use crate::inference::*;

// Read once: an environment lookup takes a process-wide lock, and these are checked per block.
static BLOCK_WALK_STATS: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("TYDA_BLOCK_WALK_STATS").is_some());

impl<'a> InferenceEngine<'a> {
    /// Block parameter types for a call with an explicit receiver, from the receiver type,
    /// built-in iteration rules, the RBS block signature, or the source method's yields.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn receiver_call_block_param_types(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        receiver: &Node<'_>,
        receiver_type: &Type,
        method_name: &str,
        param_count: usize,
        rbs_block_seed: Option<&RbsBlockCallSeed>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        if method_name == "zip" {
            self.array_zip_block_param_types(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
                param_count,
            )
        } else if let Some(param_types) =
            self.refine_hash_entry_block_param_types(receiver_type, method_name, param_count)
        {
            Some(param_types)
        } else if let Some(param_types) = self.refine_fetch_block_param_types(
            class_name,
            receiver_type,
            method_name,
            call_node,
            param_count,
            parse_result,
            scope,
        ) {
            Some(param_types)
        } else if let Some(param_types) = self.enumerator_product_block_param_types(
            class_name,
            receiver_type,
            call_node,
            parse_result,
            scope,
            param_count,
        ) {
            Some(param_types)
        } else if method_name == "each_entry" {
            Some(Self::enumerable_yield_block_param_types(
                &Self::enumerable_element_type(receiver_type),
                param_count,
            ))
        } else if method_name == "scan" && Self::type_is_string_like(receiver_type) {
            self.string_scan_side_effect_param_types(
                call_node,
                class_name,
                parse_result,
                scope,
                param_count,
            )
        } else if matches!(method_name, "each_line" | "each_char" | "each_byte")
            && let Some(param_type) = self.literal_string_each_yield_type_for_call(
                class_name,
                receiver_type,
                call_node,
                method_name,
                parse_result,
                scope,
            )
        {
            Some(vec![param_type])
        } else if method_name == "step"
            && let Some(param_type) = self.numeric_step_element_type(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
            )
        {
            Some(vec![param_type])
        } else {
            let elem_type = Self::extract_element_type(receiver_type);
            match method_name {
                "each" | "find_each" => rbs_block_seed
                    .as_ref()
                    .map(|seed| seed.param_types.clone())
                    .or_else(|| Some(vec![elem_type])),
                "each_with_index" => Some(vec![elem_type, Type::Integer]),
                "each_slice" | "each_cons" => {
                    let window_size =
                        self.enumerable_window_size(call_node, class_name, parse_result, scope);
                    Some(Self::enumerable_window_block_param_types(
                        receiver_type,
                        method_name,
                        param_count,
                        window_size,
                    ))
                }
                "each_with_object" | "with_object" => self
                    .get_mutable_init_arg_type(call_node, class_name, parse_result, scope)
                    .map(|init_type| vec![elem_type, init_type]),
                "reduce" | "inject" => {
                    let acc_type = self
                        .get_mutable_init_arg_type(call_node, class_name, parse_result, scope)
                        .or_else(|| {
                            self.get_init_arg_type(call_node, class_name, parse_result, scope)
                        })
                        .unwrap_or_else(|| elem_type.clone());
                    Some(vec![acc_type, elem_type])
                }
                "slice_when" | "chunk_while" => Some(vec![elem_type.clone(), elem_type]),
                "with_index" => {
                    let mut params = vec![elem_type, Type::Integer];
                    while params.len() < param_count {
                        params.push(Type::Untyped);
                    }
                    Some(params)
                }
                "tap" => Some(vec![Self::mutable_accumulator_seed_type(
                    receiver,
                    receiver_type.clone(),
                )]),
                _ => None,
            }
        }
        .or_else(|| rbs_block_seed.as_ref().map(|seed| seed.param_types.clone()))
        .or_else(|| {
            let resolved_receiver = self.try_resolve_receiver_inline(class_name, receiver_type);
            let receiver_class = self.type_to_class_name(&resolved_receiver)?;
            let receiver_class = self
                .registry
                .resolve_class_name_for_type_name(&receiver_class, class_name)
                .unwrap_or(receiver_class);
            let param_types = self.resolve_user_defined_block_param_types(
                &receiver_class,
                method_name,
                Self::receiver_is_singleton_dispatch(receiver, scope.singleton_dispatch),
                0,
            )?;
            let (positional_arg_types, keyword_arg_types) = self
                .collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
            Some(Self::substitute_user_defined_block_param_types(
                param_types,
                &positional_arg_types,
                &keyword_arg_types,
            ))
        })
    }

    /// A block call on an unknown or deferred receiver gets no value walk. In the receiver chain
    /// or an argument of a statement call (`x.then { }.tap { |a| a.y }`,
    /// `update(names: x.reject { |a| a.y })`), the statement's walk enters it here once, like a
    /// statement call.
    fn process_unwalked_operand_blocks(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if self.unwalked_receiver_blocks.is_empty() {
            return;
        }
        let mut scan = UnwalkedBlockCalls {
            engine: self,
            class_name,
            parse_result,
            scope,
        };
        if let Some(receiver) = call_node.receiver() {
            ruby_prism::Visit::visit(&mut scan, &receiver);
        }
        if let Some(arguments) = call_node.arguments() {
            ruby_prism::Visit::visit_arguments_node(&mut scan, &arguments);
        }
    }

    pub(in crate::inference) fn process_call_block_side_effects(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        self.process_unwalked_operand_blocks(class_name, call_node, parse_result, scope);
        if self.process_rspec_dsl_call(class_name, call_node, parse_result, scope) {
            return;
        }
        let Some(block_raw) = call_node.block() else {
            return;
        };
        let Some(block) = block_raw.as_block_node() else {
            return;
        };
        // The enclosing walk discards its scope, and the value pass already walked this block.
        if self.in_discarded_block_walk
            && self
                .value_walked_blocks
                .contains(&block.location().start_offset())
        {
            return;
        }
        let Some(body) = block.body() else {
            return;
        };
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let is_current_self = call_node
            .receiver()
            .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }));
        let block_invocation = self.call_block_invocation(
            class_name,
            call_node,
            &method_name,
            is_current_self,
            parse_result,
            scope,
        );
        if block_invocation == IterationCardinality::Never {
            return;
        }
        if *BLOCK_WALK_STATS {
            use std::sync::atomic::{AtomicU64, Ordering};
            static WALKS: AtomicU64 = AtomicU64::new(0);
            let walks = WALKS.fetch_add(1, Ordering::Relaxed) + 1;
            if walks.is_multiple_of(1_000) {
                eprintln!(
                    "block-walks={walks} offset={} locals={}",
                    block.location().start_offset(),
                    scope.locals_len_for_stats()
                );
            }
        }

        let mut block_scope = scope.fork_for_block();
        self.mark_callback_record_arguments_may_mutate(call_node, scope, &mut block_scope);
        let block_local_names = Self::block_scoped_local_names(&block, parse_result);
        let mut block_self_type = None;
        let named_requireds =
            Self::extract_block_required_param_infos_from_source(&block, parse_result);
        let has_only_simple_positional_params = block
            .parameters()
            .is_some_and(|params| Self::block_has_only_simple_positional_params(&params));
        let has_only_plain_required_params = block
            .parameters()
            .is_some_and(|params| Self::block_has_only_plain_required_params(&params));
        if let Some(receiver) = call_node.receiver() {
            let receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
            if matches!(method_name.as_ref(), "instance_eval" | "instance_exec") {
                block_scope.self_override =
                    Some(self.instance_eval_block_self_type(class_name, &receiver_type));
                self.bind_instance_exec_block_params(
                    class_name,
                    call_node,
                    method_name.as_ref(),
                    &block,
                    parse_result,
                    scope,
                    &mut block_scope,
                );
                let _ =
                    self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
                *scope = self.merge_block_scope_locals(scope, &block_scope, &block_local_names);
                return;
            }
            let tap_receiver_alias = if method_name == "tap" {
                self.resolve_alias_assignment_source(class_name, &receiver, parse_result, scope)
                    .map(|(target, _)| target)
            } else {
                None
            };
            if let Some(receiver_class) = self.type_to_class_name(&receiver_type) {
                let method_is_singleton =
                    Self::receiver_is_singleton_dispatch(&receiver, scope.singleton_dispatch);
                block_self_type = self.resolve_user_defined_block_self_type(
                    &receiver_class,
                    method_name.as_ref(),
                    method_is_singleton,
                    0,
                );
            }
            if self.fetch_block_definitely_skipped(
                class_name,
                &receiver_type,
                method_name.as_ref(),
                call_node,
                parse_result,
                scope,
            ) {
                return;
            }
            let param_count = Self::block_positional_param_count(&block);
            let rbs_block_seed = self.rbs_block_seed_for_side_effects(
                class_name,
                &receiver_type,
                method_name.as_ref(),
                call_node,
                param_count,
                parse_result,
                scope,
            );
            if block_self_type.is_none() {
                block_self_type = rbs_block_seed
                    .as_ref()
                    .and_then(|seed| seed.self_type.clone());
            }
            if block_self_type.is_none() {
                let current_self_type = scope.current_self_type(class_name);
                block_self_type = self.dsl_plugin_block_self_type(
                    Some(&receiver_type),
                    &current_self_type,
                    method_name.as_ref(),
                );
            }
            let side_effect_param_types = self.receiver_call_block_param_types(
                class_name,
                call_node,
                &receiver,
                &receiver_type,
                method_name.as_ref(),
                param_count,
                rbs_block_seed.as_ref(),
                parse_result,
                scope,
            );

            if has_only_plain_required_params && !named_requireds.is_empty() {
                if let Some(param_types) = side_effect_param_types {
                    let init_arg_alias = if Self::uses_mutable_seed_arg(method_name.as_ref()) {
                        self.get_init_arg_alias(call_node, class_name, parse_result, scope)
                    } else {
                        None
                    };
                    let accumulator_param_index =
                        if Self::is_each_with_object_like(method_name.as_ref()) {
                            Some(1)
                        } else if Self::is_reduce_like(method_name.as_ref())
                            && init_arg_alias.is_some()
                        {
                            Some(0)
                        } else {
                            None
                        };
                    let destructures_single_yield = param_types.len() == 1
                        && named_requireds.len() > 1
                        && accumulator_param_index.is_none()
                        && method_name != "tap";
                    if destructures_single_yield {
                        if let Some(params_node) = block.parameters() {
                            self.bind_call_block_param_types(
                                class_name,
                                &params_node,
                                &param_types,
                                parse_result,
                                &mut block_scope,
                            );
                        }
                    } else {
                        for (idx, (name, _, _)) in named_requireds.iter().enumerate() {
                            let ty = param_types.get(idx).cloned().unwrap_or_else(|| {
                                if Self::is_unresolved_call_arg_type(&receiver_type)
                                    || matches!(
                                        receiver_type,
                                        Type::IvarRef(_) | Type::GlobalVariableRef(_)
                                    )
                                {
                                    Type::Untyped
                                } else {
                                    Type::Nil
                                }
                            });
                            if accumulator_param_index == Some(idx) {
                                Self::set_block_param_or_alias(
                                    &mut block_scope,
                                    name,
                                    ty,
                                    init_arg_alias.clone(),
                                );
                            } else if method_name == "tap" && idx == 0 {
                                Self::set_block_param_or_alias(
                                    &mut block_scope,
                                    name,
                                    ty,
                                    tap_receiver_alias.clone(),
                                );
                            } else {
                                block_scope.set(name, ty);
                            }
                        }
                    }
                } else {
                    for (name, _, _) in &named_requireds {
                        block_scope.set(name, Type::Untyped);
                    }
                }
            } else if let Some(params_node) = block.parameters()
                && let Some(param_types) = side_effect_param_types
            {
                self.bind_call_block_param_types(
                    class_name,
                    &params_node,
                    &param_types,
                    parse_result,
                    &mut block_scope,
                );
                if let Some(seed) = &rbs_block_seed {
                    self.bind_block_keyword_param_types(
                        class_name,
                        &params_node,
                        &seed.keyword_param_types,
                        parse_result,
                        &mut block_scope,
                    );
                }
                if Self::is_each_with_object_like(method_name.as_ref())
                    && let Some(name) = Self::simple_required_block_param_name_at(&params_node, 1)
                {
                    let obj_type = self
                        .get_mutable_init_arg_type(call_node, class_name, parse_result, scope)
                        .unwrap_or(Type::Untyped);
                    let init_arg_alias =
                        self.get_init_arg_alias(call_node, class_name, parse_result, scope);
                    Self::set_block_param_or_alias(
                        &mut block_scope,
                        &name,
                        obj_type,
                        init_arg_alias,
                    );
                }
            } else if let Some(params_node) = block.parameters()
                && !has_only_simple_positional_params
            {
                self.bind_block_param_types(
                    class_name,
                    &params_node,
                    &[Type::Untyped],
                    parse_result,
                    &mut block_scope,
                );
            }
        } else if let Some(params_node) = block.parameters()
            && let Some((owner_class, method_is_singleton)) =
                if let Some(self_type) = &scope.self_override {
                    self.type_to_class_name(self_type)
                        .map(|owner| (owner, matches!(self_type, Type::Singleton(_))))
                } else {
                    Some((class_name.to_string(), scope.singleton_dispatch))
                }
            && let Some(param_types) = self.resolve_user_defined_block_param_types(
                &owner_class,
                method_name.as_ref(),
                method_is_singleton,
                0,
            )
        {
            block_self_type = self.resolve_user_defined_block_self_type(
                &owner_class,
                method_name.as_ref(),
                method_is_singleton,
                0,
            );
            self.bind_block_param_types(
                class_name,
                &params_node,
                &param_types,
                parse_result,
                &mut block_scope,
            );
        } else if let Some(params_node) = block.parameters()
            && !has_only_simple_positional_params
            && let Some((owner_class, method_is_singleton)) =
                if let Some(self_type) = &scope.self_override {
                    self.type_to_class_name(self_type)
                        .map(|owner| (owner, matches!(self_type, Type::Singleton(_))))
                } else {
                    Some((class_name.to_string(), scope.singleton_dispatch))
                }
        {
            block_self_type = self.resolve_user_defined_block_self_type(
                &owner_class,
                method_name.as_ref(),
                method_is_singleton,
                0,
            );
            self.bind_block_param_types(
                class_name,
                &params_node,
                &[Type::Untyped],
                parse_result,
                &mut block_scope,
            );
        } else if call_node.receiver().is_none() {
            block_self_type = if let Some(self_type) = &scope.self_override {
                self.type_to_class_name(self_type).and_then(|owner_class| {
                    self.resolve_user_defined_block_self_type(
                        &owner_class,
                        method_name.as_ref(),
                        matches!(self_type, Type::Singleton(_)),
                        0,
                    )
                })
            } else {
                self.resolve_user_defined_block_self_type(
                    class_name,
                    method_name.as_ref(),
                    scope.singleton_dispatch,
                    0,
                )
            };
            if let Some(params_node) = block.parameters() {
                self.bind_block_param_types(
                    class_name,
                    &params_node,
                    &[Type::Untyped],
                    parse_result,
                    &mut block_scope,
                );
            }
        }
        if block_self_type.is_none() {
            let current_self_type = scope.current_self_type(class_name);
            block_self_type =
                self.dsl_plugin_block_self_type(None, &current_self_type, method_name.as_ref());
        }
        if has_only_plain_required_params && !named_requireds.is_empty() {
            Self::set_named_block_param_definition_locations(
                &mut block_scope,
                &named_requireds,
                parse_result.source(),
            );
            self.record_named_block_param_hover_snapshots(
                class_name,
                scope,
                &named_requireds,
                &block_scope,
                parse_result.source(),
            );
        }
        if let Some(block_self_type) = block_self_type {
            block_scope.self_override = Some(block_self_type);
        }
        if has_only_plain_required_params
            && let Some((name, _, _)) = named_requireds.get(1)
            && method_name == "each_with_index"
            && !block_scope.locals.contains_key(name)
        {
            block_scope.set(name, Type::Integer);
        }
        let _ = self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
        *scope = if block_invocation == IterationCardinality::AtLeastOnce {
            self.replace_with_block_scope_locals(scope, &block_scope, &block, &block_local_names)
        } else {
            self.merge_block_scope_locals(scope, &block_scope, &block_local_names)
        };
    }

    /// How often the source method dispatched by `call_node` runs a literal block.
    fn call_block_invocation(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        is_current_self: bool,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> IterationCardinality {
        let target = if is_current_self {
            scope
                .self_override
                .is_none()
                .then(|| (class_name.to_string(), scope.singleton_dispatch))
        } else {
            call_node.receiver().and_then(|receiver| {
                let receiver_type =
                    self.infer_node_type(class_name, &receiver, parse_result, scope);
                let receiver_class = self.type_to_class_name(&receiver_type)?;
                let singleton =
                    Self::receiver_is_singleton_dispatch(&receiver, scope.singleton_dispatch);
                Some((receiver_class, singleton))
            })
        };
        let Some((owner, singleton)) = target else {
            return IterationCardinality::Maybe;
        };
        self.source_block_invocation(
            &owner,
            method_name,
            singleton,
            Some(call_node),
            &mut Vec::new(),
        )
    }

    /// The call's literal positional arguments, with those no branch reads left out.
    fn branched_literal_args(
        call_node: &ruby_prism::CallNode<'_>,
        def: &LiteralBranchedDef,
    ) -> Option<Vec<Option<LiteralArg>>> {
        let arguments = call_node.arguments()?;
        let mut literals = Vec::new();
        for (index, argument) in arguments.arguments().iter().enumerate() {
            if matches!(
                argument,
                Node::SplatNode { .. } | Node::ForwardingArgumentsNode { .. }
            ) {
                break;
            }
            literals.push(
                def.branched_params
                    .contains(&index)
                    .then(|| LiteralArg::from_node(&argument))
                    .flatten(),
            );
        }
        literals.iter().any(Option::is_some).then_some(literals)
    }

    /// `===` on a literal class can be redefined; a `when` then decides nothing statically.
    fn literal_case_equality_is_standard(&self) -> bool {
        const OWNERS: [&str; 11] = [
            "Symbol",
            "Integer",
            "Numeric",
            "String",
            "NilClass",
            "TrueClass",
            "FalseClass",
            "Comparable",
            "Object",
            "Kernel",
            "BasicObject",
        ];
        let redefines = |registry: &TypeRegistry| {
            OWNERS.into_iter().any(|owner| {
                ["===", "=="].into_iter().any(|method_name| {
                    registry
                        .lookup_method_def(owner, method_name, false)
                        .is_some_and(|method| !method.origin.is_rbs_file_source())
                })
            })
        };
        !redefines(&self.registry) && !self.external_rbs.is_some_and(redefines)
    }

    fn block_flow_for_call(
        &mut self,
        flow: BlockFlowSummary,
        call_node: Option<&ruby_prism::CallNode<'_>>,
        (owner, method_name, is_singleton): (&str, &str, bool),
    ) -> BlockFlowSummary {
        let (Some(call_node), Some(def)) = (call_node, flow.literal_branched_def.clone()) else {
            return flow;
        };
        let Some(literals) = Self::branched_literal_args(call_node, &def) else {
            return flow;
        };
        let select_case_arms = self.literal_case_equality_is_standard();
        let key = (
            owner.to_string(),
            method_name.to_string(),
            is_singleton,
            literals,
            select_case_arms,
        );
        if let Some((cached_def, cached)) = self.literal_block_flows.get(&key)
            && Arc::ptr_eq(cached_def, &def)
        {
            return cached.clone();
        }
        let Some(computed) =
            block_flow::summarize_block_flow_for_literals(&def, &key.3, select_case_arms)
        else {
            return flow;
        };
        self.literal_block_flows
            .insert(key, (def, computed.clone()));
        computed
    }

    pub(in crate::inference) fn source_block_invocation(
        &mut self,
        owner_class: &str,
        method_name: &str,
        is_singleton: bool,
        call_node: Option<&ruby_prism::CallNode<'_>>,
        visiting: &mut Vec<(String, String, bool)>,
    ) -> IterationCardinality {
        let (owner, is_singleton) =
            self.block_dispatch_owner(owner_class, method_name, is_singleton);
        let key = (owner.clone(), method_name.to_string(), is_singleton);
        if visiting.contains(&key) {
            return IterationCardinality::Maybe;
        }
        let is_source = self
            .registry
            .lookup_method_def(&owner, method_name, is_singleton)
            .is_some_and(|method| method.origin.is_user_source());
        let flow = self
            .registry
            .lookup_method_block_meta(&owner, method_name, is_singleton)
            .and_then(|meta| meta.block_flow.clone());
        let (true, Some(flow)) = (is_source, flow) else {
            return IterationCardinality::Maybe;
        };
        let flow = self.block_flow_for_call(flow, call_node, (&owner, method_name, is_singleton));
        if flow.must_invoke {
            return IterationCardinality::AtLeastOnce;
        }
        let forwarded = flow.forward.as_ref().map(|forward| {
            visiting.push(key);
            let target =
                self.source_block_invocation(&owner, &forward.name, is_singleton, None, visiting);
            visiting.pop();
            (target, forward.must)
        });
        match forwarded {
            Some((IterationCardinality::AtLeastOnce, true)) => IterationCardinality::AtLeastOnce,
            Some((IterationCardinality::Never, _)) | None if !flow.may_invoke => {
                IterationCardinality::Never
            }
            _ => IterationCardinality::Maybe,
        }
    }
}

/// Walks the outermost calls whose block still waits for a walk; each call's own walk enters
/// the blocks below it. Blocks and lambdas are left to their own walks.
struct UnwalkedBlockCalls<'e, 'a, 'p, 'r> {
    engine: &'e mut InferenceEngine<'a>,
    class_name: &'e str,
    parse_result: &'p ParseResult<'r>,
    scope: &'e mut Scope,
}

impl<'pr> ruby_prism::Visit<'pr> for UnwalkedBlockCalls<'_, '_, '_, '_> {
    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        if let Some(block) = node.block().and_then(|block| block.as_block_node())
            && self
                .engine
                .unwalked_receiver_blocks
                .remove(&block.location().start_offset())
        {
            self.engine.process_call_block_side_effects(
                self.class_name,
                node,
                self.parse_result,
                self.scope,
            );
            return;
        }
        ruby_prism::visit_call_node(self, node);
    }

    fn visit_block_node(&mut self, _node: &ruby_prism::BlockNode<'pr>) {}

    fn visit_lambda_node(&mut self, _node: &ruby_prism::LambdaNode<'pr>) {}

    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}
}
