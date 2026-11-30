//! `rescue`, `ensure`, and exception flow.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn merge_exception_entries(
        base: Option<&ExceptionEntry>,
        then_scope: Option<&ExceptionEntry>,
        else_scope: Option<&ExceptionEntry>,
    ) -> Option<Arc<ExceptionEntry>> {
        let entries: Vec<&ExceptionEntry> = [base, then_scope, else_scope]
            .into_iter()
            .flatten()
            .collect();
        let exception_type = entries
            .iter()
            .filter_map(|entry| entry.exception_type.clone())
            .reduce(Type::union_with);
        let has_unknown_exception = entries.iter().any(|entry| entry.has_unknown_exception);
        if entries.iter().all(|entry| entry.locals.is_empty())
            && exception_type.is_none()
            && !has_unknown_exception
        {
            return None;
        }
        // Only the locals the entries disagree on need a join.
        let (first, rest) = entries.split_first()?;
        let mut differing: Vec<&str> = Vec::new();
        for entry in rest {
            first
                .locals
                .diff(&entry.locals, |name, _, _| differing.push(name));
        }
        differing.sort_unstable();
        differing.dedup();
        let joined: Vec<(&str, Type)> = differing
            .into_iter()
            .map(|name| {
                let types: Vec<Type> = entries
                    .iter()
                    .filter_map(|entry| entry.locals.get(name).cloned())
                    .collect();
                (name, Type::from_type_vec(types))
            })
            .collect();
        let versions: Vec<&LocalMap<Type>> = entries.iter().map(|entry| &entry.locals).collect();
        let merged = LocalMap::with_updates(&versions, joined);
        Some(Arc::new(ExceptionEntry {
            locals: merged,
            exception_type,
            has_unknown_exception,
        }))
    }

    /// The rescue clause of `begin_node`, unless control can never leave it normally.
    pub(in crate::inference) fn live_rescue_clause<'pr>(
        &self,
        class_name: &str,
        begin_node: &ruby_prism::BeginNode<'pr>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<ruby_prism::RescueNode<'pr>> {
        let rescue = begin_node.rescue_clause()?;
        if self.rescue_retries_every_entry(class_name, begin_node, &rescue, parse_result, scope) {
            return None;
        }
        Some(rescue)
    }

    /// A body that can only raise from `raise ... if guard` enters the rescue with `guard` still
    /// true, so a rescue opening with `retry if guard` always retries and yields no value.
    fn rescue_retries_every_entry(
        &self,
        class_name: &str,
        begin_node: &ruby_prism::BeginNode<'_>,
        rescue: &ruby_prism::RescueNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        if rescue.subsequent().is_some() {
            return false;
        }
        let Some(guard) = rescue
            .statements()
            .and_then(|statements| statements.body().iter().next())
            .and_then(|statement| Self::guard_of_single_statement_if(&statement))
            .filter(|(_, statement)| matches!(statement, Node::RetryNode { .. }))
            .map(|(guard, _)| guard)
        else {
            return false;
        };
        let Some(statements) = begin_node.statements() else {
            return false;
        };
        let source = parse_result.source();
        let guard_source = Self::node_source(source, &guard);
        let mut numeric_locals = HashSet::new();
        let mut is_numeric_local = |name: &[u8], added: bool| {
            let name = String::from_utf8_lossy(name).to_string();
            if added {
                numeric_locals.insert(name);
                return true;
            }
            numeric_locals.contains(&name)
                || scope.get(&name).is_some_and(Self::is_numeric_loop_type)
        };
        let mut saw_guarded_raise = false;
        for statement in statements.body().iter() {
            if let Some((statement_guard, action)) = Self::guard_of_single_statement_if(&statement)
            {
                if Self::node_source(source, &statement_guard) != guard_source
                    || !Self::is_numeric_comparison(&statement_guard, &mut is_numeric_local)
                    || !self.is_standard_raise_with_static_arguments(class_name, &action, scope)
                {
                    return false;
                }
                saw_guarded_raise = true;
                continue;
            }
            let safe = match &statement {
                Node::LocalVariableWriteNode { .. } => {
                    let write = statement
                        .as_local_variable_write_node()
                        .expect("must be LocalVariableWriteNode");
                    Self::is_numeric_literal(&write.value())
                        && is_numeric_local(write.name().as_slice(), true)
                }
                Node::LocalVariableOperatorWriteNode { .. } => {
                    let write = statement
                        .as_local_variable_operator_write_node()
                        .expect("must be LocalVariableOperatorWriteNode");
                    matches!(write.binary_operator().as_slice(), b"+" | b"-" | b"*")
                        && Self::is_numeric_literal(&write.value())
                        && is_numeric_local(write.name().as_slice(), false)
                }
                _ => Self::literal_singleton_type_from_node(&statement).is_some(),
            };
            if !safe {
                return false;
            }
        }
        saw_guarded_raise
    }

    fn guard_of_single_statement_if<'pr>(node: &Node<'pr>) -> Option<(Node<'pr>, Node<'pr>)> {
        let if_node = node.as_if_node()?;
        if if_node.subsequent().is_some() {
            return None;
        }
        let mut statements = if_node.statements()?.body().iter();
        let statement = statements.next()?;
        statements
            .next()
            .is_none()
            .then(|| (if_node.predicate(), statement))
    }

    fn node_source<'s>(source: &'s [u8], node: &Node<'_>) -> &'s [u8] {
        let location = node.location();
        source
            .get(location.start_offset()..location.end_offset())
            .unwrap_or_default()
    }

    fn is_numeric_literal(node: &Node<'_>) -> bool {
        matches!(node, Node::IntegerNode { .. } | Node::FloatNode { .. })
    }

    fn is_numeric_comparison(
        node: &Node<'_>,
        is_numeric_local: &mut impl FnMut(&[u8], bool) -> bool,
    ) -> bool {
        let Some(call) = node.as_call_node() else {
            return false;
        };
        if !matches!(
            call.name().as_slice(),
            b"<" | b"<=" | b">" | b">=" | b"==" | b"!="
        ) {
            return false;
        }
        let mut is_numeric_operand = |operand: &Node<'_>| {
            Self::is_numeric_literal(operand)
                || operand
                    .as_local_variable_read_node()
                    .is_some_and(|read| is_numeric_local(read.name().as_slice(), false))
        };
        call.receiver()
            .is_some_and(|receiver| is_numeric_operand(&receiver))
            && call.arguments().is_some_and(|arguments| {
                arguments
                    .arguments()
                    .iter()
                    .all(|argument| is_numeric_operand(&argument))
            })
    }

    fn is_standard_raise_with_static_arguments(
        &self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> bool {
        let Some(call) = node.as_call_node() else {
            return false;
        };
        let name = String::from_utf8_lossy(call.name().as_slice());
        matches!(name.as_ref(), "raise" | "fail")
            && call.receiver().is_none()
            && call.block().is_none()
            && call.arguments().is_none_or(|arguments| {
                arguments.arguments().iter().all(|argument| {
                    matches!(
                        argument,
                        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                    ) || Self::literal_singleton_type_from_node(&argument).is_some()
                })
            })
            && !self.registry.method_call_has_user_source_definition(
                class_name,
                &name,
                scope.singleton_dispatch,
            )
    }

    pub(in crate::inference) fn rescue_clause_always_exits(
        rescue_node: &ruby_prism::RescueNode<'_>,
    ) -> bool {
        rescue_node
            .statements()
            .is_some_and(|statements| Self::statements_always_exit(&statements))
            && rescue_node
                .subsequent()
                .is_none_or(|subsequent| Self::rescue_clause_always_exits(&subsequent))
    }

    pub(in crate::inference) fn rescue_clause_has_retry(
        rescue_node: &ruby_prism::RescueNode<'_>,
    ) -> bool {
        let in_body = rescue_node.statements().is_some_and(|stmts| {
            stmts
                .body()
                .iter()
                .any(|n| matches!(n, Node::RetryNode { .. }))
        });
        if in_body {
            return true;
        }
        rescue_node
            .subsequent()
            .is_some_and(|next| Self::rescue_clause_has_retry(&next))
    }

    pub(in crate::inference) fn infer_rescue_type(
        &mut self,
        class_name: &str,
        rescue_node: &ruby_prism::RescueNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let body_type = if self.rescue_clause_never_matches(class_name, rescue_node) {
            Type::Bot
        } else if let Some(stmts) = rescue_node.statements() {
            let mut body_scope = scope.fork_for_branch();
            if let Some((name, ty)) =
                self.extract_rescue_reference_binding(class_name, rescue_node, parse_result, scope)
            {
                body_scope.set(&name, ty);
            }
            let ty = self.infer_statements_return_type(
                class_name,
                &stmts,
                parse_result,
                &mut body_scope,
            );
            let rescue_returns = std::mem::take(&mut body_scope.return_types);
            scope.return_types.extend(rescue_returns);
            ty
        } else {
            Type::Nil
        };
        if let Some(subsequent) = rescue_node.subsequent() {
            let sub_type = self.infer_rescue_type(class_name, &subsequent, parse_result, scope);
            body_type.union_with(sub_type)
        } else {
            body_type
        }
    }

    pub(in crate::inference) fn process_rescue_scope(
        &mut self,
        class_name: &str,
        rescue_node: &ruby_prism::RescueNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let base_scope = scope.clone();
        let mut branch_scope = base_scope.fork_for_branch();
        let body_type = if self.rescue_clause_never_matches(class_name, rescue_node) {
            Type::Bot
        } else if let Some(statements) = rescue_node.statements() {
            if let Some((name, ty)) = self.extract_rescue_reference_binding(
                class_name,
                rescue_node,
                parse_result,
                &base_scope,
            ) {
                branch_scope.set(&name, ty);
            }
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut branch_scope,
            )
        } else {
            Type::Nil
        };
        if let Some(subsequent) = rescue_node.subsequent() {
            let mut subsequent_scope = base_scope.fork_for_branch();
            let subsequent_type = self.process_rescue_scope(
                class_name,
                &subsequent,
                parse_result,
                &mut subsequent_scope,
            );
            let body_exits = rescue_node
                .statements()
                .is_some_and(|statements| Self::statements_always_exit(&statements));
            let body_continues = !Self::type_never_returns(&body_type) && !body_exits;
            let subsequent_continues = !Self::type_never_returns(&subsequent_type)
                && !Self::rescue_clause_always_exits(&subsequent);
            *scope = self.merge_continuing_scope_branches(
                &base_scope,
                &branch_scope,
                body_continues,
                &subsequent_scope,
                subsequent_continues,
            );
            body_type.union_with(subsequent_type)
        } else {
            *scope = branch_scope;
            body_type
        }
    }

    /// Ruby checks rescue operands in order and raises `TypeError` at one that is not a class or
    /// module, so a clause whose first operand is a plain value never runs its body.
    fn rescue_clause_never_matches(
        &mut self,
        class_name: &str,
        rescue_node: &ruby_prism::RescueNode<'_>,
    ) -> bool {
        let Some(first) = rescue_node.exceptions().iter().next() else {
            return false;
        };
        if !matches!(
            first,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return false;
        }
        let path = String::from_utf8_lossy(first.location().as_slice()).to_string();
        matches!(
            self.resolve_constant_type_in_scope(&path, class_name),
            Type::Integer
                | Type::Float
                | Type::String
                | Type::Symbol
                | Type::True
                | Type::False
                | Type::Nil
                | Type::LiteralInteger(_)
                | Type::LiteralFloat(_)
                | Type::LiteralString(_)
                | Type::LiteralSymbol(_)
        )
    }

    pub(in crate::inference) fn collect_rescue_reference_bindings(
        &mut self,
        class_name: &str,
        rescue_node: &ruby_prism::RescueNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Vec<(String, Type)> {
        let mut bindings = Vec::new();
        if let Some(binding) =
            self.extract_rescue_reference_binding(class_name, rescue_node, parse_result, scope)
        {
            bindings.push(binding);
        }
        if let Some(subsequent) = rescue_node.subsequent() {
            bindings.extend(self.collect_rescue_reference_bindings(
                class_name,
                &subsequent,
                parse_result,
                scope,
            ));
        }
        bindings
    }

    fn extract_rescue_reference_binding(
        &mut self,
        class_name: &str,
        rescue_node: &ruby_prism::RescueNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(String, Type)> {
        let reference = rescue_node.reference()?;
        let var_name = match &reference {
            Node::LocalVariableTargetNode { .. } => {
                let target = reference.as_local_variable_target_node()?;
                String::from_utf8_lossy(target.name().as_slice()).to_string()
            }
            _ => return None,
        };
        let mut types: Vec<Type> = Vec::new();
        for exc in rescue_node.exceptions().iter() {
            types.extend(self.extract_rescue_exception_types(
                class_name,
                &exc,
                parse_result,
                scope,
            ));
        }
        let narrowed = if rescue_node.exceptions().is_empty() {
            scope
                .exception_entry
                .as_deref()
                .filter(|entry| !entry.has_unknown_exception)
                .and_then(|entry| entry.exception_type.clone())
                .unwrap_or_else(|| {
                    self.ensure_external_class("StandardError");
                    Self::class_name_to_type("StandardError")
                })
        } else if types.is_empty() {
            self.ensure_external_class("Exception");
            Self::class_name_to_type("Exception")
        } else if types.len() == 1 {
            types.into_iter().next().unwrap()
        } else {
            Type::from_type_vec_preserve_untyped(types)
        };
        Some((var_name, narrowed))
    }

    pub(in crate::inference) fn extract_rescue_exception_types(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Vec<Type> {
        match node {
            Node::ConstantReadNode { .. } => node
                .as_constant_read_node()
                .map(|constant| {
                    let name = String::from_utf8_lossy(constant.name().as_slice()).to_string();
                    self.ensure_external_class(&name);
                    Self::class_name_to_type(&name)
                })
                .into_iter()
                .collect(),
            Node::ConstantPathNode { .. } => {
                let name = self.resolve_constant_path(node, parse_result);
                self.ensure_external_class(&name);
                vec![Self::class_name_to_type(&name)]
            }
            Node::SplatNode { .. } => {
                let splat = node.as_splat_node().expect("must be SplatNode");
                let Some(expression) = splat.expression() else {
                    return Vec::new();
                };
                let expression_type =
                    self.infer_node_type(class_name, &expression, parse_result, scope);
                let mut types = Vec::new();
                Self::collect_exception_types_from_value_type(&expression_type, &mut types);
                types
            }
            _ => Vec::new(),
        }
    }

    fn collect_exception_types_from_value_type(ty: &Type, out: &mut Vec<Type>) {
        match ty {
            Type::Singleton(name) => out.push(Self::class_name_to_type(name)),
            Type::Class(name) => out.push(Type::Class(*name)),
            Type::Union(parts) | Type::Tuple(parts) => {
                for part in parts {
                    Self::collect_exception_types_from_value_type(part, out);
                }
            }
            Type::Array(Some(inner)) => {
                Self::collect_exception_types_from_value_type(inner, out);
            }
            _ => {}
        }
    }
}
