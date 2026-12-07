//! Return types of bodies and statements.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    /// At a method body's `return x unless block_given?`, a call without a block returns `x`
    /// or a value returned before it.
    fn capture_blockless_return(
        &mut self,
        class_name: &str,
        statements_start: usize,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if self.blockless_return_capture != Some((statements_start, None)) {
            return;
        }
        let Some(value) = Self::blockless_guard_return_value(node) else {
            return;
        };
        let value_type = match value {
            Some(value) => {
                let observations = self.suspend_source_observations();
                let ty = self.infer_node_type(class_name, &value, parse_result, scope);
                self.resume_source_observations(observations);
                ty
            }
            None => Type::Nil,
        };
        let mut types = scope.return_types.clone();
        types.push(value_type);
        self.blockless_return_capture =
            Some((statements_start, Some(Self::merge_reachable_types(types))));
    }

    /// The value of `return x unless block_given?` or `return x if !block_given?`: `Some(None)`
    /// for a bare `return`. Only simple values qualify, so reading them has no side effects.
    fn blockless_guard_return_value<'pr>(node: &Node<'pr>) -> Option<Option<Node<'pr>>> {
        let is_block_given = |node: &Node<'_>| {
            node.as_call_node().is_some_and(|call| {
                call.name().as_slice() == b"block_given?"
                    && call.receiver().is_none()
                    && call.arguments().is_none()
            })
        };
        let statements = if let Some(unless_node) = node.as_unless_node() {
            if unless_node.else_clause().is_some() || !is_block_given(&unless_node.predicate()) {
                return None;
            }
            unless_node.statements()?
        } else {
            let if_node = node.as_if_node()?;
            let negated = if_node.predicate().as_call_node().is_some_and(|call| {
                call.name().as_slice() == b"!"
                    && call
                        .receiver()
                        .is_some_and(|receiver| is_block_given(&receiver))
            });
            if if_node.subsequent().is_some() || !negated {
                return None;
            }
            if_node.statements()?
        };
        let mut body = statements.body().iter();
        let (Some(statement), None) = (body.next(), body.next()) else {
            return None;
        };
        let return_node = statement.as_return_node()?;
        let Some(arguments) = return_node.arguments() else {
            return Some(None);
        };
        let mut values = arguments.arguments().iter();
        let (Some(value), None) = (values.next(), values.next()) else {
            return None;
        };
        matches!(
            value,
            Node::LocalVariableReadNode { .. }
                | Node::InstanceVariableReadNode { .. }
                | Node::SelfNode { .. }
                | Node::NilNode { .. }
        )
        .then_some(Some(value))
    }

    pub(in crate::inference) fn infer_body_return_type(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let Some(_infer_guard) = InferNodeGuard::enter() else {
            return Type::Untyped;
        };
        match body {
            Node::StatementsNode { .. } => {
                let statements = body.as_statements_node().expect("must be StatementsNode");
                let mut body_nodes = statements.body().iter().peekable();
                while let Some(node) = body_nodes.next() {
                    if body_nodes.peek().is_some() {
                        self.capture_blockless_return(
                            class_name,
                            statements.location().start_offset(),
                            &node,
                            parse_result,
                            scope,
                        );
                        let statement_exits =
                            self.process_statement(class_name, &node, parse_result, scope);
                        if statement_exits
                            || self.node_always_exits_in_method_scope(class_name, scope, &node)
                        {
                            return Self::normal_flow_type_from_scope(scope, None);
                        }
                        continue;
                    }
                    let implicit =
                        self.infer_last_statement_type(class_name, &node, parse_result, scope);
                    let implicit = (!self
                        .node_always_exits_in_method_scope(class_name, scope, &node))
                    .then_some(implicit);
                    self.record_raise_exception_from_node(class_name, &node, parse_result, scope);
                    return Self::normal_flow_type_from_scope(scope, implicit);
                }
                Type::Nil
            }
            Node::BeginNode { .. } => {
                let begin_node = body.as_begin_node().expect("must be BeginNode");
                if Self::begin_ensure_always_exits(&begin_node) {
                    if let Some(ensure_clause) = begin_node.ensure_clause()
                        && let Some(ensure_stmts) = ensure_clause.statements()
                    {
                        self.infer_statements_return_type(
                            class_name,
                            &ensure_stmts,
                            parse_result,
                            scope,
                        );
                    }
                    return Type::Bot;
                }
                let live_rescue =
                    self.live_rescue_clause(class_name, &begin_node, parse_result, scope);
                let normal = if let Some(else_clause) = begin_node.else_clause()
                    && let Some(else_stmts) = else_clause.statements()
                {
                    if let Some(stmts) = begin_node.statements() {
                        self.infer_statements_return_type(class_name, &stmts, parse_result, scope);
                    }
                    self.infer_statements_return_type(class_name, &else_stmts, parse_result, scope)
                } else if let Some(stmts) = begin_node.statements() {
                    self.infer_statements_return_type(class_name, &stmts, parse_result, scope)
                } else {
                    Type::Nil
                };
                let result = if let Some(rescue_clause) = live_rescue {
                    let rescue_type =
                        self.infer_rescue_type(class_name, &rescue_clause, parse_result, scope);
                    normal.union_with(rescue_type)
                } else {
                    normal
                };
                if let Some(ensure_clause) = begin_node.ensure_clause()
                    && let Some(ensure_stmts) = ensure_clause.statements()
                {
                    self.infer_statements_return_type(
                        class_name,
                        &ensure_stmts,
                        parse_result,
                        scope,
                    );
                }
                result
            }
            _ => {
                self.apply_sorbet_self_bind_for_statement(class_name, body, parse_result, scope);
                self.infer_node_type(class_name, body, parse_result, scope)
            }
        }
    }

    pub(in crate::inference) fn infer_last_statement_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let Some(_infer_guard) = InferNodeGuard::enter() else {
            return Type::Untyped;
        };
        Self::invalidate_array_element_facts_for_statement(node, scope);
        if matches!(
            node,
            Node::IfNode { .. }
                | Node::UnlessNode { .. }
                | Node::CaseNode { .. }
                | Node::CaseMatchNode { .. }
                | Node::BeginNode { .. }
                | Node::RescueModifierNode { .. }
                | Node::WhileNode { .. }
                | Node::UntilNode { .. }
                | Node::ForNode { .. }
                | Node::AndNode { .. }
                | Node::OrNode { .. }
        ) {
            self.apply_sorbet_self_bind_for_statement(class_name, node, parse_result, scope);
            return self.infer_node_type_with_scope(class_name, node, parse_result, scope);
        }
        if let Some(def_node) = node.as_def_node() {
            self.process_statement(class_name, node, parse_result, scope);
            return Type::LiteralSymbol(Sym::new(
                String::from_utf8_lossy(def_node.name().as_slice()).as_ref(),
            ));
        }
        if let Some(call_node) = node.as_call_node() {
            let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
            if Self::is_receiver_mutating_collection_method(&method_name) {
                self.apply_sorbet_self_bind_for_statement(class_name, node, parse_result, scope);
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
                let ty = self.infer_node_type(class_name, node, parse_result, scope);
                self.apply_runtime_fact_call(class_name, &call_node, parse_result, scope);
                self.process_call_block_side_effects(class_name, &call_node, parse_result, scope);
                self.apply_receiver_mutating_call_side_effect(
                    class_name,
                    &call_node,
                    parse_result,
                    scope,
                );
                self.apply_proc_call_captured_writes(&call_node, scope);
                return ty;
            }
        }
        let class_loads = self.class_loads;
        let locals_before = scope.locals.clone();
        let ProcessedStatement {
            deferred_effect,
            value,
            stored_reader,
            ..
        } = self.process_statement_keeping_read_facts(class_name, node, parse_result, scope);
        // Inferring `x = f(x)` again would read the `x` it just wrote. In a loop or block that
        // value does reach the next pass, so the call sees it there.
        let in_loop = scope.loop_depth > 0 || scope.jump_entry_locals.is_some();
        let value = if node.as_local_variable_write_node().is_some() {
            value.filter(|_| !in_loop)
        } else if self.class_loads != class_loads || !scope.locals.same_entries(&locals_before) {
            // The walk loaded classes or changed locals after parts of the statement were
            // inferred, so inferring it again can see more.
            None
        } else {
            // The walk records call sites, so a value that still waits on another method may
            // resolve when it is inferred again.
            value.filter(|ty| !Self::type_waits_on_method_return(ty))
        };
        let ty = match value {
            Some(ty) => ty,
            None => self.infer_node_type(class_name, node, parse_result, scope),
        };
        self.finish_statement_self_facts(class_name, node, deferred_effect, stored_reader, scope);
        ty
    }

    fn normal_flow_type_from_scope(scope: &Scope, implicit: Option<Type>) -> Type {
        let mut types = scope.next_types.clone();
        if let Some(implicit) = implicit {
            types.push(implicit);
        }
        Self::merge_reachable_types(types)
    }

    pub(in crate::inference) fn optional_block_value_type(
        node: &Node<'_>,
        ty: Type,
        scope: &Scope,
    ) -> Type {
        let Some(block_name) = scope.current_block_param_name.as_deref() else {
            return ty;
        };
        let Some(read) = node.as_local_variable_read_node() else {
            return ty;
        };
        if String::from_utf8_lossy(read.name().as_slice()) == block_name {
            ty.union_with(Type::Nil)
        } else {
            ty
        }
    }

    pub(in crate::inference) fn infer_control_arguments_type(
        &mut self,
        class_name: &str,
        arguments: Option<ruby_prism::ArgumentsNode<'_>>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let Some(arguments) = arguments else {
            return Type::Nil;
        };
        let arg_nodes: Vec<_> = arguments.arguments().iter().collect();
        match arg_nodes.len() {
            0 => Type::Nil,
            1 => self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope),
            _ => Type::Tuple(
                arg_nodes
                    .iter()
                    .map(|arg| self.infer_node_type(class_name, arg, parse_result, scope))
                    .collect(),
            ),
        }
    }

    pub(in crate::inference) fn include_optional_control_type(
        result: Type,
        control_type: &Option<Type>,
    ) -> Type {
        if let Some(control_type) = control_type {
            Type::from_type_vec_preserve_untyped(vec![result, control_type.clone()])
        } else {
            result
        }
    }

    pub(in crate::inference) fn infer_kernel_loop_block_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let Some(body) = block.body() else {
            return Some(Type::Bot);
        };

        let mut loop_scope = scope.clone();
        loop_scope.loop_depth += 1;
        loop_scope.clear_self_facts();
        if let Some(params_node) = block.parameters() {
            self.bind_block_param_types(
                class_name,
                &params_node,
                &[Type::Untyped],
                parse_result,
                &mut loop_scope,
            );
        }
        let _ = self.infer_body_return_type(class_name, &body, parse_result, &mut loop_scope);
        if loop_scope.break_types.is_empty() {
            Some(Type::Bot)
        } else {
            Some(Self::merge_reachable_types(loop_scope.break_types))
        }
    }

    pub(in crate::inference) fn merge_reachable_types(types: Vec<Type>) -> Type {
        let mut reachable: Vec<Type> = types
            .into_iter()
            .filter(|ty| !matches!(ty, Type::Bot))
            .collect();
        match reachable.len() {
            0 => Type::Bot,
            1 => reachable.pop().unwrap(),
            _ => Type::from_type_vec_preserve_untyped(reachable),
        }
    }

    pub(in crate::inference) fn infer_statements_return_type(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let mut body_nodes = statements.body().iter().peekable();
        while let Some(node) = body_nodes.next() {
            if body_nodes.peek().is_some() {
                let statement_exits =
                    self.process_statement(class_name, &node, parse_result, scope);
                self.record_raise_exception_from_node(class_name, &node, parse_result, scope);
                if statement_exits
                    || self.node_always_exits_in_method_scope(class_name, scope, &node)
                    || Self::statement_assigns_bot(&node, scope)
                {
                    return Self::normal_flow_type_from_scope(scope, Some(Type::Bot));
                }
                continue;
            }
            let implicit = self.infer_last_statement_type(class_name, &node, parse_result, scope);
            self.record_raise_exception_from_node(class_name, &node, parse_result, scope);
            let implicit = (!self.node_always_exits_in_method_scope(class_name, scope, &node))
                .then_some(implicit);
            return Self::normal_flow_type_from_scope(scope, implicit);
        }
        Type::Nil
    }

    pub(in crate::inference) fn is_void_by_convention_ex(
        &self,
        class_name: &str,
        method_name: &str,
        return_type: &Type,
        body: Option<&Node<'_>>,
        parse_result: &ParseResult<'_>,
    ) -> bool {
        if self.rails_feature_enabled() && self.is_action_controller_class(class_name) {
            const CONTROLLER_ACTIONS: &[&str] = &[
                "create", "update", "destroy", "index", "show", "new", "edit",
            ];
            if CONTROLLER_ACTIONS.contains(&method_name) {
                if self.return_type_is_controller_void(class_name, return_type) {
                    return true;
                }
                if body.is_some_and(Self::last_statement_is_ivar_assign) {
                    return true;
                }
            }
        }

        *return_type == Type::Untyped
            && self.is_void_when_unknown(class_name, method_name, body, parse_result)
    }

    /// Whether `class_name#method_name` is `void` once its return stays unknown: a method run
    /// for its effect. Nothing may show that it returns a value: neither its body nor a call
    /// in its source that uses the value.
    pub(in crate::inference) fn is_void_when_unknown(
        &self,
        class_name: &str,
        method_name: &str,
        body: Option<&Node<'_>>,
        parse_result: &ParseResult<'_>,
    ) -> bool {
        self.is_void_when_unknown_by_name(class_name, method_name)
            && !body.is_some_and(Self::body_returns_a_plain_value)
            && !self.source_uses_value_of_self_call(parse_result, method_name)
    }

    /// A body with a literal other than `nil` or a variable read where its value is returned:
    /// after `return`, or as the last expression of the body or of one of its branches. An
    /// assignment there is written for its effect, so the assigned value does not count.
    fn body_returns_a_plain_value(body: &Node<'_>) -> bool {
        if Self::tail_is_plain_value(body) {
            return true;
        }
        let mut returns = PlainValueReturnFinder { found: false };
        ruby_prism::Visit::visit(&mut returns, body);
        returns.found
    }

    /// Whether a call to `method_name` without a receiver is used as a value somewhere in the
    /// source (an argument, the right side of an assignment, a condition).
    fn source_uses_value_of_self_call(
        &self,
        parse_result: &ParseResult<'_>,
        method_name: &str,
    ) -> bool {
        let source = parse_result.source().as_ptr() as usize;
        let mut cached = self.value_used_self_calls.borrow_mut();
        let calls = match &mut *cached {
            Some(calls) if calls.source == source => calls,
            stale => {
                let mut calls = ValueUsedSelfCalls {
                    source,
                    names: FxHashSet::default(),
                };
                ruby_prism::Visit::visit(&mut calls, &parse_result.node());
                stale.insert(calls)
            }
        };
        calls.names.contains(method_name.as_bytes())
    }

    fn tail_is_plain_value(node: &Node<'_>) -> bool {
        let statements_tail = |statements: Option<ruby_prism::StatementsNode<'_>>| {
            statements
                .and_then(|statements| statements.body().iter().last())
                .is_some_and(|last| Self::tail_is_plain_value(&last))
        };
        let else_tail = |clause: Option<ruby_prism::ElseNode<'_>>| {
            clause.is_some_and(|clause| statements_tail(clause.statements()))
        };
        match node {
            Node::StatementsNode { .. } => statements_tail(node.as_statements_node()),
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|parens| parens.body())
                .is_some_and(|body| Self::tail_is_plain_value(&body)),
            Node::IfNode { .. } => {
                let branch = node.as_if_node().expect("must be IfNode");
                statements_tail(branch.statements())
                    || branch
                        .subsequent()
                        .is_some_and(|next| Self::tail_is_plain_value(&next))
            }
            Node::UnlessNode { .. } => {
                let branch = node.as_unless_node().expect("must be UnlessNode");
                statements_tail(branch.statements()) || else_tail(branch.else_clause())
            }
            Node::ElseNode { .. } => else_tail(node.as_else_node()),
            Node::CaseNode { .. } => {
                let case = node.as_case_node().expect("must be CaseNode");
                case.conditions().iter().any(|arm| {
                    arm.as_when_node()
                        .is_some_and(|arm| statements_tail(arm.statements()))
                }) || else_tail(case.else_clause())
            }
            Node::CaseMatchNode { .. } => {
                let case = node.as_case_match_node().expect("must be CaseMatchNode");
                case.conditions().iter().any(|arm| {
                    arm.as_in_node()
                        .is_some_and(|arm| statements_tail(arm.statements()))
                }) || else_tail(case.else_clause())
            }
            Node::BeginNode { .. } => {
                let begin = node.as_begin_node().expect("must be BeginNode");
                let mut rescue = begin.rescue_clause();
                while let Some(clause) = rescue {
                    if statements_tail(clause.statements()) {
                        return true;
                    }
                    rescue = clause.subsequent();
                }
                // The value of a body that does not raise is that of its `else` when it has one.
                match begin.else_clause() {
                    Some(clause) => statements_tail(clause.statements()),
                    None => statements_tail(begin.statements()),
                }
            }
            Node::RescueModifierNode { .. } => {
                let rescue = node
                    .as_rescue_modifier_node()
                    .expect("must be RescueModifierNode");
                Self::tail_is_plain_value(&rescue.expression())
                    || Self::tail_is_plain_value(&rescue.rescue_expression())
            }
            Node::ArrayNode { .. }
            | Node::HashNode { .. }
            | Node::LocalVariableReadNode { .. }
            | Node::InstanceVariableReadNode { .. } => true,
            _ => Self::widened_static_literal_node_type(node).is_some_and(|ty| ty != Type::Nil),
        }
    }

    /// A call that never returns only because the module method it lands on ends in an abstract
    /// method: the receiver's own definition of that method answers instead.
    pub(in crate::inference) fn dispatch_abstract_tail_call(
        &self,
        receiver: &Type,
        method_name: &str,
        result: Type,
    ) -> Type {
        if result != Type::Bot || !matches!(receiver, Type::Class(_) | Type::Generic { .. }) {
            return result;
        }
        self.type_to_class_name(receiver)
            .and_then(|class_name| {
                self.registry
                    .abstract_tail_dispatch(&class_name, method_name)
            })
            .unwrap_or(result)
    }

    /// A return that waits on a call, alone or as a union member (`if c then x.y end`,
    /// `self.x ||= y`, `c ? false : x.y`). A union renders as `untyped` once one member does.
    pub(in crate::inference) fn return_waits_on_call(return_type: &Type) -> bool {
        fn is_call(ty: &Type) -> bool {
            match ty {
                Type::MethodReturnRef(..)
                | Type::ReceiverMethodRef(..)
                | Type::BlockCallRef(..) => true,
                Type::TruthyProjection(inner)
                | Type::NonNilProjection(inner)
                | Type::OrWriteReader(inner) => is_call(inner),
                _ => false,
            }
        }
        match return_type {
            Type::Union(parts) => parts.iter().any(is_call),
            ty => is_call(ty),
        }
    }

    /// Rails callbacks (`set_*`, `assign_*`), migration actions, and job `perform` methods run
    /// for their effect.
    fn is_void_when_unknown_by_name(&self, class_name: &str, method_name: &str) -> bool {
        const MIGRATION_ACTIONS: &[&str] = &["up", "down", "change"];

        // A predicate is called for its answer.
        if method_name.ends_with('?') {
            return false;
        }
        if self.rails_feature_enabled() {
            if method_name.starts_with("set_") || method_name.starts_with("assign_") {
                return true;
            }
            if MIGRATION_ACTIONS.contains(&method_name)
                && self.is_active_record_migration_class(class_name)
            {
                return true;
            }
        }
        method_name == "perform" && (class_name.ends_with("Worker") || class_name.ends_with("Job"))
    }

    /// The method named by a body's last statement when it is a call on implicit or explicit
    /// `self` without a block.
    pub(in crate::inference) fn last_statement_self_call_name(body: &Node<'_>) -> Option<String> {
        let statement = body.as_statements_node()?.body().iter().last()?;
        let call = statement.as_call_node()?;
        if call.block().is_some()
            || call
                .receiver()
                .is_some_and(|receiver| receiver.as_self_node().is_none())
        {
            return None;
        }
        Some(String::from_utf8_lossy(call.name().as_slice()).into_owned())
    }

    /// A body that is only `raise NotImplementedError` (or `fail`, with a message or `.new`):
    /// a method left for the including or inheriting class to define.
    pub(in crate::inference) fn body_only_raises_not_implemented(body: &Node<'_>) -> bool {
        let statement = match body.as_statements_node() {
            Some(statements) => {
                let mut nodes = statements.body().iter();
                match (nodes.next(), nodes.next()) {
                    (Some(node), None) => node,
                    _ => return false,
                }
            }
            None => return false,
        };
        let Some(call) = statement.as_call_node() else {
            return false;
        };
        if call.receiver().is_some() || !matches!(call.name().as_slice(), b"raise" | b"fail") {
            return false;
        }
        let Some(first) = call
            .arguments()
            .and_then(|args| args.arguments().iter().next())
        else {
            return false;
        };
        let first = match first.as_call_node() {
            Some(new_call) if new_call.name().as_slice() == b"new" => match new_call.receiver() {
                Some(receiver) => receiver,
                None => return false,
            },
            _ => first,
        };
        let name = if let Some(constant) = first.as_constant_read_node() {
            constant.name()
        } else if let Some(path) = first.as_constant_path_node() {
            match path.name() {
                Some(name) => name,
                None => return false,
            }
        } else {
            return false;
        };
        name.as_slice() == b"NotImplementedError"
    }

    fn last_statement_is_ivar_assign(body: &Node<'_>) -> bool {
        match body {
            Node::StatementsNode { .. } => {
                let statements = body.as_statements_node().expect("must be StatementsNode");
                statements
                    .body()
                    .iter()
                    .last()
                    .is_some_and(|node| Self::node_is_ivar_assign(&node))
            }
            _ => Self::node_is_ivar_assign(body),
        }
    }

    fn node_is_ivar_assign(node: &Node<'_>) -> bool {
        matches!(
            node,
            Node::InstanceVariableWriteNode { .. }
                | Node::InstanceVariableOrWriteNode { .. }
                | Node::InstanceVariableAndWriteNode { .. }
                | Node::InstanceVariableOperatorWriteNode { .. }
        )
    }

    fn return_type_is_controller_void(&self, class_name: &str, return_type: &Type) -> bool {
        match return_type {
            Type::Untyped => true,
            Type::MethodReturnRef(_, method) | Type::ReceiverMethodRef(_, method) => {
                method_tables::VOID_TERMINAL_METHODS.contains(&method.as_str())
                    || method_tables::EXTENDED_VOID_TERMINAL_METHODS.contains(&method.as_str())
                    || (method == "respond_to" && !self.has_own_method(class_name, "respond_to"))
                    || method == "authorize"
                    || method == "authorize!"
            }
            Type::BlockCallRef(call, _) => self.return_type_is_controller_void(class_name, call),
            Type::Union(parts) => parts
                .iter()
                .all(|t| self.return_type_is_controller_void(class_name, t)),
            Type::Void | Type::Nil => true,
            _ => false,
        }
    }

    fn is_active_record_migration_class(&self, class_name: &str) -> bool {
        if let Some(sc) = self.registry.get_superclass(class_name) {
            return sc.starts_with("ActiveRecord::Migration");
        }
        false
    }
}

