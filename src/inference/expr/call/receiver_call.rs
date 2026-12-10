//! Calls with an explicit receiver: inferring the receiver, the order of the dispatch stages, the general dispatch, and the result.

use super::*;

impl<'a> InferenceEngine<'a> {
    /// A call with an explicit receiver. `Break` skips the node's inline type assertion.
    pub(in crate::inference) fn infer_receiver_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        mut method_name: String,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> ControlFlow<Type, Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let mut receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
        if receiver_type == Type::Bot
            && !self.node_always_exits_in_method_scope(class_name, scope, &receiver)
            && Self::node_is_implicit_self_method_call(&receiver)
        {
            receiver_type = Type::Untyped;
        }
        let receiver_type = if receiver_type == Type::Untyped
            && matches!(
                receiver,
                Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
            ) {
            let path = self.resolve_constant_path(&receiver, parse_result);
            let bare = path.strip_prefix("::").unwrap_or(&path);
            if bare == "Unknown" {
                receiver_type
            } else {
                let resolved = self.resolve_constant_type_in_scope(&path, class_name);
                if resolved != Type::Untyped {
                    resolved
                } else {
                    Type::Singleton(Sym::new(bare))
                }
            }
        } else {
            receiver_type
        };
        // The class of a module's `self` answers now where every class that mixes the module
        // in answers alike: a class method the module brings along answers on the module, and
        // a method `Class` itself declares on `Class`. Any other call waits for those classes.
        let receiver_type = match receiver_type.module_self_class_owner() {
            Some(module) if self.module_brings_class_method(module, &method_name) => {
                Type::Singleton(module)
            }
            Some(_) if self.class_object_answers(&method_name) => Type::Class(Sym::new("Class")),
            _ => receiver_type,
        };
        // In a module, `self.name` reaches whatever the includer defines; a private
        // `Kernel` function such as `open` is only one guess.
        if matches!(receiver, Node::SelfNode { .. })
            && let Type::Class(name) = &receiver_type
            && self
                .registry
                .class_data_for(name.as_str())
                .is_some_and(|data| data.is_module)
            && {
                self.ensure_class_available(name.as_str());
                self.ensure_class_available("Kernel");
                true
            }
            && self
                .registry
                .resolve_method_call_owners(name.as_str(), &method_name, false)
                .first()
                .is_some_and(|(owner, _)| owner == "Kernel")
            && self.is_private_kernel_method(&method_name)
        {
            self.infer_argument_expressions(&call_node, class_name, parse_result, scope);
            return ControlFlow::Break(Type::Untyped);
        }
        if let Some(result) = self.dispatch_receiver_union_with_unknown_arm(
            class_name,
            node,
            &receiver,
            &receiver_type,
            parse_result,
            scope,
        ) {
            return ControlFlow::Break(result);
        }
        // Resolving again from these arms reuses the lookups they already settled.
        let resolved_arms = Self::resolution_can_yield_unknown_arm(&receiver_type)
            .then(|| self.resolve_receiver_method_refs_keeping_untyped(&receiver_type));
        if let Some(resolved_arms) = &resolved_arms
            && let Some(result) = self.dispatch_receiver_union_with_unknown_arm(
                class_name,
                node,
                &receiver,
                resolved_arms,
                parse_result,
                scope,
            )
        {
            return ControlFlow::Break(result);
        }
        let receiver_to_resolve = resolved_arms.as_ref().unwrap_or(&receiver_type);
        let track_deferred_block_receiver = (call_node.block().is_some()
            || call_node.arguments().is_some())
            && (self.defer_unresolved_body_call_sites || self.track_deferred_block_receiver_bodies)
            && self.active_method_body.is_some();
        let (receiver_type, has_deferred_receiver_candidate) = if track_deferred_block_receiver {
            let (resolved, has_deferred_method_ref) =
                self.resolve_receiver_method_refs_with_deferred_candidate(receiver_to_resolve);
            let has_deferred_ivar = Self::type_contains_method_ref(&resolved);
            (resolved, has_deferred_method_ref || has_deferred_ivar)
        } else {
            (
                self.resolve_receiver_method_refs(receiver_to_resolve),
                false,
            )
        };
        if has_deferred_receiver_candidate && let Some(body) = self.active_method_body.as_mut() {
            body.unresolved_block_receivers.insert(&receiver_type);
        }
        let is_safe_nav = call_node.is_safe_navigation();
        let active_support_try =
            matches!(method_name.as_str(), "try" | "try!") && self.rails_feature_enabled();
        let nil_safe_dispatch = is_safe_nav || active_support_try;
        let safe_nav_receiver_type = if nil_safe_dispatch {
            if Type::contains_deferred_receiver_ref(&receiver_type) {
                receiver_type.clone()
            } else {
                Self::remove_nil(&receiver_type)
            }
        } else {
            receiver_type.clone()
        };
        let safe_nav_receiver_type = self
            .active_record_records_receiver(
                &safe_nav_receiver_type,
                &method_name,
                call_node.block().is_some(),
            )
            .unwrap_or(safe_nav_receiver_type);
        let safe_nav_adds_nil = nil_safe_dispatch && Self::contains_nil(&receiver_type);
        let defer_safe_navigation = nil_safe_dispatch
            && !safe_nav_adds_nil
            && Type::contains_deferred_receiver_ref(&receiver_type);
        let call = ReceiverCall {
            class_name,
            node,
            receiver_type: &receiver_type,
            safe_nav_receiver_type: &safe_nav_receiver_type,
            nil_safe_dispatch,
            safe_nav_adds_nil,
            defer_safe_navigation,
            parse_result,
            scope,
        };
        let wrap = |ty: Type| call.wrap(ty);

