//! Proc and lambda literals.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_lambda_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let lambda_node = node.as_lambda_node().expect("must be LambdaNode");
        self.infer_proc_literal_type(
            class_name,
            ProcLiteral {
                start: node.location().start_offset(),
                params: lambda_node.parameters(),
                body: lambda_node.body(),
                kind: ProcKind::Lambda,
                hover_call_start: None,
            },
            parse_result,
            scope,
        )
    }

    /// Types a proc literal. Its parameters stay `ParamRef`/`KeywordParamRef` placeholders that
    /// each call binds through the signature, the same way a method call binds its arguments.
    pub(in crate::inference) fn infer_proc_literal_type(
        &mut self,
        class_name: &str,
        literal: ProcLiteral<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let mut block_scope = scope.fork_for_block();
        block_scope.return_types.clear();
        let params = self.bind_proc_literal_params(
            class_name,
            literal.params.as_ref(),
            parse_result,
            &mut block_scope,
        );
        if let (Some(call_start), Some(params_node)) = (literal.hover_call_start, &literal.params) {
            self.record_proc_literal_param_hovers(
                class_name,
                call_start,
                params_node,
                parse_result,
                scope,
            );
        }
        let value = match &literal.body {
            Some(body) => {
                self.infer_body_return_type(class_name, body, parse_result, &mut block_scope)
            }
            None => Type::Nil,
        };
        // `return` and `break` leave only a lambda; in a proc they leave the enclosing method.
        let return_type = if literal.kind == ProcKind::Lambda {
            let mut exits = std::mem::take(&mut block_scope.return_types);
            exits.append(&mut block_scope.break_types);
            exits.push(value);
            Self::merge_reachable_types(exits)
        } else {
            value
        };
        let param_count = params
            .iter()
            .filter(|param| argument_binding::is_positional(param.kind))
            .count();
        // A proc accepts any number of arguments, so only a lambda has a fixed arity.
        let exact_params = literal.kind == ProcKind::Lambda
            && params.iter().all(|param| param.kind == ParamKind::Required);
        let id = ProcLiteralId::new(self.proc_literal_nonce, literal.start);
        let signature = ProcSignature {
            owner: Sym::new(class_name),
            kind: literal.kind,
            captured_writes: Self::captured_local_writes(class_name, &literal, scope, &block_scope),
            params: params.into(),
        };
        self.proc_literals.insert(id, Arc::new(signature));
        Type::proc_untyped_params(return_type, param_count, exact_params, Some(id))
    }

    fn captured_local_writes(
        class_name: &str,
        literal: &ProcLiteral<'_>,
        outer: &Scope,
        block_scope: &Scope,
    ) -> Option<CapturedLocalWrites> {
        let body = literal.body.as_ref()?;
        if outer.locals.is_empty() {
            return None;
        }
        let mut block_locals = HashSet::new();
        if let Some(params_node) = &literal.params {
            Self::collect_block_param_names(params_node, &mut block_locals);
        }
        let mut writes: Vec<(String, Type)> = block_flow::assigned_local_names(body)
            .into_iter()
            .filter(|name| outer.locals.contains_key(name) && !block_locals.contains(name))
            .filter_map(|name| {
                let ty = block_scope.get(&name)?.clone();
                Some((name, ty))
            })
            .collect();
        if writes.is_empty() {
            return None;
        }
        writes.sort_by(|a, b| a.0.cmp(&b.0));
        Some(CapturedLocalWrites {
            class_name: Sym::new(class_name),
            method_name: outer.method_name.as_deref().map(Sym::new),
            writes: writes.into(),
        })
    }

    /// A proc call runs the literal's body, so the outer locals it assigns may change.
    pub(in crate::inference) fn apply_proc_call_captured_writes(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        scope: &mut Scope,
    ) {
        let Some(pending) = self.pending_proc_call_writes.take() else {
            return;
        };
        let location = call_node.location();
        if pending.call_location != (location.start_offset(), location.end_offset()) {
            return;
        }
        for (name, written) in pending.writes {
            if let Some(current) = scope.get(&name) {
                let merged = current.clone().union_with(written);
                scope.set(&name, merged);
            }
        }
    }

    /// Keeps the positional argument types of a call on a lambda literal, so its declaration
    /// can show them as parameter types.
    pub(in crate::inference) fn record_proc_literal_call(
        &mut self,
        signature: &ProcSignature,
        (id, result): (ProcLiteralId, &Type),
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) {
        let only_required = signature
            .params
            .iter()
            .all(|param| param.kind == ParamKind::Required);
        if signature.kind != ProcKind::Lambda || !only_required {
            return;
        }
        let (positional, keywords) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        if !keywords.is_empty() || positional.len() != signature.params.len() {
            return;
        }
        let arg_types = positional
            .into_iter()
            .map(Type::widen_arg_for_param)
            .collect();
        self.registry.record_proc_literal_call(
            signature.owner.as_str(),
            id,
            arg_types,
            result.clone().widen_arg_for_param(),
        );
    }

    pub(in crate::inference) fn call_proc_literal(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        return_type: &Type,
        signature: &ProcSignature,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let (positional, keywords) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        let bound = argument_binding::bind_arguments(
            &signature.params,
            &positional,
            &keywords,
            ArgumentRules::Literal(signature.kind),
        );
        if let Some(captured) = &signature.captured_writes
            && captured.class_name.as_str() == class_name
            && captured.method_name.as_deref() == scope.method_name.as_deref()
        {
            let location = call_node.location();
            self.pending_proc_call_writes = Some(PendingProcCallWrites {
                call_location: (location.start_offset(), location.end_offset()),
                writes: captured
                    .writes
                    .iter()
                    .map(|(name, written)| {
                        let written = Self::substitute_param_refs_with_keywords(
                            written,
                            &bound.positional,
                            &bound.keywords,
                        );
                        (name.clone(), written)
                    })
                    .collect(),
            });
        }
        let mut result = Self::substitute_param_refs_with_keywords(
            return_type,
            &bound.positional,
            &bound.keywords,
        );
        if signature
            .params
            .iter()
            .any(|param| param.kind == ParamKind::Block)
            && let Some(block) = call_node.block().and_then(|block| block.as_block_node())
        {
            let (block_return, control) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                &[],
                parse_result,
                scope,
            );
            let block_return = Self::include_optional_control_type(block_return, &control);
            result = Self::substitute_block_return_ref(result, &block_return);
        }
        self.resolve_receiver_method_refs(&result)
    }

    fn bind_proc_literal_params(
        &mut self,
        class_name: &str,
        params: Option<&Node<'_>>,
        parse_result: &ParseResult<'_>,
        block_scope: &mut Scope,
    ) -> Vec<ParamInfo> {
        let implicit = |names: Vec<String>, block_scope: &mut Scope| {
            names
                .into_iter()
                .enumerate()
                .map(|(index, name)| {
                    block_scope.set(&name, Type::ParamRef(index));
                    ParamInfo {
                        name,
                        kind: ParamKind::Required,
                        default_type: None,
                    }
                })
                .collect()
        };
        match params {
            Some(Node::BlockParametersNode { .. }) => {
                let Some(bp) = params.and_then(Node::as_block_parameters_node) else {
                    return Vec::new();
                };
                let (_, infos) = self.collect_parameters_info(
                    bp.parameters(),
                    class_name,
                    parse_result,
                    block_scope,
                );
                if let Some(inner) = bp.parameters() {
                    for (index, param) in inner.requireds().iter().enumerate() {
                        if matches!(param, Node::MultiTargetNode { .. }) {
                            Self::bind_destructured_param_target(
                                &param,
                                Type::ParamRef(index),
                                block_scope,
                            );
                        }
                    }
                }
                for info in infos.iter().filter(|info| !info.name.is_empty()) {
                    match info.kind {
                        ParamKind::KeywordRequired
                        | ParamKind::KeywordOptional
                        | ParamKind::DoubleRest => {
                            block_scope
                                .set(&info.name, Type::KeywordParamRef(Sym::new(&info.name)));
                        }
                        ParamKind::Block => block_scope.set(
                            &info.name,
                            Type::proc_untyped_params(Type::BlockReturnRef, 0, false, None),
                        ),
                        _ => {}
                    }
                }
                infos
            }
            Some(Node::NumberedParametersNode { .. }) if self.supports_numbered_params() => {
                let maximum = params
                    .and_then(Node::as_numbered_parameters_node)
                    .map_or(0, |np| np.maximum() as usize);
                implicit(
                    (1..=maximum).map(|i| format!("_{i}")).collect(),
                    block_scope,
                )
            }
            Some(Node::ItParametersNode { .. }) if self.supports_it_parameter() => {
                implicit(vec!["it".to_string()], block_scope)
            }
            _ => Vec::new(),
        }
    }

    fn record_proc_literal_param_hovers(
        &mut self,
        class_name: &str,
        call_start: usize,
        params: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let Some(inner) = params
            .as_block_parameters_node()
            .and_then(|bp| bp.parameters())
        else {
            return;
        };
        let required_count = inner.requireds().iter().count();
        if !self.record_hover_snapshots || required_count == 0 {
            return;
        }
        let mut inference_scope = scope.clone();
        let hover_param_types = self
            .infer_lambda_block_param_types_from_call_sites_at(
                class_name,
                call_start,
                required_count,
                parse_result,
                &mut inference_scope,
            )
            .unwrap_or_default();
        for (index, req) in inner.requireds().iter().enumerate() {
            let Some(name) = Self::extract_param_name(&req) else {
                continue;
            };
            let loc = req.location();
            self.push_hover_snapshot(HoverSnapshot {
                start: loc.start_offset(),
                end: loc.end_offset(),
                name,
                target: HoverTarget::Value(
                    hover_param_types
                        .get(index)
                        .cloned()
                        .unwrap_or(Type::Untyped),
                ),
                class_context: class_name.to_string(),
                method_context: scope.method_name.clone(),
                method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
            });
        }
    }
}
