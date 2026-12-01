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
}
