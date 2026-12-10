//! Blocks passed to methods defined in source.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn collect_call_site_block(
        &mut self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        caller_class: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<HoverBlockSig> {
        call_node.block()?;
        let (dispatch_owner, method_is_singleton) =
            self.block_dispatch_owner(owner_class, method_name, method_is_singleton);
        let owner_class = dispatch_owner.as_str();
        let needs_block_return = self
            .registry
            .lookup_method_def(owner_class, method_name, method_is_singleton)
            .is_some_and(|method| Self::type_contains_block_return_ref(&method.raw_return_type));
        let yields = self
            .registry
            .lookup_method_block_meta(owner_class, method_name, method_is_singleton)
            .is_some_and(|meta| meta.yields);
        if !needs_block_return && !yields {
            return None;
        }
        let saved = self.record_hover_snapshots;
        self.record_hover_snapshots = false;
        let mut block_scope = Scope::default();
        let result = self.infer_user_defined_call_block(
            owner_class,
            method_name,
            method_is_singleton,
            None,
            caller_class,
            call_node,
            parse_result,
            &mut block_scope,
        );
        self.record_hover_snapshots = saved;
        result
    }

    /// A Sorbet `sig { ... }` block is type DSL, not runtime code: at runtime it
    /// executes with `self` bound to `T::Private::Methods::DeclBuilder`, never the
    /// enclosing class, and Tyda consumes its text separately via
    /// `sig_source_to_rbs`. Inferring its body as ordinary code would resolve
    /// `returns` / `void` / `params` against the enclosing class and emit
    /// false `missing_method` diagnostics.
    fn call_is_sorbet_sig_dsl(call_node: &ruby_prism::CallNode<'_>) -> bool {
        call_node.name().as_slice() == b"sig"
            && call_node.receiver().is_none()
            && call_node
                .block()
                .is_some_and(|block| block.as_block_node().is_some())
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_user_defined_call_block(
        &mut self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        receiver_type: Option<&Type>,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<HoverBlockSig> {
        self.infer_user_defined_call_block_with_break(
            owner_class,
            method_name,
            method_is_singleton,
            receiver_type,
            class_name,
            call_node,
            parse_result,
            scope,
        )
        .map(|(block, _)| block)
    }

    /// Also returns the type a `break` in the block gives the call, when the source method
    /// may run the block.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_user_defined_call_block_with_break(
        &mut self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        receiver_type: Option<&Type>,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<(HoverBlockSig, Option<Type>)> {
        let block_raw = call_node.block()?;
        if Self::call_is_sorbet_sig_dsl(call_node) {
            return None;
        }
        let (dispatch_owner, method_is_singleton) =
            self.block_dispatch_owner(owner_class, method_name, method_is_singleton);
        let owner_class = dispatch_owner.as_str();
        let method_returns_block_result = self
            .registry
            .lookup_method_def(owner_class, method_name, method_is_singleton)
            .is_some_and(|method| Self::type_contains_block_return_ref(&method.raw_return_type));
        if self
            .registry
            .lookup_method_block_meta(owner_class, method_name, method_is_singleton)
            .is_some_and(|meta| {
                !meta.yields && meta.yield_param_types.is_empty() && meta.forwarded_block.is_none()
            })
            && !self.method_has_explicit_block_param(owner_class, method_name, method_is_singleton)
            && !method_returns_block_result
        {
            return None;
        }
        let known_yields = self.resolve_user_defined_block_param_types(
            owner_class,
            method_name,
            method_is_singleton,
            0,
        );
        // No definition tells what the block gets, so its parameters wait for one.
        let waiting_call = match (&known_yields, receiver_type) {
            (Some(_), _) => None,
            (None, Some(receiver_type)) => {
                self.block_call_waiting_for_definition(class_name, receiver_type, method_name)
            }
            (None, None) => Some(Self::self_block_call_reference(
                class_name,
                method_name,
                scope,
            )),
        };
        let block_param_types = known_yields.unwrap_or_default();
        let (positional_arg_types, keyword_arg_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        let block_param_types = Self::substitute_user_defined_block_param_types(
            block_param_types,
            &positional_arg_types,
            &keyword_arg_types,
        );
        if let Some(block_arg) = block_raw.as_block_argument_node()
            && let Some(expr) = block_arg.expression()
        {
            if let Node::LocalVariableReadNode { .. } = &expr {
                let lvar = expr.as_local_variable_read_node()?;
                let var_name = String::from_utf8_lossy(lvar.name().as_slice()).to_string();
                if scope.current_block_param_name.as_deref() == Some(var_name.as_str()) {
                    scope.forwarded_block = Some((method_name.to_string(), method_is_singleton));
                    return None;
                }
            }
            let Type::Proc(proc_type) =
                self.infer_node_type(class_name, &expr, parse_result, scope)
            else {
                return None;
            };
            let ProcType {
                params,
                return_type,
                ..
            } = *proc_type;
            if params.len() != block_param_types.len() {
                return None;
            }
            let return_type = Self::substitute_param_refs(&return_type, &block_param_types);
            return Some((
                HoverBlockSig {
                    params: block_param_types
                        .into_iter()
                        .enumerate()
                        .map(|(idx, ty)| Param {
                            name: format!("arg{idx}"),
                            param_type: ty,
                            kind: ParamKind::Required,
                        })
                        .collect(),
                    return_type,
                    required: true,
                },
                None,
            ));
        }

        let block = block_raw.as_block_node()?;
        let mut block_scope = scope.fork_for_block();
        self.mark_callback_record_arguments_may_mutate(call_node, scope, &mut block_scope);
        if let Some(block_self_type) = self.resolve_user_defined_block_self_type(
            owner_class,
            method_name,
            method_is_singleton,
            0,
        ) {
            block_scope.self_override = Some(block_self_type);
        }
        if block_scope.self_override.is_none() {
            let current_self_type = scope.current_self_type(class_name);
            block_scope.self_override =
                self.dsl_plugin_block_self_type(receiver_type, &current_self_type, method_name);
        }
        let block_local_names = Self::block_scoped_local_names(&block, parse_result);
        let named_requireds =
            Self::extract_block_required_param_infos_from_source(&block, parse_result);
        let has_only_plain_required_params = block
            .parameters()
            .is_some_and(|params| Self::block_has_only_plain_required_params(&params));
        if let Some(call) = waiting_call
            && let Some(params_node) = block.parameters()
        {
            self.bind_block_params_to_yield(
                class_name,
                &params_node,
                call,
                parse_result,
                &mut block_scope,
            );
            if has_only_plain_required_params {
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
        } else if has_only_plain_required_params && !named_requireds.is_empty() {
            // A block with several parameters splats a single yielded Array.
            let splatted = match block_param_types.as_slice() {
                [single] => {
                    Self::destructure_single_block_param_type(single, named_requireds.len())
                }
                _ => None,
            };
            let bound_types = splatted.as_ref().unwrap_or(&block_param_types);
            for (idx, (name, _, _)) in named_requireds.iter().enumerate() {
                let ty = bound_types.get(idx).cloned().unwrap_or(Type::Untyped);
                block_scope.set(name, ty);
            }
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
        } else if let Some(params_node) = block.parameters() {
            if block_param_types.is_empty() {
                // Without a declared signature the yielded values are unknown, not missing.
                self.bind_unknown_block_params(
                    class_name,
                    &params_node,
                    parse_result,
                    &mut block_scope,
                );
            } else {
                self.bind_call_block_param_types(
                    class_name,
                    &params_node,
                    &block_param_types,
                    parse_result,
                    &mut block_scope,
                );
            }
        }

        if self.in_discarded_block_walk {
            self.value_walked_blocks
                .insert(block.location().start_offset());
        }
        let return_type = if let Some(body) = block.body() {
            self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope)
        } else {
            Type::Nil
        };
        let invocation = self.source_block_invocation(
            owner_class,
            method_name,
            method_is_singleton,
            Some(call_node),
            &mut Vec::new(),
        );
        let break_type = (invocation != IterationCardinality::Never
            && !block_scope.break_types.is_empty()
            && self.registry.method_call_has_user_source_definition(
                owner_class,
                method_name,
                method_is_singleton,
            ))
        .then(|| Self::merge_reachable_types(block_scope.break_types.clone()));
        match invocation {
            IterationCardinality::Never => {}
            IterationCardinality::Maybe => {
                *scope = self.merge_block_scope_locals(scope, &block_scope, &block_local_names);
            }
            IterationCardinality::AtLeastOnce => {
                *scope = self.replace_with_block_scope_locals(
                    scope,
                    &block_scope,
                    &block,
                    &block_local_names,
                );
            }
        }

        Some((
            HoverBlockSig {
                params: block_param_types
                    .into_iter()
                    .enumerate()
                    .map(|(idx, ty)| Param {
                        name: format!("arg{idx}"),
                        param_type: ty,
                        kind: ParamKind::Required,
                    })
                    .collect(),
                return_type,
                required: true,
            },
            break_type,
        ))
    }

    fn method_has_explicit_block_param(
        &self,
        owner_class: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        self.registry
            .lookup_method_def(owner_class, method_name, is_singleton)
            .is_some_and(|method| {
                method
                    .param_infos
                    .iter()
                    .any(|param| matches!(param.kind, ParamKind::Block))
            })
    }

    pub(in crate::inference) fn infer_memoize_block_return(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let body = block.body()?;
        let mut block_scope = scope.fork_for_branch();
        Some(self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope))
    }
}