        if method_name == "select" && self.rails_feature_enabled() {
            self.record_active_record_select_aliases(&receiver_type, &call_node);
        }
        let mut block_break_type: Option<Type> = None;
        let result = 'recv: {
            let watching_arguments = self.begin_argument_watch(&call_node, parse_result);
            let mut class_loads_before_args = self.class_loads;
            // Arguments collected for a plugin claim are reused by the dispatch below.
            let mut scoped_call_args = None;
            let early_result = 'early: {
                if let Some(result) = self.infer_receiver_call_overrides(&call, &method_name) {
                    break 'early Some(result);
                }
                class_loads_before_args = self.class_loads;
                if call_node.block().is_none() && plugins::plugin_claims_call_return(&method_name) {
                    let collected = self.collect_call_arg_types_scoped_with_rest_shape(
                        node,
                        parse_result,
                        class_name,
                        scope,
                    );
                    if collected.keywords.is_empty()
                        && let Some(call_ty) = self.dsl_plugin_call_return(
                            &safe_nav_receiver_type,
                            &method_name,
                            &collected.positional,
                        )
                    {
                        break 'early Some(wrap(call_ty));
                    }
                    scoped_call_args = Some(collected);
                }
                if let Some(result) =
                    self.infer_static_reflection_receiver_call(&call, &method_name)
                {
                    break 'early Some(result);
                }