/// Finds a `return` of the method that gives a literal other than `nil` or a variable.
struct PlainValueReturnFinder {
    found: bool,
}

impl<'pr> ruby_prism::Visit<'pr> for PlainValueReturnFinder {
    fn visit_return_node(&mut self, node: &ruby_prism::ReturnNode<'pr>) {
        let mut values = node
            .arguments()
            .into_iter()
            .flat_map(|arguments| arguments.arguments().iter());
        self.found |= match (values.next(), values.next()) {
            (Some(value), None) => InferenceEngine::tail_is_plain_value(&value),
            // `return a, b` gives an array.
            (Some(_), Some(_)) => true,
            (None, _) => false,
        };
    }

    // A `return` in these leaves them, not the method.
    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}

    fn visit_lambda_node(&mut self, _node: &ruby_prism::LambdaNode<'pr>) {}
}

/// The names of the calls without a receiver whose value a source uses.
pub(in crate::inference) struct ValueUsedSelfCalls {
    /// Address of the source text, to tell one source from the next.
    source: usize,
    names: FxHashSet<Box<[u8]>>,
}

impl<'pr> ruby_prism::Visit<'pr> for ValueUsedSelfCalls {
    fn visit_statements_node(&mut self, node: &ruby_prism::StatementsNode<'pr>) {
        for statement in node.body().iter() {
            match statement.as_call_node() {
                // A call that is a statement of its own does not show a use of its value.
                Some(call) => ruby_prism::visit_call_node(self, &call),
                None => self.visit(&statement),
            }
        }
    }

    fn visit_return_node(&mut self, node: &ruby_prism::ReturnNode<'pr>) {
        let values = node
            .arguments()
            .into_iter()
            .flat_map(|arguments| arguments.arguments().iter());
        for value in values {
            match value.as_call_node() {
                // The value is passed on, as that of a last statement is.
                Some(call) => ruby_prism::visit_call_node(self, &call),
                None => self.visit(&value),
            }
        }
    }

    fn visit_embedded_statements_node(&mut self, node: &ruby_prism::EmbeddedStatementsNode<'pr>) {
        for statement in node.statements().iter().flat_map(|s| s.body().iter()) {
            self.visit(&statement);
        }
    }

    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        if node
            .receiver()
            .is_none_or(|receiver| receiver.as_self_node().is_some())
        {
            self.names.insert(node.name().as_slice().into());
        }
        ruby_prism::visit_call_node(self, node);
    }
}
