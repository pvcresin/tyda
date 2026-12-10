//! Processing statements and their effects on the scope.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn process_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> bool {
        let ProcessedStatement {
            exits: statement_exits,
            deferred_effect,
            stored_reader,
            ..
        } = self.process_statement_keeping_read_facts(class_name, node, parse_result, scope);
        self.finish_statement_self_facts(class_name, node, deferred_effect, stored_reader, scope);
        statement_exits
    }

    /// Applies what a statement does to self facts once it ends.
    pub(in crate::inference) fn finish_statement_self_facts(
        &self,
        class_name: &str,
        node: &Node<'_>,
        deferred_effect: Option<SelfFactEffect>,
        stored_reader: Option<(String, Type)>,
        scope: &mut Scope,
    ) {
        if let Some(effect) = deferred_effect {
            scope.apply_self_fact_effect(&effect);
        }
        self.apply_self_call_non_nil_facts(class_name, node, scope);
        if let Some((reader, ty)) = stored_reader {
            scope.set_self_fact(&reader, ty);
        }
    }

    /// After a self call whose callee always leaves an ivar non-nil, reads of it are non-nil.
    pub(in crate::inference) fn apply_self_call_non_nil_facts(
        &self,
        class_name: &str,
        node: &Node<'_>,
        scope: &mut Scope,
    ) {
        let Some(call) = node.as_call_node() else {
            return;
        };
        if scope.singleton_dispatch
            || call.block().is_some()
            || !matches!(call.receiver(), None | Some(Node::SelfNode { .. }))
        {
            return;
        }
        let name = String::from_utf8_lossy(call.name().as_slice());
        for ivar in self.self_call_non_nil_ivars(class_name, false, &name) {
            scope.set_self_fact(&ivar, Type::project_non_nil(&Type::IvarRef(ivar)));
        }
    }

    pub(in crate::inference) fn enter_trace_site(
        &self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<crate::trace::SiteGuard> {
        if !crate::trace::enabled() {
            return None;
        }
        let line = offset_to_location(parse_result.source(), node.location().start_offset()).line;
        let method = scope
            .method_name
            .as_deref()
            .map(|name| crate::trace::method_id(class_name, name, scope.singleton_dispatch));
        Some(crate::trace::enter_site(
            self.file_path.as_ref(),
            line,
            method,
        ))
    }

    /// `self.conn = value` through an `attr_writer` writes `@conn` like `@conn = value`. A
    /// generated writer only stores the value, so its paired reader returns it until self facts
    /// are invalidated; returns that reader and the type it reads.
    fn record_self_writer_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<(String, Type)> {
        if !call_node
            .receiver()
            .is_some_and(|receiver| matches!(receiver, Node::SelfNode { .. }))
            || call_node.block().is_some()
        {
            return None;
        }
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let reader = method_name
            .strip_suffix('=')
            .filter(|_| method_name != "[]=")?;
        let arguments = call_node.arguments()?;
        let mut values = arguments.arguments().iter();
        let (Some(value), None) = (values.next(), values.next()) else {
            return None;
        };
        self.ensure_class_available(class_name);
        let ivar_name = self
            .registry
            .first_method_call_owner_cached(class_name, &method_name, scope.singleton_dispatch)
            .and_then(|(owner, is_singleton)| {
                self.registry
                    .lookup_method_def(&owner, &method_name, is_singleton)
                    .and_then(|method| method.attr_ivar.clone())
            });
        let column_type = match (&ivar_name, scope.singleton_dispatch) {
            (None, false) => Some(self.self_column_pair_type(class_name, reader)?),
            _ => None,
        };
        let value_type = self.infer_node_type(class_name, &value, parse_result, scope);
        if let Some(ivar_name) = &ivar_name
            && value_type != Type::Untyped
        {
            self.record_ivar_type(class_name, ivar_name, value_type.clone(), scope, None);
        }
        if scope.singleton_dispatch || value.as_splat_node().is_some() {
            return None;
        }
        let read_type = match column_type {
            Some(column_type) => self.column_value_after_write(&value_type, &column_type),
            None => {
                let ivar = ivar_name?;
                let paired = [method_name.as_ref(), reader].iter().all(|name| {
                    receiver_attr_flow::generated_attr_ivar(&self.registry, class_name, name)
                        == Some(ivar.as_str())
                });
                if !paired {
                    return None;
                }
                value_type
            }
        };
        receiver_attr_flow::stable_attribute_type(&read_type).map(|ty| (reader.to_string(), ty))
    }

    /// The column type when every class whose instances run this body pairs the generated
    /// reader and writer of the column. A module body runs on its includers, so the module
    /// itself must not reach either method.
    fn self_column_pair_type(&mut self, class_name: &str, column: &str) -> Option<Type> {
        if let Some(ty) =
            self.registry
                .generated_column_pair_type(class_name, column, self.external_rbs)
        {
            return Some(ty);
        }
        if !self
            .registry
            .class_data_for(class_name)
            .is_some_and(|data| data.is_module)
        {
            return None;
        }
        let writer = format!("{column}=");
        if [column, writer.as_str()].iter().any(|name| {
            self.registry
                .first_method_call_owner_cached(class_name, name, false)
                .is_some()
        }) {
            return None;
        }
        let mut includers: Vec<String> = Vec::new();
        let registries = std::iter::once(&self.registry).chain(self.external_rbs);
        for registry in registries {
            for includer in registry.includers_of(class_name) {
                if **includer != *class_name && !includers.iter().any(|name| name == &**includer) {
                    includers.push(includer.to_string());
                }
            }
        }
        if includers.is_empty() {
            return None;
        }
        let mut types: Vec<Type> = Vec::new();
        for includer in &includers {
            self.ensure_class_available(includer);
            let ty =
                self.registry
                    .generated_column_pair_type(includer, column, self.external_rbs)?;
            if !types.contains(&ty) {
                types.push(ty);
            }
        }
        Some(Type::from_type_vec(types))
    }

    /// What a column reads after a write: each part of the value that fits the column type,
    /// and the column type for any other part, which Active Record casts to it.
    fn column_value_after_write(&mut self, value: &Type, column_type: &Type) -> Type {
        let column_type = Type::project_non_nil(column_type);
        if column_type == Type::Untyped {
            return Type::Untyped;
        }
        let parts = match value {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        let parts: Vec<Type> = parts
            .into_iter()
            .map(|part| match part {
                Type::Nil | Type::Untyped => part,
                _ if self.arg_compat(&part, &column_type) == hover::ArgCompat::Yes => part,
                _ => column_type.clone(),
            })
            .collect();
        Type::from_type_vec_preserve_untyped(parts)
    }

    /// Facts on self that the statement invalidates still hold while its own value is inferred,
    /// because the statement reads its operands before its last call, so they are returned.
    pub(in crate::inference) fn process_statement_keeping_read_facts(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> ProcessedStatement {
        let _trace_site = self.enter_trace_site(class_name, node, parse_result, scope);
        if !scope.array_first_facts.is_empty()
            && !Self::statement_consumes_array_first_fact(node, &scope.array_first_facts)
        {
            scope.clear_array_first_facts();
        }
        Self::invalidate_array_element_facts_for_statement(node, scope);
        if !scope.hash_key_facts.is_empty() {
            hash_key_flow::invalidate_hash_key_facts(
                node,
                Arc::make_mut(&mut scope.hash_key_facts),
            );
        }
        self.record_hash_index_assignment(class_name, node, parse_result, scope);
        self.update_exclusive_receiver_facts_for_statement(class_name, node, parse_result, scope);
        self.apply_sorbet_self_bind_for_statement(class_name, node, parse_result, scope);
        let self_fact_effect = (!scope.self_facts.is_empty())
            .then(|| {
                self.statement_self_fact_effect(
                    class_name,
                    scope.singleton_dispatch,
                    node,
                    &scope.self_facts,
                )
            })
            .filter(|effect| effect.invalidates(&scope.self_facts));
        let invalidates_self_facts = self_fact_effect.is_some();
        // An expression reads its operands before its last call can invalidate facts on self.
        // Keep the facts while inferring it, then discard them for later statements.
        let defer_self_fact_invalidation = invalidates_self_facts
            && match node {
                Node::CallNode { .. } => node
                    .as_call_node()
                    .is_some_and(|call_node| call_node.block().is_none()),
                Node::LocalVariableWriteNode { .. } | Node::ArrayNode { .. } => {
                    self.expression_has_ordered_operands(class_name, node, scope)
                }
                _ => false,
            }
            && !self.expression_invalidates_before_later_reads(class_name, node, scope);
        let deferred_effect = if defer_self_fact_invalidation {
            self_fact_effect
        } else {
            if let Some(effect) = &self_fact_effect {
                scope.apply_self_fact_effect(effect);
            }
            None
        };
        if node.as_call_node().is_some() && Self::condition_has_flow_effects(node) {
            let value = self.infer_node_type(class_name, node, parse_result, scope);
            self.apply_condition_effects(
                class_name,
                node,
                ConditionOutcome::Either,
                parse_result,
                scope,
            );
            return ProcessedStatement {
                exits: false,
                deferred_effect,
                value: Some(value),
                stored_reader: None,
            };
        }
        let mut statement_exits = false;
        let mut value = None;
        let mut stored_reader = None;
        match node {
            Node::DefNode { .. } => {
                if let Some(def_node) = node.as_def_node() {
                    self.register_local_singleton_method(
                        class_name,
                        &def_node,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::LocalVariableWriteNode { .. } => {
                let write_node = node
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_node = write_node.value();
                let runtime_fact =
                    self.runtime_fact_from_value(class_name, &value_node, parse_result, scope);
                let value_type = self.infer_node_type(class_name, node, parse_result, scope);
                value = Some(value_type.clone());
                self.record_assigned_short_circuit_control(
                    class_name,
                    &value_node,
                    parse_result,
                    scope,
                );
                let value_type_for_facts = value_type.clone();
                // `local = @ivar = value` writes the ivar too.
                if let Some(ivar_write) = value_node.as_instance_variable_write_node() {
                    self.record_ivar_write(class_name, &ivar_write, value_type.clone(), scope);
                }
                self.apply_condition_effects(
                    class_name,
                    &value_node,
                    ConditionOutcome::Either,
                    parse_result,
                    scope,
                );
                if let Some(call_node) = value_node.as_call_node() {
                    self.apply_receiver_mutating_call_side_effect(
                        class_name,
                        &call_node,
                        parse_result,
                        scope,
                    );
                    self.apply_proc_call_captured_writes(&call_node, scope);
                    self.apply_block_dependent_enumerator_receiver_side_effect(
                        class_name,
                        &call_node,
                        parse_result,
                        scope,
                    );
                }
                if self
                    .inline_assertion_for_node(node, parse_result.source())
                    .is_some()
                {
                    let loc = offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    );
                    scope.set_with_definition(&var_name, value_type, loc);
                    self.push_source_definition_snapshot(
                        write_node.location().start_offset(),
                        write_node.location().start_offset() + write_node.name().as_slice().len(),
                        loc,
                    );
                } else if let Some((target, ty)) = self.resolve_alias_assignment_source(
                    class_name,
                    &value_node,
                    parse_result,
                    scope,
                ) {
                    let loc = offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    );
                    scope.set_alias_with_definition(&var_name, target, ty, loc);
                    self.push_source_definition_snapshot(
                        write_node.location().start_offset(),
                        write_node.location().start_offset() + write_node.name().as_slice().len(),
                        loc,
                    );
                } else {
                    let loc = offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    );
                    scope.set_with_definition(&var_name, value_type, loc);
                    self.push_source_definition_snapshot(
                        write_node.location().start_offset(),
                        write_node.location().start_offset() + write_node.name().as_slice().len(),
                        loc,
                    );
                }
                if let Some(runtime_fact) = runtime_fact {
                    scope.set_runtime_fact(&var_name, runtime_fact);
                }
                Self::record_empty_hash_assignment(&var_name, &value_node, scope);
                self.record_exclusive_receiver_assignment(
                    &var_name,
                    &value_node,
                    &value_type_for_facts,
                    scope,
                );
            }
            Node::InstanceVariableWriteNode { .. } => self
                .process_instance_variable_write_statement(class_name, node, parse_result, scope),
            Node::LocalVariableOrWriteNode { .. } => self
                .process_local_variable_or_write_statement(class_name, node, parse_result, scope),
            Node::LocalVariableAndWriteNode { .. } => self
                .process_local_variable_and_write_statement(class_name, node, parse_result, scope),
            Node::LocalVariableOperatorWriteNode { .. } => self
                .process_local_variable_operator_write_statement(
                    class_name,
                    node,
                    parse_result,
                    scope,
                ),
            Node::InstanceVariableOperatorWriteNode { .. } => self
                .process_instance_variable_operator_write_statement(
                    class_name,
                    node,
                    parse_result,
                    scope,
                ),
            Node::ClassVariableWriteNode { .. }
            | Node::ClassVariableOrWriteNode { .. }
            | Node::ClassVariableAndWriteNode { .. }
            | Node::ClassVariableOperatorWriteNode { .. } => {
                self.infer_node_type(class_name, node, parse_result, scope);
            }
            Node::ConstantOrWriteNode { .. } => {
                self.process_constant_or_write_statement(class_name, node, parse_result, scope)
            }
            Node::ConstantAndWriteNode { .. } => {
                self.process_constant_and_write_statement(class_name, node, parse_result, scope)
            }
            Node::ConstantOperatorWriteNode { .. } => self
                .process_constant_operator_write_statement(class_name, node, parse_result, scope),
            Node::ConstantPathWriteNode { .. } => {
                self.process_constant_path_write_statement(class_name, node, parse_result, scope)
            }
            Node::ConstantPathOrWriteNode { .. } => {
                self.process_constant_path_or_write_statement(class_name, node, parse_result, scope)
            }
            Node::ConstantPathAndWriteNode { .. } => self
                .process_constant_path_and_write_statement(class_name, node, parse_result, scope),
            Node::ConstantPathOperatorWriteNode { .. } => self
                .process_constant_path_operator_write_statement(
                    class_name,
                    node,
                    parse_result,
                    scope,
                ),
            Node::InstanceVariableOrWriteNode { .. } => self
                .process_instance_variable_or_write_statement(
                    class_name,
                    node,
                    parse_result,
                    scope,
                ),
            Node::InstanceVariableAndWriteNode { .. } => self
                .process_instance_variable_and_write_statement(
                    class_name,
                    node,
                    parse_result,
                    scope,
                ),
            Node::GlobalVariableWriteNode { .. } => {
                self.process_global_variable_write_statement(class_name, node, parse_result, scope)
            }
            Node::GlobalVariableOrWriteNode { .. } => self
                .process_global_variable_or_write_statement(class_name, node, parse_result, scope),
            Node::GlobalVariableAndWriteNode { .. } => self
                .process_global_variable_and_write_statement(class_name, node, parse_result, scope),
            Node::GlobalVariableOperatorWriteNode { .. } => self
                .process_global_variable_operator_write_statement(
                    class_name,
                    node,
                    parse_result,
                    scope,
                ),
            Node::ConstantWriteNode { .. } => {
                self.process_constant_write_statement(class_name, node, parse_result, scope)
            }
            Node::ShareableConstantNode { .. } => {
                let shareable = node
                    .as_shareable_constant_node()
                    .expect("must be ShareableConstantNode");
                self.process_statement(class_name, &shareable.write(), parse_result, scope);
            }
            Node::MatchPredicateNode { .. } => {
                self.apply_condition_effects(
                    class_name,
                    node,
                    ConditionOutcome::Either,
                    parse_result,
                    scope,
                );
            }
            Node::MatchRequiredNode { .. } => {
                self.process_match_required_statement(class_name, node, parse_result, scope)
            }
            Node::MatchWriteNode { .. } => {
                self.process_match_write_statement(class_name, node, parse_result, scope)
            }
            Node::CallOrWriteNode { .. } => {
                self.process_call_or_write_statement(class_name, node, parse_result, scope)
            }
            Node::CallAndWriteNode { .. } => {
                self.process_call_and_write_statement(class_name, node, parse_result, scope)
            }
            Node::CallOperatorWriteNode { .. } => {
                self.process_call_operator_write_statement(class_name, node, parse_result, scope)
            }
            Node::IndexOrWriteNode { .. } => {
                self.process_index_or_write_statement(class_name, node, parse_result, scope)
            }
            Node::IndexAndWriteNode { .. } => {
                self.process_index_and_write_statement(class_name, node, parse_result, scope)
            }
            Node::IndexOperatorWriteNode { .. } => {
                self.process_index_operator_write_statement(class_name, node, parse_result, scope)
            }
            Node::CallNode { .. } => {
                let call_node = node.as_call_node().expect("must be CallNode");
                stored_reader =
                    self.record_self_writer_call(class_name, &call_node, parse_result, scope);
                value = self.process_call_statement(class_name, node, parse_result, scope);
            }
            Node::ReturnNode { .. } => {
                let return_node = node.as_return_node().expect("must be ReturnNode");
                let ty = self.infer_control_arguments_type(
                    class_name,
                    return_node.arguments(),
                    parse_result,
                    scope,
                );
                scope.add_return_type(ty);
            }
            Node::BreakNode { .. } => {
                let break_node = node.as_break_node().expect("must be BreakNode");
                let ty = self.infer_control_arguments_type(
                    class_name,
                    break_node.arguments(),
                    parse_result,
                    scope,
                );
                let locals = scope.locals.clone();
                scope.add_break_type(ty, &locals);
            }
            Node::NextNode { .. } => {
                let next_node = node.as_next_node().expect("must be NextNode");
                let ty = self.infer_control_arguments_type(
                    class_name,
                    next_node.arguments(),
                    parse_result,
                    scope,
                );
                let locals = scope.locals.clone();
                scope.add_next_type(ty, &locals);
            }
            Node::MultiWriteNode { .. } => {
                self.process_multi_write(class_name, node, parse_result, scope);
            }
            Node::IfNode { .. }
            | Node::UnlessNode { .. }
            | Node::CaseNode { .. }
            | Node::CaseMatchNode { .. }
            | Node::BeginNode { .. }
            | Node::RescueModifierNode { .. }
            | Node::OrNode { .. }
            | Node::AndNode { .. } => {
                self.infer_node_type_with_scope(class_name, node, parse_result, scope);
                statement_exits =
                    self.node_exits_by_literal_flow(class_name, node, parse_result, scope);
            }
            Node::ForNode { .. } => {
                let for_node = node.as_for_node().expect("must be ForNode");
                let ty = self.process_for_scope(class_name, &for_node, parse_result, scope);
                statement_exits = Self::type_never_returns(&ty);
            }
            Node::WhileNode { .. } => {
                let while_node = node.as_while_node().expect("must be WhileNode");
                statement_exits = self
                    .process_loop_scope(
                        class_name,
                        &while_node.predicate(),
                        while_node.statements(),
                        while_node.is_begin_modifier(),
                        false,
                        parse_result,
                        scope,
                    )
                    .1;
            }
            Node::UntilNode { .. } => {
                let until_node = node.as_until_node().expect("must be UntilNode");
                statement_exits = self
                    .process_loop_scope(
                        class_name,
                        &until_node.predicate(),
                        until_node.statements(),
                        until_node.is_begin_modifier(),
                        true,
                        parse_result,
                        scope,
                    )
                    .1;
            }
            _ => {
                value = Some(self.infer_node_type(class_name, node, parse_result, scope));
                self.apply_condition_effects(
                    class_name,
                    node,
                    ConditionOutcome::Either,
                    parse_result,
                    scope,
                );
            }
        }
        scope.clear_array_first_facts();
        ProcessedStatement {
            exits: statement_exits,
            deferred_effect,
            value,
            stored_reader,
        }
    }

    /// A call statement. Returns the statement's value when the call was inferred as a whole.
    fn process_call_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<Type> {
        let mut value = None;
        let call_node = node.as_call_node().expect("must be CallNode");
        let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        if Self::call_sets_regexp_match_globals(&method_name) {
            scope.regexp_match_captures = true;
            scope.regexp_required_captures = 0;
        }
        if matches!(method_name.as_str(), "raise" | "fail") {
            self.record_raise_exception_from_node(class_name, node, parse_result, scope);
        }
        self.record_enumerator_yielder_emissions_from_call(
            class_name,
            &call_node,
            parse_result,
            scope,
        );
        self.record_enumerator_yielder_block_argument_emission(
            class_name,
            &call_node,
            parse_result,
            scope,
        );
        if call_node.receiver().is_none() {
            let CollectedCallArgs {
                positional: arg_types,
                keywords: kw_types,
                keyword_rest_shape,
                open_splat,
            } = self.collect_call_arg_types_scoped_with_rest_shape(
                node,
                parse_result,
                class_name,
                scope,
            );
            if matches!(
                method_name.as_str(),
                "send" | "public_send" | "__send__" | "try" | "try!"
            ) && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if let Some(first_arg) = arg_list.first()
                    && let Some(target_methods) = self.static_dispatch_names_from_arg(
                        class_name,
                        first_arg,
                        parse_result,
                        scope,
                    )
                {
                    for target_method in &target_methods {
                        self.push_method_name_argument_definition_snapshot_if_literal(
                            parse_result.source(),
                            first_arg,
                            scope.current_self_type(class_name),
                            target_method,
                        );
                    }
                    self.add_static_dispatch_call_sites(
                        StaticDispatchCallSiteTarget {
                            class_name,
                            method_names: &target_methods,
                            method_is_singleton: scope.singleton_dispatch,
                        },
                        &call_node,
                        parse_result,
                        class_name,
                        scope,
                    );
                }
            }
            if let Some(args) = call_node.arguments() {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if matches!(
                    method_name.as_str(),
                    "instance_variable_get"
                        | "instance_variable_set"
                        | "instance_variable_defined?"
                ) {
                    let context = self.implicit_ivar_reflection_context(class_name, scope);
                    let _ = self.infer_static_ivar_reflection_call(
                        class_name,
                        &method_name,
                        &arg_list,
                        0,
                        &[context],
                        true,
                        None,
                        parse_result,
                        scope,
                    );
                } else if matches!(
                    method_name.as_str(),
                    "class_variable_get" | "class_variable_set" | "class_variable_defined?"
                ) {
                    if let Some(owner) =
                        self.static_class_variable_implicit_owner(class_name, scope)
                    {
                        let _ = self.infer_static_class_variable_reflection_call(
                            class_name,
                            &method_name,
                            &arg_list,
                            0,
                            &[owner],
                            parse_result,
                            scope,
                        );
                    }
                } else if matches!(
                    method_name.as_str(),
                    "send" | "public_send" | "__send__" | "try" | "try!"
                ) && let Some(first_arg) = arg_list.first()
                    && let Some(target_methods) = self.static_dispatch_names_from_arg(
                        class_name,
                        first_arg,
                        parse_result,
                        scope,
                    )
                    && target_methods.len() == 1
                    && matches!(
                        target_methods[0].as_str(),
                        "instance_variable_get"
                            | "instance_variable_set"
                            | "instance_variable_defined?"
                    )
                {
                    let context = self.implicit_ivar_reflection_context(class_name, scope);
                    let _ = self.infer_static_ivar_reflection_call(
                        class_name,
                        &target_methods[0],
                        &arg_list,
                        1,
                        &[context],
                        true,
                        None,
                        parse_result,
                        scope,
                    );
                } else if matches!(
                    method_name.as_str(),
                    "send" | "public_send" | "__send__" | "try" | "try!"
                ) && let Some(first_arg) = arg_list.first()
                    && let Some(target_methods) = self.static_dispatch_names_from_arg(
                        class_name,
                        first_arg,
                        parse_result,
                        scope,
                    )
                    && target_methods.len() == 1
                    && matches!(
                        target_methods[0].as_str(),
                        "class_variable_get" | "class_variable_set" | "class_variable_defined?"
                    )
                    && let Some(owner) =
                        self.static_class_variable_implicit_owner(class_name, scope)
                {
                    let _ = self.infer_static_class_variable_reflection_call(
                        class_name,
                        &target_methods[0],
                        &arg_list,
                        1,
                        &[owner],
                        parse_result,
                        scope,
                    );
                }
            }
            let block = self.infer_user_defined_call_block(
                class_name,
                &method_name,
                scope.singleton_dispatch,
                None,
                class_name,
                &call_node,
                parse_result,
                scope,
            );
            self.record_arg_check_site(
                &call_node,
                parse_result,
                &scope.current_self_type(class_name),
                &method_name,
                scope.singleton_dispatch,
                class_name,
                scope.method_name.as_deref(),
                scope.method_context_singleton_dispatch,
                &arg_types,
                &kw_types,
            );
            if let Some(block) = block.as_ref() {
                self.record_hover_block_return(&call_node, block.return_type.clone());
            }
            let call_site_method_name: Arc<str> = method_name.clone().into();
            self.record_inferred_call_site_at(
                class_name,
                {
                    let caller_context = Self::call_site_caller_context(
                        class_name,
                        scope,
                        &arg_types,
                        &kw_types,
                        keyword_rest_shape.as_deref(),
                        &block,
                    );
                    let keyword_arg_types = kw_types
                        .into_iter()
                        .map(|(name, ty)| (name.into(), ty))
                        .collect();
                    CallSite {
                        method_name: call_site_method_name.clone(),
                        method_is_singleton: scope.singleton_dispatch,
                        arg_types,
                        keyword_arg_types,
                        keyword_rest_shape,
                        block: block.map(Box::new),
                        caller_context,
                        open_splat,
                        self_call: true,
                    }
                },
                Self::fact_span(&call_node.location()),
            );
            // Emit a hover snapshot for the implicit-self call so non-last positions (`greet` on its own statement) surface the dispatch result just like the last position does.
            // We cannot call infer_node_type here — doing so would run block inference a second time and widen block return types (breaking block forwarding scenarios).
            if let Some(msg_loc) = call_node.message_loc() {
                let receiver_type = scope.current_self_type(class_name);
                // When self has been switched (e.g. inside an instance_eval / instance_exec block), a bare call's deferred owner is the current self surface, not the lexical class_name. As in the value-inference path (the self_overridden branch), use that type if it resolves with the current self, otherwise fall back to a deferred ref on the receiver surface (an untyped receiver with no nameable owner is excluded from mm handling).
                let result_type = if scope.self_override.is_some() {
                    let resolved =
                        self.resolve_method_on_call(&receiver_type, &method_name, &call_node);
                    if resolved != Type::Untyped && Self::is_concrete(&resolved) {
                        resolved
                    } else {
                        Type::ReceiverMethodRef(
                            Box::new(receiver_type.clone()),
                            Sym::new(&method_name),
                        )
                    }
                } else if method_name == "tag" {
                    let resolved =
                        self.resolve_method_on_call(&receiver_type, &method_name, &call_node);
                    if resolved != Type::Untyped && Self::is_concrete(&resolved) {
                        resolved
                    } else {
                        Self::override_result_with_self_fact(
                            scope,
                            class_name,
                            &call_node,
                            &method_name,
                            Type::MethodReturnRef(class_name.into(), method_name.clone().into()),
                        )
                    }
                } else {
                    Self::override_result_with_self_fact(
                        scope,
                        class_name,
                        &call_node,
                        &method_name,
                        Type::MethodReturnRef(class_name.into(), method_name.clone().into()),
                    )
                };
                self.push_hover_snapshot(HoverSnapshot {
                    start: msg_loc.start_offset(),
                    end: msg_loc.end_offset(),
                    name: method_name.clone(),
                    target: HoverTarget::MethodCall {
                        receiver_type,
                        result_type,
                        has_block: call_node.block().is_some(),
                        safe_navigation: call_node.is_safe_navigation(),
                        singleton_dispatch: scope.singleton_dispatch,
                        respond_to_guards: if scope.respond_to_guards.is_empty() {
                            Vec::new()
                        } else {
                            call_node
                                .receiver()
                                .and_then(|receiver| Self::respond_to_guard_subject(&receiver))
                                .map_or_else(Vec::new, |name| {
                                    scope.respond_to_guards_for_local(&name)
                                })
                        },
                    },
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
            }
        } else {
            let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
            if let Some(receiver) = call_node.receiver() {
                if let Some((target, existing)) =
                    self.resolve_alias_assignment_source(class_name, &receiver, parse_result, scope)
                {
                    if method_name == "[]="
                        && let Some(args) = call_node.arguments()
                    {
                        let arg_nodes: Vec<_> = args.arguments().iter().collect();
                        if arg_nodes.len() >= 2 {
                            let value_ty = self.infer_node_type(
                                class_name,
                                arg_nodes.last().expect("[]=: value arg must exist"),
                                parse_result,
                                scope,
                            );
                            self.apply_index_write_to_alias_target(
                                class_name,
                                scope,
                                (target, existing),
                                IndexWriteKey {
                                    node: &arg_nodes[0],
                                    slice: Self::index_write_is_slice(&arg_nodes),
                                    known_type: None,
                                },
                                value_ty,
                                parse_result,
                            );
                        }
                    } else if matches!(method_name.as_str(), "merge!" | "update")
                        && matches!(
                            existing,
                            Type::Record(_) | Type::Hash(_, _) | Type::Union(_)
                        )
                        && let Some(new_type) = self.resolve_hash_merge(
                            class_name,
                            &existing,
                            &call_node,
                            parse_result,
                            scope,
                        )
                    {
                        self.write_alias_target(class_name, scope, &target, &existing, new_type);
                    } else if method_name == "transform_keys!"
                        && matches!(
                            existing,
                            Type::Record(_) | Type::Hash(_, _) | Type::Union(_)
                        )
                        && let Some(new_type) = self.resolve_hash_transform_keys_arg(
                            class_name,
                            &existing,
                            &call_node,
                            parse_result,
                            scope,
                        )
                    {
                        self.write_alias_target(class_name, scope, &target, &existing, new_type);
                    }
                } else if method_name == "[]="
                    && let Some(args) = call_node.arguments()
                {
                    let arg_nodes: Vec<_> = args.arguments().iter().collect();
                    if arg_nodes.len() >= 2 {
                        let value_ty = self.infer_node_type(
                            class_name,
                            arg_nodes.last().expect("[]=: value arg must exist"),
                            parse_result,
                            scope,
                        );
                        self.mark_initialized_record_key(
                            class_name,
                            &receiver,
                            &arg_nodes[0],
                            parse_result,
                            scope,
                        );
                        self.apply_index_write_side_effect(
                            class_name,
                            Some(receiver),
                            Some(args),
                            value_ty,
                            parse_result,
                            scope,
                        );
                    }
                }
            }
            value = Some(self.infer_node_type(class_name, node, parse_result, scope));
            self.apply_runtime_fact_call(class_name, &call_node, parse_result, scope);
        }
        self.apply_assertion_narrowing(class_name, &call_node, parse_result, scope);
        self.process_call_block_side_effects(class_name, &call_node, parse_result, scope);
        self.apply_receiver_mutating_call_side_effect(class_name, &call_node, parse_result, scope);
        self.apply_proc_call_captured_writes(&call_node, scope);
        self.apply_block_dependent_enumerator_receiver_side_effect(
            class_name,
            &call_node,
            parse_result,
            scope,
        );
        value
    }

    /// Returns whether the statements cannot complete normally; later code is then skipped.
    pub(in crate::inference) fn process_statements_for_returns(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> bool {
        for node in statements.body().iter() {
            if self.process_statement(class_name, &node, parse_result, scope)
                || self.node_always_exits_in_method_scope(class_name, scope, &node)
            {
                return true;
            }
        }
        false
    }
}