                // `Struct.new` and `Data.define` classes alias `.[]` to `.new`.
                if let Type::Singleton(target) = &safe_nav_receiver_type
                    && method_name == "[]"
                    && self.registry.constructor_base_class(target).is_some()
                    && !self.singleton_method_has_source_override(target, "[]")
                {
                    method_name = "new".to_string();
                }
                self.infer_core_receiver_call(&call, &method_name)
            };
            if watching_arguments {
                // An early stage may compute its result from some arguments or none. A receiver
                // that never returns leaves the arguments unevaluated.
                let infer_missed = early_result.is_some() && safe_nav_receiver_type != Type::Bot;
                self.end_argument_watch(&call_node, infer_missed, class_name, parse_result, scope);
            }
            if let Some(result) = early_result {
                break 'recv result;
            }

            let mut arg_state = ReceiverCallArgs::default();
            if let Some(result) = self.collect_receiver_call_site(
                &call,
                &method_name,
                &mut scoped_call_args,
                &mut block_break_type,
                &mut arg_state,
            ) {
                break 'recv result;
            }

            if let Some(block_result) = arg_state.user_defined_block_call_result {
                break 'recv wrap(block_result);
            }
            if let Some(enum_result) = arg_state.user_defined_no_block_enumerator_result {
                break 'recv wrap(enum_result);
            }
            if let Some(result) = self.infer_receiver_call_framework_results(
                &call,
                &method_name,
                &arg_state.call_arg_types_for_generic,
            ) {
                break 'recv result;
            }

            let block_stage_result = if call_node.block().is_some() {
                self.infer_receiver_block_call(
                    &call,
                    &method_name,
                    &arg_state.call_arg_types_for_generic,
                    arg_state.block_uses_rbs_signature,
                    &mut arg_state.first_pass_block_return,
                )
            } else {
                self.infer_receiver_blockless_call(
                    &call,
                    &method_name,
                    &arg_state.call_arg_types_for_generic,
                    &arg_state.call_kw_arg_types_for_generic,
                )
            };
            if let Some(result) = block_stage_result {
                break 'recv result;
            }

            self.infer_receiver_call_fallback(
                &call,
                &method_name,
                &arg_state,
                class_loads_before_args,
            )
        };

        ControlFlow::Continue(self.finish_receiver_call(
            &call,
            &method_name,
            result,
            &block_break_type,
        ))
    }

    /// Results that settle a call before any method lookup: a method another file may still
    /// define, an exiting receiver, singleton methods on locals, runtime facts, refinements, and
    /// plugin overrides for gem stubs.
    fn infer_receiver_call_overrides(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            receiver_type,
            safe_nav_receiver_type,
            nil_safe_dispatch,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            // A class another file declares may define the method there, so a
            // core method found here waits for the merged definitions.
            // A reference keeps no arguments or block, so only a plain call waits.
            if call_node.arguments().is_none()
                && call_node.block().is_none()
                && let Type::Singleton(name) | Type::Class(name) = &safe_nav_receiver_type
                && self.other_file_class_method_waits(
                    name.as_str(),
                    method_name,
                    matches!(safe_nav_receiver_type, Type::Singleton(_)),
                )
            {
                break 'recv wrap(Type::ReceiverMethodRef(
                    Box::new(safe_nav_receiver_type.clone()),
                    Sym::new(method_name),
                ));
            }
            if *receiver_type == Type::Bot
                && self.node_always_exits_in_method_scope(class_name, scope, &receiver)
            {
                break 'recv Type::Bot;
            }
            if nil_safe_dispatch && *safe_nav_receiver_type == Type::Bot {
                break 'recv Type::Nil;
            }
            if let Some(local_result) = self.resolve_local_singleton_method_call(
                class_name,
                &receiver,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(local_result);
            }
            if let Some(translation) =
                Self::i18n_translation_return(safe_nav_receiver_type, method_name, &call_node)
            {
                break 'recv wrap(translation);
            }
            if let Some(runtime_result) = self.runtime_fact_call_result(
                class_name,
                &receiver,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(runtime_result);
            }
            if let Some(refined_result) = self.resolve_refinement_method_call(
                class_name,
                safe_nav_receiver_type,
                method_name,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(refined_result);
            }
            // gem plugin override hook: calls to a phantom stub (an undefined gem constant) get resolved to the wrong owner by the universal fallback (the owner walk / overload chain's Class/Module/Object -> Kernel tail), e.g. `Oj.load` -> `Kernel#load -> bool`. So we settle only the (receiver, method) pairs a plugin claims ahead of the rest of the resolution chain (including untyped; falling back to a deferred ref would let the registry's lazy resolution re-misresolve it without knowing about the plugin). The plugin itself judges "the receiver has no real definition of its own", so a real definition still wins.
            if call_node.block().is_none()
                && let Some(override_ty) =
                    self.dsl_plugin_method_return_override(safe_nav_receiver_type, method_name)
            {
                break 'recv wrap(override_ty);
            }
            return None;
        };
        Some(result)
    }

    /// Collects the arguments of a call on a receiver with a known class: records the call
    /// site and argument checks, and infers a block or enumerator result from a source method.
    pub(in crate::inference) fn collect_receiver_call_site(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        scoped_call_args: &mut Option<CollectedCallArgs>,
        block_break_type: &mut Option<Type>,
        arg_state: &mut ReceiverCallArgs,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let ReceiverCallArgs {
            call_arg_types_for_generic,
            call_kw_arg_types_for_generic,
            call_args_collected,
            user_defined_block_call_result,
            block_uses_rbs_signature,
            first_pass_block_return,
            user_defined_no_block_enumerator_result,
        } = arg_state;
        let result = 'recv: {
            if self.record_hover_snapshots && matches!(safe_nav_receiver_type, Type::Union(_)) {
                let collected = scoped_call_args.take().unwrap_or_else(|| {
                    self.collect_call_arg_types_scoped_with_rest_shape(
                        node,
                        parse_result,
                        class_name,
                        scope,
                    )
                });
                self.record_arg_check_site(
                    &call_node,
                    parse_result,
                    safe_nav_receiver_type,
                    method_name,
                    Self::receiver_is_singleton_dispatch(&receiver, scope.singleton_dispatch),
                    class_name,
                    scope.method_name.as_deref(),
                    scope.method_context_singleton_dispatch,
                    &collected.positional,
                    &collected.keywords,
                );
                *scoped_call_args = Some(collected);
            }
            if let Some(target_class) = self.type_to_class_name(safe_nav_receiver_type) {
                let CollectedCallArgs {
                    positional: mut arg_types,
                    keywords: mut kw_types,
                    mut keyword_rest_shape,
                    open_splat,
                } = scoped_call_args.take().unwrap_or_else(|| {
                    self.collect_call_arg_types_scoped_with_rest_shape(
                        node,
                        parse_result,
                        class_name,
                        scope,
                    )
                });
                let has_bot_argument = arg_types.iter().any(|ty| matches!(ty, Type::Bot))
                    || kw_types.values().any(|ty| matches!(ty, Type::Bot));
                if has_bot_argument
                    && (self.call_argument_always_exits(class_name, scope, &call_node)
                        || !self.call_arguments_include_bot_implicit_self_call(
                            &call_node,
                            &arg_types,
                            &kw_types,
                            parse_result,
                        ))
                {
                    break 'recv Type::Bot;
                }
                for ty in &mut arg_types {
                    if matches!(ty, Type::Bot) {
                        *ty = Type::Untyped;
                    }
                }
                for ty in kw_types.values_mut() {
                    if matches!(ty, Type::Bot) {
                        *ty = Type::Untyped;
                    }
                }
                if keyword_rest_shape
                    .as_deref()
                    .is_some_and(|ty| matches!(ty, Type::Bot))
                {
                    keyword_rest_shape = Some(Box::new(Type::Untyped));
                }
                *call_arg_types_for_generic = arg_types.clone();
                *call_kw_arg_types_for_generic = kw_types.clone();
                *call_args_collected = !has_bot_argument;
                let method_is_singleton =
                    Self::receiver_is_singleton_dispatch(&receiver, scope.singleton_dispatch);
                self.record_arg_check_site(
                    &call_node,
                    parse_result,
                    safe_nav_receiver_type,
                    method_name,
                    method_is_singleton,
                    class_name,
                    scope.method_name.as_deref(),
                    scope.method_context_singleton_dispatch,
                    &arg_types,
                    &kw_types,
                );
                if call_node.block().is_none() {
                    *user_defined_no_block_enumerator_result = self
                        .resolve_user_defined_no_block_enumerator_call(
                            &target_class,
                            method_name,
                            method_is_singleton,
                            &arg_types,
                            &kw_types,
                        )
                        .or_else(|| {
                            self.resolve_user_defined_blockless_call(
                                &target_class,
                                method_name,
                                method_is_singleton,
                                safe_nav_receiver_type,
                            )
                        })
                        .or_else(|| {
                            self.resolve_user_defined_generic_call(
                                &target_class,
                                method_name,
                                method_is_singleton,
                                &arg_types,
                            )
                        })
                        .or_else(|| {
                            self.resolve_workspace_argument_return(
                                &target_class,
                                method_name,
                                method_is_singleton,
                                &arg_types,
                            )
                        });
                }
                *block_uses_rbs_signature = self.block_call_uses_rbs_signature(
                    &target_class,
                    method_name,
                    method_is_singleton,
                    safe_nav_receiver_type,
                    (&arg_types, &kw_types),
                    &call_node,
                );
                let block = if matches!(
                    method_name,
                    "instance_eval" | "instance_exec" | "class_eval" | "module_eval"
                ) || (*block_uses_rbs_signature
                    && self.block_pass_chain == BlockPassChain::Bound)
                {
                    None
                } else {
                    let outer_chain = self.block_pass_chain;
                    if *block_uses_rbs_signature {
                        self.block_pass_chain = BlockPassChain::Unbound;
                    }
                    let mut block_scope = scope.fork_for_block();
                    let outer_discarded =
                        std::mem::replace(&mut self.in_discarded_block_walk, true);
                    let block = self.infer_user_defined_call_block_with_break(
                        &target_class,
                        method_name,
                        method_is_singleton,
                        Some(safe_nav_receiver_type),
                        class_name,
                        &call_node,
                        parse_result,
                        &mut block_scope,
                    );
                    self.in_discarded_block_walk = outer_discarded;
                    self.block_pass_chain = outer_chain;
                    block.map(|(block, break_type)| {
                        *block_break_type = break_type;
                        block
                    })
                };
                *first_pass_block_return = block.as_ref().map(|block| block.return_type.clone());
                if let Some(block) = block.as_ref() {
                    self.record_hover_block_return(&call_node, block.return_type.clone());
                }
                let forwarded_block = (block.is_none()
                    && Self::forwards_current_block_param(&call_node, scope))
                .then(Self::forwarded_block_sig);
                *user_defined_block_call_result = block
                    .as_ref()
                    .or(forwarded_block.as_ref())
                    .and_then(|block| {
                        self.resolve_user_defined_block_call_return(
                            &target_class,
                            method_name,
                            method_is_singleton,
                            &arg_types,
                            &kw_types,
                            block,
                        )
                    });
                if forwarded_block.is_some() && user_defined_block_call_result.is_none() {
                    self.late_block_forwards.push((
                        target_class.clone(),
                        method_name.to_string(),
                        method_is_singleton,
                    ));
                }
                self.record_inferred_call_site_at(
                    &target_class,
                    {
                        let caller_context =
                            self.call_site_caller_context_for_target(TargetedCallSite {
                                target_class: &target_class,
                                method_name,
                                method_is_singleton,
                                caller_class: class_name,
                                scope,
                                arg_types: &arg_types,
                                keyword_arg_types: &kw_types,
                                block: &block,
                            });
                        let keyword_arg_types = kw_types
                            .into_iter()
                            .map(|(name, ty)| (name.into(), ty))
                            .collect();
                        CallSite {
                            method_name: method_name.into(),
                            method_is_singleton,
                            arg_types,
                            keyword_arg_types,
                            keyword_rest_shape,
                            block: block.map(Box::new),
                            caller_context,
                            open_splat,
                            self_call: matches!(receiver, Node::SelfNode { .. }),
                        }
                    },
                    Self::fact_span(&call_node.location()),
                );
            } else if scoped_call_args.is_none()
                // A call that waits for the classes mixing a module in still reads its
                // arguments, which report on their own.
                && (self.coverage_recorder.is_some()
                    || TypeRegistry::type_waits_on_module_self_class(safe_nav_receiver_type))
            {
                let _ = self.collect_call_arg_types_scoped(node, parse_result, class_name, scope);
            }
            return None;
        };
        Some(result)
    }

    /// Results known before the general dispatch: `freeze`, Active Record grouped
    /// calculations, Enumerator and ObjectSpace singletons, and similar framework methods.
    fn infer_receiver_call_framework_results(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            // `freeze` returns the receiver whatever a deferred element resolves to.
            if method_name == "freeze"
                && call_node.arguments().is_none()
                && call_node.block().is_none()
                && matches!(
                    safe_nav_receiver_type,
                    Type::Record(_) | Type::Tuple(_) | Type::Hash(..) | Type::Array(_)
                )
            {
                break 'recv wrap(safe_nav_receiver_type.clone());
            }

            if call_node.block().is_none()
                && matches!(method_name, "find" | "first" | "last" | "take")
                && let Some(ar_result) = self.refine_active_record_find_with_args(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic.first(),
                    // Splatted tuples count as their elements (`find(*[1, 2])`).
                    call_arg_types_for_generic.len(),
                )
            {
                break 'recv wrap(ar_result);
            }

            if let Some(grouped) = self.active_record_grouped_calculation_return(
                safe_nav_receiver_type,
                method_name,
                &call_node,
            ) {
                break 'recv wrap(grouped);
            }

            if call_node.block().is_none()
                && let Some(args) = call_node.arguments()
                && crate::rails::relation_api::reads_columns(method_name)
            {
                let arg_nodes: Vec<_> = args.arguments().iter().collect();
                let symbol_args: Vec<String> = arg_nodes
                    .iter()
                    .filter_map(Self::extract_symbol_literal_name)
                    .collect();
                if symbol_args.len() == arg_nodes.len()
                    && let Some(column_result) = self.refine_active_record_column_call(
                        safe_nav_receiver_type,
                        method_name,
                        &symbol_args,
                    )
                {
                    break 'recv wrap(column_result);
                }
            }

            if call_node.block().is_none()
                && let Some(column_result) = self.active_record_attribute_read(
                    class_name,
                    &receiver,
                    safe_nav_receiver_type,
                    &call_node,
                    method_name,
                    scope,
                )
            {
                break 'recv wrap(column_result);
            }

            if let Some(enumerator_result) = self.resolve_enumerator_singleton_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(enumerator_result);
            }
            if let Some(object_space_result) = self.resolve_object_space_each_object_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(object_space_result);
            }
            return None;
        };
        Some(result)
    }

    /// The general dispatch once no stage settled the call: RBS overloads, forwarded receivers,
    /// then the method lookup, deferring the call while the receiver is still unresolved.
    fn infer_receiver_call_fallback(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        arg_state: &ReceiverCallArgs,
        class_loads_before_args: usize,
    ) -> Type {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        'recv: {
            if let Some(overload_result) = self.resolve_overloaded_call(
                &call_node,
                safe_nav_receiver_type,
                method_name,
                class_name,
                parse_result,
                scope,
                (arg_state.call_args_collected && self.class_loads == class_loads_before_args)
                    .then_some((
                        arg_state.call_arg_types_for_generic.as_slice(),
                        &arg_state.call_kw_arg_types_for_generic,
                    )),
            ) {
                break 'recv wrap(overload_result);
            }

            if let Some(forwarded_result) = self.resolve_forwarded_receiver_call(
                safe_nav_receiver_type,
                &receiver,
                &call_node,
                class_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(forwarded_result);
            }

            let effective_receiver =
                self.try_resolve_receiver_inline(class_name, safe_nav_receiver_type);
            if effective_receiver != *safe_nav_receiver_type
                && let Some(result) = self.dispatch_receiver_union_with_unknown_arm(
                    class_name,
                    node,
                    &receiver,
                    &effective_receiver,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(result);
            }
            let resolved =
                self.resolve_method_on_call(&effective_receiver, method_name, &call_node);
            // The lookup above reads the first RBS overload. The arguments pick the overload
            // when they can, as they do for a receiver known from the start.
            let resolved = if effective_receiver != *safe_nav_receiver_type
                && Self::is_concrete(&effective_receiver)
                && resolved != Type::Untyped
                && Self::is_concrete(&resolved)
                && !self.type_may_have_source_method(&effective_receiver, method_name, scope)
                && let Some(by_arguments) = self.resolve_overloaded_call(
                    &call_node,
                    &effective_receiver,
                    method_name,
                    class_name,
                    parse_result,
                    scope,
                    (arg_state.call_args_collected && self.class_loads == class_loads_before_args)
                        .then_some((
                            arg_state.call_arg_types_for_generic.as_slice(),
                            &arg_state.call_kw_arg_types_for_generic,
                        )),
                )
                && by_arguments != Type::Untyped
            {
                by_arguments
            } else {
                resolved
            };
            let resolved = if call_node.block().is_some() {
                self.block_overload_return_for_enumerator(
                    &effective_receiver,
                    method_name,
                    resolved,
                )
            } else {
                resolved
            };
            if Self::is_unresolved_receiver(&effective_receiver)
                && let Some(block) = call_node.block().and_then(|block| block.as_block_node())
            {
                self.unwalked_receiver_blocks
                    .insert(block.location().start_offset());
            }
            let (safe_nav_unknown, safe_nav_deferred) =
                Self::receiver_union_flags(safe_nav_receiver_type);
            let (effective_unknown, has_deferred_union_member) =
                if *safe_nav_receiver_type == effective_receiver {
                    (safe_nav_unknown, safe_nav_deferred)
                } else {
                    Self::receiver_union_flags(&effective_receiver)
                };
            let has_unknown_union_member = safe_nav_unknown || effective_unknown;
            let can_defer_receiver_call = has_deferred_union_member
                && call_node.block().is_none()
                && call_node
                    .arguments()
                    .is_none_or(|arguments| arguments.arguments().iter().next().is_none());
            let is_known_nil_predicate = method_name == "nil?"
                && resolved == Type::Bool
                && !self.source_method_name_is_defined("nil?");
            let is_known_rails_boolean_predicate =
                resolved == Type::Bool && self.is_known_rails_boolean_predicate(method_name);
            let has_unknown_deferred_result = has_deferred_union_member
                && !is_known_rails_boolean_predicate
                && ((!can_defer_receiver_call && !is_known_nil_predicate)
                    || Self::type_contains_untyped(&resolved)
                    || (method_name == "nil?" && self.source_method_name_is_defined("nil?"))
                    || (resolved == Type::Bool
                        && method_name.ends_with('?')
                        && !method_tables::RBS_CORE_BOOL_METHODS.contains(&method_name)));
            let has_unknown_receiver = (has_unknown_union_member
                && !is_known_nil_predicate
                && !is_known_rails_boolean_predicate)
                || has_unknown_deferred_result;
            let has_deferred_receiver = has_deferred_union_member
                && can_defer_receiver_call
                && !is_known_nil_predicate
                && !is_known_rails_boolean_predicate;
            let keep_symbolic_result =
                matches!(method_name, "presence" | "presence_in") && resolved != Type::Untyped;
            let structural = if !has_unknown_receiver
                && !has_deferred_receiver
                && (resolved == Type::Untyped || matches!(resolved, Type::ReceiverMethodRef(_, _)))
            {
                self.resolve_deferred_structural_call(
                    class_name,
                    safe_nav_receiver_type,
                    method_name,
                    &call_node,
                    parse_result,
                    scope,
                )
            } else {
                None
            };
            let result = if has_unknown_receiver {
                Type::Untyped
            } else if has_deferred_receiver && !keep_symbolic_result {
                Self::deferred_method_call_for_receiver_union(&effective_receiver, method_name)
            } else if resolved != Type::Untyped
                && (Self::is_concrete(&resolved) || keep_symbolic_result)
            {
                resolved
            } else if method_name != "tap"
                && Self::block_argument_symbol_name(&call_node).is_some()
                && resolved != Type::Untyped
                && resolved == effective_receiver
            {
                // `each(&:sym)` returns its receiver and the symbol call only sees
                // elements, so the receiver's own references resolve later.
                resolved
            } else if let Some(structural) = structural {
                structural
            } else if call_node.block().is_none()
                && matches!(resolved, Type::ReceiverMethodRef(_, _))
            {
                let fallback_arg_types;
                let literal_arg_types = if arg_state.call_arg_types_for_generic.is_empty()
                    && matches!(safe_nav_receiver_type, Type::Union(_))
                    && Self::literal_call_method_uses_args(method_name)
                {
                    fallback_arg_types = self
                        .collect_call_arg_types_scoped(node, parse_result, class_name, scope)
                        .0;
                    &fallback_arg_types
                } else {
                    &arg_state.call_arg_types_for_generic
                };
                Self::resolve_literal_call(safe_nav_receiver_type, method_name, literal_arg_types)
                    .unwrap_or_else(|| {
                        Type::ReceiverMethodRef(
                            Box::new(safe_nav_receiver_type.clone()),
                            Sym::new(method_name),
                        )
                    })
            } else {
                let call = Type::ReceiverMethodRef(
                    Box::new(safe_nav_receiver_type.clone()),
                    Sym::new(method_name),
                );
                // The receiver may turn out to be a relation whose block form
                // differs from the blockless one (`find_each { }`).
                if call_node.block().is_some()
                    && crate::rails::relation_api::returns_nil_with_block(method_name)
                {
                    Type::BlockCallRef(Box::new(call), Box::new(Type::Untyped))
                } else {
                    call
                }
            };
            wrap(result)
        }
    }

    /// What the call returns once dispatched: the result under private access and attribute
    /// writes, recorded for hover.
    fn finish_receiver_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        result: Type,
        block_break_type: &Option<Type>,
    ) -> Type {
        let ReceiverCall {
            class_name,
            node,
            receiver_type,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        let result = Self::include_optional_control_type(result, block_break_type);
        let result = self.dispatch_abstract_tail_call(safe_nav_receiver_type, method_name, result);
        self.note_param_call_shape_drop(&call_node, safe_nav_receiver_type, &result);
        self.note_reference_call_shape_drop(&call_node, safe_nav_receiver_type, &result, scope);
        // The call is still walked so its arguments reach a definition in another file.
        let result = match self.explicit_receiver_private_reach(
            &receiver,
            safe_nav_receiver_type,
            method_name,
        ) {
            PrivateReach::None => result,
            PrivateReach::Raises => wrap(Type::Untyped),
            PrivateReach::DefinedElsewhere => wrap(Type::ReceiverMethodRef(
                Box::new(safe_nav_receiver_type.clone()),
                Sym::new(method_name),
            )),
        };
        let result = Self::override_result_with_self_fact(
            scope,
            class_name,
            &call_node,
            method_name,
            result,
        );
        let original_result = result;
        let assignment_result = self.setter_assigned_value_type(
            class_name,
            method_name,
            &call_node,
            parse_result,
            scope,
        );
        let result = assignment_result
            .clone()
            .unwrap_or_else(|| original_result.clone());
        let hover_result = assignment_result
            .filter(Self::is_concrete)
            .unwrap_or_else(|| original_result.clone());
        let is_assignment_write = method_name.ends_with('=') && call_node.is_attribute_write();
        if let Some(msg_loc) = call_node.message_loc() {
            let snapshot_name = if is_assignment_write {
                method_name
                    .strip_suffix('=')
                    .unwrap_or(method_name)
                    .to_string()
            } else {
                method_name.to_string()
            };
            let snapshot_target = if is_assignment_write {
                HoverTarget::Value(hover_result)
            } else {
                HoverTarget::MethodCall {
                    receiver_type: receiver_type.clone(),
                    result_type: result.clone(),
                    has_block: call_node.block().is_some(),
                    safe_navigation: call_node.is_safe_navigation(),
                    singleton_dispatch: scope.singleton_dispatch,
                    respond_to_guards: if scope.respond_to_guards.is_empty() {
                        Vec::new()
                    } else {
                        call_node
                            .receiver()
                            .and_then(|receiver| Self::respond_to_guard_subject(&receiver))
                            .map_or_else(Vec::new, |name| scope.respond_to_guards_for_local(&name))
                    },
                }
            };
            self.push_hover_snapshot(HoverSnapshot {
                start: msg_loc.start_offset(),
                end: msg_loc.end_offset(),
                name: snapshot_name,
                target: snapshot_target,
                class_context: class_name.to_string(),
                method_context: scope.method_name.clone(),
                method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
            });
            self.record_unresolved_constant_receiver(&call_node, parse_result, class_name, scope);
            if is_assignment_write && method_name != "[]=" {
                self.push_definition_snapshot(DefinitionSnapshot {
                    start: msg_loc.start_offset(),
                    end: msg_loc.end_offset(),
                    target: DefinitionLookupTarget::MethodCall {
                        receiver_type: receiver_type.clone(),
                        method_name: method_name.to_string(),
                    },
                });
            }
        }
        if is_assignment_write
            && method_name != "[]="
            && let Some(target_class) = self.type_to_class_name(receiver_type)
            && let Some(args) = call_node.arguments()
            && let Some(first_arg) = args.arguments().iter().next()
        {
            let arg_type = self.infer_node_type(class_name, &first_arg, parse_result, scope);
            self.widen_virtual_attribute_from_setter_call(&target_class, method_name, &arg_type);
        }
        result
    }
}
