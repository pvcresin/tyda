//! Loops (`while`, `until`, `for`) and their scopes.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_loop_type(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        statements: Option<ruby_prism::StatementsNode<'_>>,
        is_begin_modifier: bool,
        is_until: bool,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let predicate_type = self.infer_node_type(class_name, predicate, parse_result, scope);
        let mut loop_scope = scope.clone();
        loop_scope.loop_depth += 1;
        loop_scope.clear_self_facts();
        loop_scope.enter_jump_target();
        let body_exits = statements.as_ref().is_some_and(|stmts| {
            self.process_statements_for_returns(class_name, stmts, parse_result, &mut loop_scope)
        });
        let finishes = self.while_loop_finishes_by_predicate(
            class_name,
            predicate,
            statements.as_ref(),
            &predicate_type,
            is_begin_modifier,
            is_until,
            body_exits,
            parse_result,
            &loop_scope,
        );
        Self::while_loop_value(&loop_scope, finishes, body_exits)
    }

    /// An endless loop whose body completes keeps the value `nil`; statement reachability still
    /// treats it as never finishing.
    fn while_loop_value(loop_scope: &Scope, finishes: bool, body_exits: bool) -> Type {
        let yields_nil = finishes || (!body_exits && loop_scope.break_types.is_empty());
        Self::loop_result_type(loop_scope, yields_nil.then_some(Type::Nil))
    }

    /// Whether a `while`/`until` can leave other than through a recorded `break`.
    /// Only literal predicates prove a loop stays: an inferred predicate type describes the
    /// entry state, and the body may change it.
    #[allow(clippy::too_many_arguments)]
    fn while_loop_finishes_by_predicate(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        statements: Option<&ruby_prism::StatementsNode<'_>>,
        predicate_type: &Type,
        is_begin_modifier: bool,
        is_until: bool,
        body_exits: bool,
        parse_result: &ParseResult<'_>,
        loop_scope: &Scope,
    ) -> bool {
        let reaches_predicate_again = !body_exits || !loop_scope.next_types.is_empty();
        let stays_in_loop = Self::syntactic_node_truthiness(predicate) == Some(!is_until);
        let proven_by_syntax = stays_in_loop || (is_begin_modifier && !reaches_predicate_again);
        let entered_by_type = Self::node_truthiness(predicate_type) == Some(!is_until);
        let proven_by_break =
            entered_by_type && !reaches_predicate_again && !loop_scope.break_types.is_empty();
        if !proven_by_syntax && !proven_by_break {
            return true;
        }
        let query = LoopExitQuery {
            recorded_breaks: !loop_scope.break_types.is_empty(),
            nexts_leave: !stays_in_loop,
        };
        statements.is_some_and(|stmts| {
            self.statements_may_leave_loop(class_name, stmts, parse_result, loop_scope, query)
        })
    }

    /// Whether the body holds a `break` or `next` the recorded types do not account for: one in
    /// an expression is never recorded, and one in a branch pruned by an inferred predicate type
    /// may still run. Only branches ruled out by literal conditions are skipped.
    fn statements_may_leave_loop(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        query: LoopExitQuery,
    ) -> bool {
        for statement in statements.body().iter() {
            if self.node_may_leave_loop(class_name, &statement, parse_result, scope, query) {
                return true;
            }
            if self.node_exits_by_literal_flow(class_name, &statement, parse_result, scope) {
                return false;
            }
        }
        false
    }

    fn node_may_leave_loop(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        query: LoopExitQuery,
    ) -> bool {
        macro_rules! in_statements {
            ($statements:expr) => {
                $statements.is_some_and(|statements| {
                    self.statements_may_leave_loop(
                        class_name,
                        &statements,
                        parse_result,
                        scope,
                        query,
                    )
                })
            };
        }
        match node {
            Node::StatementsNode { .. } => {
                in_statements!(node.as_statements_node())
            }
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|parentheses| parentheses.body())
                .is_some_and(|body| {
                    self.node_may_leave_loop(class_name, &body, parse_result, scope, query)
                }),
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                let truthiness = self.literal_condition_truthiness(&if_node.predicate());
                query.finds(&if_node.predicate())
                    || (truthiness != Some(false) && in_statements!(if_node.statements()))
                    || (truthiness != Some(true)
                        && if_node.subsequent().is_some_and(|subsequent| {
                            self.node_may_leave_loop(
                                class_name,
                                &subsequent,
                                parse_result,
                                scope,
                                query,
                            )
                        }))
            }
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                let truthiness = self.literal_condition_truthiness(&unless_node.predicate());
                query.finds(&unless_node.predicate())
                    || (truthiness != Some(true) && in_statements!(unless_node.statements()))
                    || (truthiness != Some(false)
                        && in_statements!(
                            unless_node
                                .else_clause()
                                .and_then(|else_clause| else_clause.statements())
                        ))
            }
            Node::ElseNode { .. } => {
                in_statements!(
                    node.as_else_node()
                        .and_then(|else_node| else_node.statements())
                )
            }
            Node::CaseNode { .. } => {
                let case_node = node.as_case_node().expect("must be CaseNode");
                let predicate = case_node.predicate();
                if predicate.as_ref().is_some_and(|node| query.finds(node)) {
                    return true;
                }
                let subject_type = predicate
                    .as_ref()
                    .and_then(Self::literal_singleton_type_from_node);
                let is_literal_case = predicate.is_none() || subject_type.is_some();
                for condition in case_node.conditions().iter() {
                    let Some(when_node) = condition.as_when_node() else {
                        return true;
                    };
                    if when_node.conditions().iter().any(|c| query.finds(&c)) {
                        return true;
                    }
                    let matched = if is_literal_case {
                        self.literal_when_result(
                            class_name,
                            predicate.is_some(),
                            subject_type.as_ref(),
                            &when_node,
                            parse_result,
                            scope,
                        )
                    } else {
                        None
                    };
                    if matched != Some(false) && in_statements!(when_node.statements()) {
                        return true;
                    }
                    if matched == Some(true) {
                        return false;
                    }
                }
                in_statements!(
                    case_node
                        .else_clause()
                        .and_then(|else_clause| else_clause.statements())
                )
            }
            Node::BeginNode { .. } => {
                let begin_node = node.as_begin_node().expect("must be BeginNode");
                let mut rescue_clause = begin_node.rescue_clause();
                while let Some(rescue) = rescue_clause {
                    if in_statements!(rescue.statements()) {
                        return true;
                    }
                    rescue_clause = rescue.subsequent();
                }
                in_statements!(begin_node.statements())
                    || in_statements!(
                        begin_node
                            .else_clause()
                            .and_then(|else_clause| else_clause.statements())
                    )
                    || in_statements!(
                        begin_node
                            .ensure_clause()
                            .and_then(|ensure_clause| ensure_clause.statements())
                    )
            }
            Node::AndNode { .. } => {
                let and_node = node.as_and_node().expect("must be AndNode");
                query.finds(&and_node.left())
                    || (Self::syntactic_node_truthiness(&and_node.left()) != Some(false)
                        && self.node_may_leave_loop(
                            class_name,
                            &and_node.right(),
                            parse_result,
                            scope,
                            query,
                        ))
            }
            Node::OrNode { .. } => {
                let or_node = node.as_or_node().expect("must be OrNode");
                query.finds(&or_node.left())
                    || (Self::syntactic_node_truthiness(&or_node.left()) != Some(true)
                        && self.node_may_leave_loop(
                            class_name,
                            &or_node.right(),
                            parse_result,
                            scope,
                            query,
                        ))
            }
            Node::BreakNode { .. } => {
                !query.recorded_breaks
                    || node
                        .as_break_node()
                        .and_then(|break_node| break_node.arguments())
                        .is_some_and(|arguments| {
                            arguments.arguments().iter().any(|a| query.finds(&a))
                        })
            }
            Node::NextNode { .. } => {
                query.nexts_leave
                    || node
                        .as_next_node()
                        .and_then(|next_node| next_node.arguments())
                        .is_some_and(|arguments| {
                            arguments.arguments().iter().any(|a| query.finds(&a))
                        })
            }
            _ => query.finds(node),
        }
    }

    /// `normal` is the value of a loop that finishes without `break`, if it can.
    fn loop_result_type(loop_scope: &Scope, normal: Option<Type>) -> Type {
        let mut types = loop_scope.break_types.clone();
        types.extend(normal);
        match types.len() {
            0 => Type::Bot,
            _ => Type::from_type_vec_preserve_untyped(types),
        }
    }

    pub(in crate::inference) fn infer_for_type(
        &mut self,
        class_name: &str,
        for_node: &ruby_prism::ForNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let collection_type =
            self.infer_node_type(class_name, &for_node.collection(), parse_result, scope);
        let resolved_collection_type =
            self.resolve_receiver_method_refs_for_destructuring(&collection_type);
        let source_each = self.source_defined_each_info(class_name, &resolved_collection_type);
        let cardinality = source_each
            .as_ref()
            .map(|(cardinality, _)| *cardinality)
            .unwrap_or_else(|| Self::collection_iteration_cardinality(&resolved_collection_type));
        if matches!(cardinality, IterationCardinality::Never) {
            return collection_type;
        }

        let mut loop_scope = scope.clone();
        loop_scope.loop_depth += 1;
        loop_scope.clear_self_facts();
        loop_scope.enter_jump_target();
        let index_type = source_each
            .map(|(_, target_type)| target_type)
            .unwrap_or_else(|| Self::for_iteration_target_type(&resolved_collection_type));
        self.assign_multi_target(
            class_name,
            &for_node.index(),
            index_type,
            parse_result,
            &mut loop_scope,
        );

        let body_exits = for_node.statements().is_some_and(|statements| {
            self.process_statements_for_returns(
                class_name,
                &statements,
                parse_result,
                &mut loop_scope,
            )
        });
        let finishes = self.for_loop_finishes_by_iteration(
            class_name,
            for_node,
            cardinality,
            body_exits,
            parse_result,
            &loop_scope,
        );
        Self::loop_result_type(&loop_scope, finishes.then_some(collection_type))
    }

    fn for_loop_finishes_by_iteration(
        &mut self,
        class_name: &str,
        for_node: &ruby_prism::ForNode<'_>,
        cardinality: IterationCardinality,
        body_exits: bool,
        parse_result: &ParseResult<'_>,
        loop_scope: &Scope,
    ) -> bool {
        if !matches!(cardinality, IterationCardinality::AtLeastOnce)
            || !body_exits
            || !loop_scope.next_types.is_empty()
        {
            return true;
        }
        let query = LoopExitQuery {
            recorded_breaks: !loop_scope.break_types.is_empty(),
            nexts_leave: true,
        };
        for_node.statements().is_some_and(|statements| {
            self.statements_may_leave_loop(class_name, &statements, parse_result, loop_scope, query)
        })
    }

    fn loop_predicate_local_assignment<'pr>(
        predicate: &Node<'pr>,
    ) -> Option<ruby_prism::LocalVariableWriteNode<'pr>> {
        if let Node::ParenthesesNode { .. } = predicate {
            let body = predicate.as_parentheses_node()?.body()?;
            return Self::loop_predicate_local_assignment(&body);
        }
        if let Node::StatementsNode { .. } = predicate {
            let mut statements = predicate.as_statements_node()?.body().iter();
            let expression = statements.next()?;
            if statements.next().is_some() {
                return None;
            }
            return Self::loop_predicate_local_assignment(&expression);
        }
        predicate.as_local_variable_write_node()
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn process_loop_scope(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        statements: Option<ruby_prism::StatementsNode<'_>>,
        is_begin_modifier: bool,
        is_until: bool,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> (Type, bool) {
        let predicate_type = self.infer_node_type(class_name, predicate, parse_result, scope);
        let Some(stmts) = statements else {
            let endless = Self::syntactic_node_truthiness(predicate) == Some(!is_until);
            if !endless {
                self.apply_loop_predicate_residual(
                    class_name,
                    predicate,
                    parse_result,
                    scope,
                    is_until,
                );
            }
            return (Type::Nil, endless);
        };

        let body_reachable = is_begin_modifier
            || match Self::node_truthiness(&predicate_type) {
                Some(false) => is_until,
                Some(true) => !is_until,
                None => true,
            };
        if !body_reachable {
            self.apply_loop_predicate_residual(
                class_name,
                predicate,
                parse_result,
                scope,
                is_until,
            );
            return (Type::Nil, false);
        }

        let mut loop_scope = scope.clone();
        loop_scope.loop_depth += 1;
        loop_scope.clear_self_facts();
        loop_scope.enter_jump_target();
        if let Some(entry) = self.narrowed_loop_body_entry(
            class_name,
            predicate,
            Some(&predicate_type),
            is_begin_modifier,
            is_until,
            parse_result,
            &loop_scope,
        ) {
            loop_scope = entry;
        }
        if let Some(loop_entry_scopes) = self.active_loop_entry_scopes.as_mut() {
            loop_entry_scopes.insert(predicate.location().start_offset(), loop_scope.clone());
        }
        const LOOP_FIXPOINT_LIMIT: usize = 4;
        let mut body_exits = false;
        for iteration in 0..LOOP_FIXPOINT_LIMIT {
            let mut body_scope = loop_scope.clone();
            body_exits = self.process_statements_for_returns(
                class_name,
                &stmts,
                parse_result,
                &mut body_scope,
            );
            body_scope.join_next_locals();
            let merged = self.merge_loop_scope_locals(&loop_scope, &body_scope);
            // The next pass enters the body through the predicate again.
            let entry = self.narrowed_loop_body_entry(
                class_name,
                predicate,
                None,
                is_begin_modifier,
                is_until,
                parse_result,
                &merged,
            );
            if Self::loop_locals_stable(&loop_scope, entry.as_ref().unwrap_or(&merged)) {
                // The body value of a local that nests its value at the loop head grows again
                // after the loop; widen it as the fixpoint did.
                let mut widened = Vec::new();
                loop_scope
                    .locals
                    .diff(&body_scope.locals, |name, head, body| {
                        if let (Some(head), Some(body)) = (head, body)
                            && let Some(ty) = Self::widen_self_nesting(body, head)
                        {
                            widened.push((name.to_string(), ty));
                        }
                    });
                for (name, ty) in widened {
                    body_scope.set(&name, ty);
                }
                loop_scope = body_scope;
                loop_scope.return_types = merged.return_types;
                loop_scope.next_types = merged.next_types;
                loop_scope.break_types = merged.break_types;
                loop_scope.regexp_match_captures = merged.regexp_match_captures;
                loop_scope.regexp_required_captures = merged.regexp_required_captures;
                break;
            }
            if iteration + 1 == LOOP_FIXPOINT_LIMIT {
                crate::guard_stats::hit(crate::guard_stats::Guard::LoopFixpoint);
            }
            loop_scope = match entry {
                Some(entry) if iteration + 1 < LOOP_FIXPOINT_LIMIT => entry,
                _ => merged,
            };
        }

        let finishes = self.while_loop_finishes_by_predicate(
            class_name,
            predicate,
            Some(&stmts),
            &predicate_type,
            is_begin_modifier,
            is_until,
            body_exits,
            parse_result,
            &loop_scope,
        );
        let loop_value = Self::while_loop_value(&loop_scope, finishes, body_exits);
        let never_completes = !finishes && loop_scope.break_types.is_empty();

        let stops_after_first_body = if is_until {
            matches!(Self::node_truthiness(&predicate_type), Some(true))
        } else {
            matches!(Self::node_truthiness(&predicate_type), Some(false))
        };
        let outer_jumps = scope.take_jump_targets();
        if is_begin_modifier && stops_after_first_body {
            *scope = loop_scope;
            scope.leave_jump_target(outer_jumps);
            return (loop_value, never_completes);
        }

        *scope = self.merge_loop_scope_locals(scope, &loop_scope);
        scope.leave_jump_target(outer_jumps);
        if loop_scope.break_types.is_empty() {
            self.apply_loop_predicate_residual(
                class_name,
                predicate,
                parse_result,
                scope,
                is_until,
            );
        }
        (loop_value, never_completes)
    }

    /// The scope the loop body starts with after its predicate passed, or `None` when the
    /// predicate narrows nothing. `predicate_type` is the predicate's type in `entry`, if known.
    #[allow(clippy::too_many_arguments)]
    fn narrowed_loop_body_entry(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        predicate_type: Option<&Type>,
        is_begin_modifier: bool,
        is_until: bool,
        parse_result: &ParseResult<'_>,
        entry: &Scope,
    ) -> Option<Scope> {
        let pattern_capture = !is_begin_modifier && Self::condition_has_pattern_capture(predicate);
        let parenthesized_assignment = if !is_begin_modifier
            && !is_until
            && let Node::ParenthesesNode { .. } = predicate
        {
            Self::loop_predicate_local_assignment(predicate)
        } else {
            None
        };
        if !pattern_capture
            && parenthesized_assignment.is_none()
            && !matches!(
                predicate,
                Node::LocalVariableWriteNode { .. } | Node::LocalVariableReadNode { .. }
            )
        {
            return None;
        }
        let mut scope = entry.clone();
        if pattern_capture {
            let body_outcome = if is_until {
                ConditionOutcome::Falsy
            } else {
                ConditionOutcome::Truthy
            };
            self.apply_condition_effects(
                class_name,
                predicate,
                body_outcome,
                parse_result,
                &mut scope,
            );
        }
        if let Some(write) = parenthesized_assignment {
            let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
            let predicate_value = match predicate_type {
                Some(predicate_type) => predicate_type.clone(),
                None => self.infer_node_type(class_name, predicate, parse_result, &scope),
            };
            let body_value = Type::project_truthy(&predicate_value).unwrap_or(predicate_value);
            scope.set(&name, body_value);
        } else if !is_until && let Node::LocalVariableWriteNode { .. } = predicate {
            let write = predicate
                .as_local_variable_write_node()
                .expect("must be LocalVariableWriteNode");
            let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
            let value_type = self.infer_node_type(class_name, &write.value(), parse_result, &scope);
            let truthy = Type::project_truthy(&value_type).unwrap_or(value_type);
            scope.set(&name, truthy);
        } else if !is_until && let Node::LocalVariableReadNode { .. } = predicate {
            let read = predicate
                .as_local_variable_read_node()
                .expect("must be LocalVariableReadNode");
            let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
            if let Some(value_type) = scope.get(&name).and_then(Type::project_truthy) {
                scope.set(&name, value_type);
            }
        } else if is_until && let Node::LocalVariableReadNode { .. } = predicate {
            let read = predicate
                .as_local_variable_read_node()
                .expect("must be LocalVariableReadNode");
            let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
            if let Some(value_type) = scope.get(&name).and_then(Type::project_falsy) {
                scope.set(&name, value_type);
            }
        } else if is_until && let Node::LocalVariableWriteNode { .. } = predicate {
            let write = predicate
                .as_local_variable_write_node()
                .expect("must be LocalVariableWriteNode");
            let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
            let value_type = self.infer_node_type(class_name, &write.value(), parse_result, &scope);
            let falsy = Type::project_falsy(&value_type).unwrap_or(value_type);
            scope.set(&name, falsy);
        }
        Some(scope)
    }

    fn apply_loop_predicate_residual(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
        is_until: bool,
    ) {
        let Some(narrowing) = self.extract_condition_narrowing(
            class_name,
            predicate,
            parse_result,
            scope,
            self.supports_pattern_matching(),
        ) else {
            return;
        };
        let residual = if is_until {
            narrowing.then_ty
        } else {
            narrowing.else_ty
        };
        if let Some(ty) = residual {
            scope.narrow_subject(&narrowing.subject, ty);
        }
    }

    pub(in crate::inference) fn process_for_scope(
        &mut self,
        class_name: &str,
        for_node: &ruby_prism::ForNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let collection_type =
            self.infer_node_type(class_name, &for_node.collection(), parse_result, scope);
        let resolved_collection_type =
            self.resolve_receiver_method_refs_for_destructuring(&collection_type);
        let source_each = self.source_defined_each_info(class_name, &resolved_collection_type);
        let cardinality = source_each
            .as_ref()
            .map(|(cardinality, _)| *cardinality)
            .unwrap_or_else(|| Self::collection_iteration_cardinality(&resolved_collection_type));

        if matches!(cardinality, IterationCardinality::Never) {
            self.assign_multi_target(
                class_name,
                &for_node.index(),
                Type::Nil,
                parse_result,
                scope,
            );
            return collection_type;
        }

        let mut loop_scope = scope.clone();
        loop_scope.loop_depth += 1;
        loop_scope.clear_self_facts();
        loop_scope.enter_jump_target();
        let index_type = source_each
            .map(|(_, target_type)| target_type)
            .unwrap_or_else(|| Self::for_iteration_target_type(&resolved_collection_type));
        self.assign_multi_target(
            class_name,
            &for_node.index(),
            index_type,
            parse_result,
            &mut loop_scope,
        );
        let body_exits = for_node.statements().is_some_and(|statements| {
            self.process_statements_for_returns(
                class_name,
                &statements,
                parse_result,
                &mut loop_scope,
            )
        });
        loop_scope.join_next_locals();
        let finishes = self.for_loop_finishes_by_iteration(
            class_name,
            for_node,
            cardinality,
            body_exits,
            parse_result,
            &loop_scope,
        );
        let for_value = Self::loop_result_type(&loop_scope, finishes.then_some(collection_type));

        let outer_jumps = scope.take_jump_targets();
        *scope = self.merge_loop_scope_locals(scope, &loop_scope);
        if matches!(cardinality, IterationCardinality::AtLeastOnce) {
            self.overwrite_definite_target_locals(&for_node.index(), &loop_scope, scope);
        }
        scope.leave_jump_target(outer_jumps);
        for_value
    }

    fn collection_iteration_cardinality(ty: &Type) -> IterationCardinality {
        match ty {
            Type::Tuple(elems) => {
                if elems.is_empty() {
                    IterationCardinality::Never
                } else {
                    IterationCardinality::AtLeastOnce
                }
            }
            Type::Record(fields) => {
                if fields.is_empty() {
                    IterationCardinality::Never
                } else {
                    IterationCardinality::AtLeastOnce
                }
            }
            Type::Union(parts) => {
                let mut saw_never = false;
                let mut saw_maybe = false;
                let mut saw_at_least_once = false;
                for part in parts {
                    match Self::collection_iteration_cardinality(part) {
                        IterationCardinality::Never => saw_never = true,
                        IterationCardinality::Maybe => saw_maybe = true,
                        IterationCardinality::AtLeastOnce => saw_at_least_once = true,
                    }
                }
                match (saw_never, saw_maybe, saw_at_least_once) {
                    (true, false, false) => IterationCardinality::Never,
                    (false, false, true) => IterationCardinality::AtLeastOnce,
                    _ => IterationCardinality::Maybe,
                }
            }
            _ => IterationCardinality::Maybe,
        }
    }

    fn for_iteration_target_type(collection_type: &Type) -> Type {
        match collection_type {
            Type::Union(parts) => {
                let iter_types: Vec<Type> = parts
                    .iter()
                    .filter(|part| {
                        !matches!(
                            Self::collection_iteration_cardinality(part),
                            IterationCardinality::Never
                        )
                    })
                    .map(Self::for_iteration_target_type)
                    .collect();
                if iter_types.is_empty() {
                    Type::Nil
                } else {
                    Self::union_preserving_array_variants(iter_types)
                }
            }
            Type::Hash(_, _) | Type::Record(_) => {
                let (key_type, value_type) = Self::exact_key_value_types_of(collection_type);
                Type::Tuple(vec![key_type, value_type])
            }
            _ => Self::extract_type_args(collection_type)
                .into_iter()
                .next()
                .unwrap_or(Type::Untyped),
        }
    }

    fn source_defined_each_info(
        &self,
        class_name: &str,
        collection_type: &Type,
    ) -> Option<(IterationCardinality, Type)> {
        let receiver_class = self.type_to_class_name(collection_type)?;
        let receiver_class = self
            .registry
            .resolve_class_name_for_type_name(&receiver_class, class_name)
            .unwrap_or(receiver_class);
        let (owner, is_singleton) = self
            .registry
            .resolve_method_call_owners(&receiver_class, "each", false)
            .into_iter()
            .next()?;
        let method = self
            .registry
            .lookup_method_def(&owner, "each", is_singleton)?;
        if method.origin.is_rbs_file_source() || method.origin.is_synthetic_dsl() {
            return None;
        }
        let meta = self
            .registry
            .lookup_method_block_meta(&owner, "each", is_singleton)?;
        let can_yield =
            meta.yields || !meta.yield_param_types.is_empty() || meta.forwarded_block.is_some();
        let cardinality = if meta.yields_at_least_once {
            IterationCardinality::AtLeastOnce
        } else if can_yield {
            IterationCardinality::Maybe
        } else {
            IterationCardinality::Never
        };
        let target_type = if meta.forwarded_block.is_some() && meta.yield_param_types.is_empty() {
            Type::Untyped
        } else {
            match meta.yield_param_types.as_slice() {
                [] => Type::Nil,
                [single] => single.clone(),
                params => Type::Tuple(params.to_vec()),
            }
        };
        Some((cardinality, target_type))
    }

    /// `loop_scope` continues from `base`, so its collected outputs already hold the ones of
    /// `base`.
    fn merge_loop_scope_locals(&self, base: &Scope, loop_scope: &Scope) -> Scope {
        // Only the locals the body changed need a join; the rest stay shared with `base`.
        let mut locals = base.locals.clone();
        base.locals
            .diff(&loop_scope.locals, |name, base_ty, loop_ty| {
                match (base_ty, loop_ty) {
                    (Some(lhs), Some(rhs)) => {
                        let rhs = Self::widen_self_nesting(rhs, lhs).unwrap_or_else(|| rhs.clone());
                        locals.insert(name, Self::widen_loop_local_type(lhs.clone(), rhs))
                    }
                    (None, Some(rhs)) => locals.insert(name, rhs.clone().union_with(Type::Nil)),
                    (_, None) => {}
                }
            });
        let mut definitions = base.definitions.clone();
        base.definitions
            .diff(&loop_scope.definitions, |name, base_def, _| {
                if base_def.is_some() {
                    definitions.remove(name);
                }
            });

        let mut merged = Scope {
            locals,
            aliases: Arc::new(HashMap::new()),
            definitions,
            return_types: loop_scope.return_types.clone(),
            next_types: loop_scope.next_types.clone(),
            break_types: loop_scope.break_types.clone(),
            method_name: base.method_name.clone(),
            singleton_dispatch: base.singleton_dispatch,
            class_body_self: base.class_body_self,
            in_block: base.in_block,
            method_context_singleton_dispatch: base.method_context_singleton_dispatch,
            yield_param_types: base.yield_param_types.clone(),
            current_block_param_name: base.current_block_param_name.clone(),
            forwarded_block: base.forwarded_block.clone(),
            forwarding_rest: base.forwarding_rest.clone(),
            forwarding_kw: base.forwarding_kw.clone(),
            exception_entry: Self::merge_exception_entries(
                base.exception_entry.as_deref(),
                loop_scope.exception_entry.as_deref(),
                None,
            ),
            next_locals: union_jump_locals(
                base.next_locals.as_ref(),
                loop_scope.next_locals.as_ref(),
                base.jump_entry_locals.as_ref(),
            ),
            break_locals: union_jump_locals(
                base.break_locals.as_ref(),
                loop_scope.break_locals.as_ref(),
                base.jump_entry_locals.as_ref(),
            ),
            jump_entry_locals: base.jump_entry_locals.clone(),
            enumerator_yielder_names: base.enumerator_yielder_names.clone(),
            enumerator_yielded_types: loop_scope.enumerator_yielded_types.clone(),
            loop_depth: base.loop_depth,
            self_override: Self::merge_loop_self_override(base, loop_scope),
            self_facts: Arc::default(),
            array_first_facts: Arc::default(),
            hash_key_facts: base.hash_key_facts.clone(),
            array_element_facts: base.array_element_facts.clone(),
            exclusive_receiver_facts: base.exclusive_receiver_facts.clone(),
            runtime_facts: base.runtime_facts.clone(),
            respond_to_guards: Arc::default(),
            initialized_record_keys: base.initialized_record_keys.clone(),
            callback_mutated_record_locals: Arc::new(
                base.callback_mutated_record_locals
                    .union(&loop_scope.callback_mutated_record_locals)
                    .cloned()
                    .collect(),
            ),
            local_singleton_methods: base.local_singleton_methods.clone(),
            active_refinements: base.active_refinements.clone(),
            dsl_bindings: base.dsl_bindings.clone(),
            rspec_context: base.rspec_context,
            regexp_match_captures: base.regexp_match_captures || loop_scope.regexp_match_captures,
            regexp_required_captures: base.regexp_required_captures
                & loop_scope.regexp_required_captures,
            exclusive_local_alts: None,
        };

        merged.enumerator_yielder_names = base.enumerator_yielder_names.clone();
        merged.runtime_facts =
            merge_identical_scope_maps(&base.runtime_facts, &loop_scope.runtime_facts);
        if !base.respond_to_guards.is_empty() || !loop_scope.respond_to_guards.is_empty() {
            merged.respond_to_guards =
                merge_identical_scope_maps(&base.respond_to_guards, &loop_scope.respond_to_guards);
        }
        merged.local_singleton_methods = merge_identical_scope_maps(
            &base.local_singleton_methods,
            &loop_scope.local_singleton_methods,
        );
        merged.dsl_bindings =
            merge_identical_scope_maps(&base.dsl_bindings, &loop_scope.dsl_bindings);
        let mut callback_mutated_record_locals =
            base.callback_mutated_record_locals.as_ref().clone();
        callback_mutated_record_locals
            .extend(loop_scope.callback_mutated_record_locals.iter().cloned());
        merged.callback_mutated_record_locals = Arc::new(callback_mutated_record_locals);
        merged
    }

    /// A loop local whose new value nests its whole value from before the pass, such as
    /// `r = [r, *items]`, grows on every pass. Its limit is a recursive type, which RBS cannot
    /// write, so the nested previous value becomes `untyped` and the loop reaches a fixpoint.
    /// Returns `None` when nothing is nested. A previous value without parts, such as `nil`,
    /// is skipped: it is too common to tell a nested copy from an unrelated value.
    fn widen_self_nesting(ty: &Type, previous: &Type) -> Option<Type> {
        fn has_parts(ty: &Type) -> bool {
            match ty {
                Type::Union(members) => members.iter().any(has_parts),
                Type::Array(Some(_))
                | Type::Hash(..)
                | Type::Record(_)
                | Type::Tuple(_)
                | Type::SplatRef(_)
                | Type::Generic { .. } => true,
                _ => false,
            }
        }
        fn replace(ty: &Type, previous: &Type, nested: bool, found: &mut bool) -> Type {
            if nested && ty == previous {
                *found = true;
                return Type::Untyped;
            }
            match ty {
                Type::Union(members) => Type::from_type_vec_preserve_untyped(
                    members
                        .iter()
                        .map(|member| replace(member, previous, nested, found))
                        .collect(),
                ),
                Type::Array(Some(inner)) => {
                    Type::Array(Some(Box::new(replace(inner, previous, true, found))))
                }
                Type::SplatRef(inner) => {
                    Type::SplatRef(Box::new(replace(inner, previous, true, found)))
                }
                _ => ty.map_children(|part| replace(part, previous, true, found)),
            }
        }
        if !has_parts(previous) {
            return None;
        }
        let mut found = false;
        let widened = replace(ty, previous, false, &mut found);
        found.then_some(widened)
    }

    fn widen_loop_local_type(lhs: Type, rhs: Type) -> Type {
        match (&lhs, &rhs) {
            (Type::LiteralInteger(_), Type::LiteralInteger(_))
            | (Type::LiteralInteger(_), Type::Integer)
            | (Type::Integer, Type::LiteralInteger(_))
            | (Type::Integer, Type::Integer) => Type::Integer,
            (Type::LiteralFloat(_), Type::LiteralFloat(_))
            | (Type::LiteralFloat(_), Type::Float)
            | (Type::Float, Type::LiteralFloat(_))
            | (Type::Float, Type::Float) => Type::Float,
            (Type::LiteralString(_), Type::LiteralString(_))
            | (Type::LiteralString(_), Type::String)
            | (Type::String, Type::LiteralString(_))
            | (Type::String, Type::String) => Type::String,
            (Type::LiteralSymbol(_), Type::LiteralSymbol(_))
            | (Type::LiteralSymbol(_), Type::Symbol)
            | (Type::Symbol, Type::LiteralSymbol(_))
            | (Type::Symbol, Type::Symbol) => Type::Symbol,
            (Type::Tuple(left), Type::Tuple(right)) => Self::widen_loop_tuple(left, right),
            (Type::Tuple(elems), Type::Array(inner)) | (Type::Array(inner), Type::Tuple(elems)) => {
                let mut parts = elems.clone();
                if let Some(inner) = inner {
                    parts.push(*inner.clone());
                }
                Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(parts))))
            }
            _ if Self::is_numeric_loop_type(&lhs) && Self::is_numeric_loop_type(&rhs) => {
                let rhs = Self::drop_unseeded_loop_numerics(rhs, &lhs);
                Type::from_type_vec_preserve_untyped(vec![lhs, rhs])
            }
            _ => Type::from_type_vec_preserve_untyped(vec![lhs, rhs]),
        }
    }

    pub(in crate::inference) fn is_numeric_loop_type(ty: &Type) -> bool {
        match ty {
            Type::Integer | Type::Float | Type::LiteralInteger(_) | Type::LiteralFloat(_) => true,
            Type::Class(name) => {
                matches!(name.as_str(), "Complex" | "Rational" | "Numeric")
            }
            Type::Union(parts) => !parts.is_empty() && parts.iter().all(Self::is_numeric_loop_type),
            _ => false,
        }
    }

    fn drop_unseeded_loop_numerics(ty: Type, seed: &Type) -> Type {
        let keep_complex = Self::union_contains_class(seed, "Complex");
        let keep_rational = Self::union_contains_class(seed, "Rational");
        match ty {
            Type::Class(name) if name.as_str() == "Complex" && !keep_complex => Type::Bot,
            Type::Class(name) if name.as_str() == "Rational" && !keep_rational => Type::Bot,
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| Self::drop_unseeded_loop_numerics(part, seed))
                    .filter(|part| *part != Type::Bot)
                    .collect(),
            ),
            other => other,
        }
    }

    fn union_contains_class(ty: &Type, class_name: &str) -> bool {
        match ty {
            Type::Class(name) => name.as_str() == class_name,
            Type::Union(parts) => parts
                .iter()
                .any(|part| Self::union_contains_class(part, class_name)),
            _ => false,
        }
    }

    fn widen_loop_tuple(left: &[Type], right: &[Type]) -> Type {
        let mut elems = Vec::with_capacity(left.len() + right.len());
        elems.extend(left.iter().cloned());
        elems.extend(right.iter().cloned());
        Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(elems))))
    }

    fn loop_locals_stable(before: &Scope, after: &Scope) -> bool {
        before.locals.same_entries(&after.locals)
    }

    fn merge_loop_self_override(base: &Scope, loop_scope: &Scope) -> Option<Type> {
        let loop_ty = loop_scope
            .self_override
            .clone()
            .or_else(|| base.self_override.clone());
        match (base.self_override.clone(), loop_ty) {
            (Some(left), Some(right)) if left == right => Some(left),
            (Some(left), Some(right)) => {
                Some(Type::from_type_vec_preserve_untyped(vec![left, right]))
            }
            (None, Some(_)) => None,
            (some, None) => some,
        }
    }
}
