//! Control flow expressions (`if`, `unless`, `case`, `case`/`in`, `&&`, `||`, `begin`). Each node has a variant for a read-only scope and one that updates the scope.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_if_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let if_node = node.as_if_node().expect("must be IfNode");

        let predicate_type =
            self.infer_node_type(class_name, &if_node.predicate(), parse_result, scope);
        let truthiness = self.branch_truthiness(
            class_name,
            &if_node.predicate(),
            &predicate_type,
            parse_result,
            scope,
        );
        let assignment_projection = self.extract_and_assignment_projection(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
        );
        let truthiness = assignment_projection
            .as_ref()
            .map_or(truthiness, |projection| projection.truthiness);

        let narrowing = self.extract_if_node_narrowing(
            class_name,
            &if_node,
            parse_result,
            scope,
            self.supports_pattern_matching(),
        );
        let respond_to_guard = self.extract_positive_respond_to_guard(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
        );

        let then_type = if truthiness == Some(false) {
            Type::Bot
        } else if let Some(statements) = if_node.statements() {
            let mut then_scope = scope.fork_for_branch();
            self.apply_condition_effects(
                class_name,
                &if_node.predicate(),
                ConditionOutcome::Truthy,
                parse_result,
                &mut then_scope,
            );
            if let Some(n) = &narrowing
                && let Some(ty) = &n.then_ty
            {
                then_scope.narrow_subject(&n.subject, ty.clone());
            }
            self.apply_compound_branch_narrowings(
                class_name,
                &if_node.predicate(),
                parse_result,
                scope,
                &mut then_scope,
                true,
            );
            self.bind_match_write_captures(
                class_name,
                &if_node.predicate(),
                parse_result,
                &mut then_scope,
            );
            if let Some(projection) = &assignment_projection {
                then_scope.set(&projection.local_name, projection.then_ty.clone());
            }
            if let Some((name, methods)) = &respond_to_guard {
                then_scope.add_respond_to_guard(name, methods.clone());
            }
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut then_scope,
            )
        } else {
            Type::Nil
        };

        let else_type = if truthiness == Some(true) {
            Type::Bot
        } else if let Some(else_clause) = if_node.subsequent() {
            let mut else_scope = scope.fork_for_branch();
            self.apply_condition_effects(
                class_name,
                &if_node.predicate(),
                ConditionOutcome::Falsy,
                parse_result,
                &mut else_scope,
            );
            if let Some(n) = &narrowing
                && let Some(ty) = &n.else_ty
            {
                else_scope.narrow_subject(&n.subject, ty.clone());
            }
            self.apply_compound_branch_narrowings(
                class_name,
                &if_node.predicate(),
                parse_result,
                scope,
                &mut else_scope,
                false,
            );
            if let Some(projection) = &assignment_projection {
                else_scope.set(&projection.local_name, projection.else_ty.clone());
            }
            self.infer_node_type(class_name, &else_clause, parse_result, &else_scope)
        } else {
            Type::Nil
        };

        Self::merge_reachable_types(vec![then_type, else_type])
    }

    pub(in crate::inference) fn infer_if_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let if_node = node.as_if_node().expect("must be IfNode");
        let predicate_type =
            self.infer_node_type(class_name, &if_node.predicate(), parse_result, scope);
        let truthiness = self.branch_truthiness(
            class_name,
            &if_node.predicate(),
            &predicate_type,
            parse_result,
            scope,
        );
        self.bind_condition_assignment_target(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
        );
        let assignment_projection = self.extract_and_assignment_projection(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
        );
        let narrowing = self.extract_if_node_narrowing(
            class_name,
            &if_node,
            parse_result,
            scope,
            self.supports_pattern_matching(),
        );
        let respond_to_guard = self.extract_positive_respond_to_guard(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
        );
        let truthiness = if let Some(projection) = &assignment_projection {
            projection.truthiness
        } else {
            truthiness.or_else(|| {
                let narrowing = narrowing.as_ref()?;
                match (
                    narrowing.then_ty.as_ref() == Some(&Type::Bot),
                    narrowing.else_ty.as_ref() == Some(&Type::Bot),
                ) {
                    (true, false) => Some(false),
                    (false, true) => Some(true),
                    _ => None,
                }
            })
        };
        let mut then_scope = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            &if_node.predicate(),
            ConditionOutcome::Truthy,
            parse_result,
            &mut then_scope,
        );
        if let Some(n) = &narrowing
            && let Some(ty) = &n.then_ty
        {
            then_scope.narrow_subject(&n.subject, ty.clone());
        }
        self.apply_compound_branch_narrowings(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
            &mut then_scope,
            true,
        );
        self.bind_match_write_captures(
            class_name,
            &if_node.predicate(),
            parse_result,
            &mut then_scope,
        );
        if let Some(projection) = &assignment_projection {
            then_scope.set(&projection.local_name, projection.then_ty.clone());
        }
        if let Some((name, methods)) = &respond_to_guard {
            then_scope.add_respond_to_guard(name, methods.clone());
        }
        let then_type = if truthiness == Some(false) {
            Type::Bot
        } else if let Some(statements) = if_node.statements() {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut then_scope,
            )
        } else {
            Type::Nil
        };
        let mut else_scope = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            &if_node.predicate(),
            ConditionOutcome::Falsy,
            parse_result,
            &mut else_scope,
        );
        if let Some(n) = &narrowing
            && let Some(ty) = &n.else_ty
        {
            else_scope.narrow_subject(&n.subject, ty.clone());
        }
        self.apply_compound_branch_narrowings(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
            &mut else_scope,
            false,
        );
        if let Some(projection) = &assignment_projection {
            else_scope.set(&projection.local_name, projection.else_ty.clone());
        }
        let else_type = if truthiness == Some(true) {
            Type::Bot
        } else if let Some(else_clause) = if_node.subsequent() {
            self.infer_node_type_with_scope(class_name, &else_clause, parse_result, &mut else_scope)
        } else {
            Type::Nil
        };
        let then_always_exits = if_node
            .statements()
            .is_some_and(|s| Self::statements_always_exit(&s))
            || Self::type_never_returns(&then_type);
        let else_always_exits = if_node
            .subsequent()
            .is_some_and(|s| Self::node_always_exits(&s))
            || (if_node.subsequent().is_some() && Self::type_never_returns(&else_type));
        if then_always_exits && !else_always_exits {
            let mut rt = scope.return_types.clone();
            rt.extend(then_scope.return_types.iter().cloned());
            rt.extend(else_scope.return_types.iter().cloned());
            let mut nt = scope.next_types.clone();
            nt.extend(then_scope.next_types.iter().cloned());
            nt.extend(else_scope.next_types.iter().cloned());
            let mut bt = scope.break_types.clone();
            bt.extend(then_scope.break_types.iter().cloned());
            bt.extend(else_scope.break_types.iter().cloned());
            *scope = else_scope;
            scope.return_types = rt;
            scope.next_types = nt;
            scope.break_types = bt;
            Self::merge_jump_locals(scope, &then_scope);
            scope.merge_exception_from_map(&then_scope.locals);
            if let Some(entry) = then_scope.exception_entry.as_deref() {
                scope.merge_exception_from_entry(entry);
            }
        } else if else_always_exits && !then_always_exits {
            let mut rt = scope.return_types.clone();
            rt.extend(then_scope.return_types.iter().cloned());
            rt.extend(else_scope.return_types.iter().cloned());
            let mut nt = scope.next_types.clone();
            nt.extend(then_scope.next_types.iter().cloned());
            nt.extend(else_scope.next_types.iter().cloned());
            let mut bt = scope.break_types.clone();
            bt.extend(then_scope.break_types.iter().cloned());
            bt.extend(else_scope.break_types.iter().cloned());
            *scope = then_scope;
            scope.return_types = rt;
            scope.next_types = nt;
            scope.break_types = bt;
            Self::merge_jump_locals(scope, &else_scope);
        } else {
            *scope = self.merge_scope_locals(scope, &then_scope, &else_scope);
        }
        Self::merge_reachable_types(vec![then_type, else_type])
    }

    pub(in crate::inference) fn infer_unless_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let unless_node = node.as_unless_node().expect("must be UnlessNode");

        self.infer_node_type(class_name, &unless_node.predicate(), parse_result, scope);

        let narrowing = self.extract_condition_narrowing(
            class_name,
            &unless_node.predicate(),
            parse_result,
            scope,
            self.supports_pattern_matching(),
        );

        let body_type = if let Some(statements) = unless_node.statements() {
            let mut body_scope = scope.fork_for_branch();
            self.apply_condition_effects(
                class_name,
                &unless_node.predicate(),
                ConditionOutcome::Falsy,
                parse_result,
                &mut body_scope,
            );
            if let Some(n) = &narrowing
                && let Some(ty) = &n.else_ty
            {
                body_scope.narrow_subject(&n.subject, ty.clone());
            }
            self.apply_compound_branch_narrowings(
                class_name,
                &unless_node.predicate(),
                parse_result,
                scope,
                &mut body_scope,
                false,
            );
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut body_scope,
            )
        } else {
            Type::Nil
        };

        let else_type = if let Some(else_clause) = unless_node.else_clause() {
            if let Some(statements) = else_clause.statements() {
                let mut else_scope = scope.fork_for_branch();
                self.apply_condition_effects(
                    class_name,
                    &unless_node.predicate(),
                    ConditionOutcome::Truthy,
                    parse_result,
                    &mut else_scope,
                );
                if let Some(n) = &narrowing
                    && let Some(ty) = &n.then_ty
                {
                    else_scope.narrow_subject(&n.subject, ty.clone());
                }
                self.apply_compound_branch_narrowings(
                    class_name,
                    &unless_node.predicate(),
                    parse_result,
                    scope,
                    &mut else_scope,
                    true,
                );
                self.infer_statements_return_type(
                    class_name,
                    &statements,
                    parse_result,
                    &mut else_scope,
                )
            } else {
                Type::Nil
            }
        } else {
            Type::Nil
        };

        Self::merge_reachable_types(vec![body_type, else_type])
    }

    pub(in crate::inference) fn infer_unless_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let unless_node = node.as_unless_node().expect("must be UnlessNode");
        self.infer_node_type(class_name, &unless_node.predicate(), parse_result, scope);
        let truthiness = self.literal_condition_truthiness(&unless_node.predicate());
        self.bind_condition_assignment_target(
            class_name,
            &unless_node.predicate(),
            parse_result,
            scope,
        );
        let narrowing = self.extract_condition_narrowing(
            class_name,
            &unless_node.predicate(),
            parse_result,
            scope,
            self.supports_pattern_matching(),
        );

        let mut body_scope = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            &unless_node.predicate(),
            ConditionOutcome::Falsy,
            parse_result,
            &mut body_scope,
        );
        if let Some(n) = &narrowing
            && let Some(ty) = &n.else_ty
        {
            body_scope.narrow_subject(&n.subject, ty.clone());
        }
        self.apply_compound_branch_narrowings(
            class_name,
            &unless_node.predicate(),
            parse_result,
            scope,
            &mut body_scope,
            false,
        );
        let body_type = if truthiness == Some(true) {
            Type::Bot
        } else if let Some(statements) = unless_node.statements() {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut body_scope,
            )
        } else {
            Type::Nil
        };

        let mut else_scope = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            &unless_node.predicate(),
            ConditionOutcome::Truthy,
            parse_result,
            &mut else_scope,
        );
        if let Some(n) = &narrowing
            && let Some(ty) = &n.then_ty
        {
            else_scope.narrow_subject(&n.subject, ty.clone());
        }
        self.apply_compound_branch_narrowings(
            class_name,
            &unless_node.predicate(),
            parse_result,
            scope,
            &mut else_scope,
            true,
        );
        let else_type = if truthiness == Some(false) {
            Type::Bot
        } else if let Some(else_clause) = unless_node.else_clause()
            && let Some(statements) = else_clause.statements()
        {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut else_scope,
            )
        } else {
            Type::Nil
        };

        let body_always_exits = truthiness != Some(true)
            && unless_node
                .statements()
                .is_some_and(|s| Self::statements_always_exit(&s))
            || Self::type_never_returns(&body_type);
        let else_always_exits = truthiness != Some(false)
            && unless_node
                .else_clause()
                .and_then(|e| e.statements())
                .is_some_and(|s| Self::statements_always_exit(&s))
            || (unless_node.else_clause().is_some() && Self::type_never_returns(&else_type));
        if body_always_exits && !else_always_exits {
            let mut rt = scope.return_types.clone();
            rt.extend(body_scope.return_types.iter().cloned());
            rt.extend(else_scope.return_types.iter().cloned());
            let mut nt = scope.next_types.clone();
            nt.extend(body_scope.next_types.iter().cloned());
            nt.extend(else_scope.next_types.iter().cloned());
            let mut bt = scope.break_types.clone();
            bt.extend(body_scope.break_types.iter().cloned());
            bt.extend(else_scope.break_types.iter().cloned());
            *scope = else_scope;
            scope.return_types = rt;
            scope.next_types = nt;
            scope.break_types = bt;
            Self::merge_jump_locals(scope, &body_scope);
        } else if else_always_exits && !body_always_exits {
            let mut rt = scope.return_types.clone();
            rt.extend(body_scope.return_types.iter().cloned());
            rt.extend(else_scope.return_types.iter().cloned());
            let mut nt = scope.next_types.clone();
            nt.extend(body_scope.next_types.iter().cloned());
            nt.extend(else_scope.next_types.iter().cloned());
            let mut bt = scope.break_types.clone();
            bt.extend(body_scope.break_types.iter().cloned());
            bt.extend(else_scope.break_types.iter().cloned());
            *scope = body_scope;
            scope.return_types = rt;
            scope.next_types = nt;
            scope.break_types = bt;
            Self::merge_jump_locals(scope, &else_scope);
        } else {
            *scope = self.merge_scope_locals(scope, &body_scope, &else_scope);
        }
        Self::merge_reachable_types(vec![body_type, else_type])
    }

    pub(in crate::inference) fn infer_case_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let case_node = node.as_case_node().expect("must be CaseNode");
        let mut branch_types: Vec<Type> = Vec::new();

        let predicate = case_node.predicate();
        let predicate_subject = predicate.as_ref().and_then(|pred| {
            let subject = Self::extract_narrow_subject_in_scope(pred, scope)?;
            match &subject {
                NarrowSubject::SelfMethod(name)
                    if !self.is_pure_ivar_reader(class_name, scope.singleton_dispatch, name) =>
                {
                    None
                }
                _ => Some(subject),
            }
        });
        let has_predicate = predicate.is_some();
        let subject_type = predicate_subject
            .as_ref()
            .and_then(|subject| self.resolve_subject_input_type(class_name, scope, subject))
            .map(|ty| {
                // A pure reader stays deferred only while other writers can still add types.
                if matches!(ty, Type::MethodReturnRef(..) | Type::BlockCallRef(..)) {
                    ty
                } else {
                    self.resolve_receiver_method_refs(&ty)
                }
            })
            .or_else(|| {
                predicate.as_ref().and_then(|pred| {
                    self.static_case_expression_type(class_name, pred, parse_result, scope)
                })
            });
        let predicate_discriminant = predicate
            .as_ref()
            .and_then(|pred| Self::extract_record_index_local_target(pred, scope));
        let mut remaining_subject_type = subject_type
            .as_ref()
            .filter(|ty| Self::is_closed_case_subject_type(ty))
            .cloned();

        let mut static_path_reachable = true;
        for condition in case_node.conditions().iter() {
            if let Node::WhenNode { .. } = &condition {
                let when_node = condition.as_when_node().expect("must be WhenNode");
                if !static_path_reachable || matches!(remaining_subject_type, Some(Type::Bot)) {
                    continue;
                }
                let (dispatch_match, literal_narrowing_safe) = self.static_case_when_result(
                    class_name,
                    has_predicate,
                    subject_type.as_ref(),
                    &when_node,
                    parse_result,
                    scope,
                );
                let class_narrowed_type = (has_predicate
                    && (remaining_subject_type.is_some() || predicate_subject.is_some()))
                .then(|| {
                    self.case_when_branch_class_narrowing(
                        class_name,
                        &when_node,
                        parse_result,
                        scope,
                        &mut remaining_subject_type,
                    )
                })
                .flatten();
                if matches!(class_narrowed_type, Some(Type::Bot)) {
                    continue;
                }
                let dispatch_match = if matches!(remaining_subject_type, Some(Type::Bot)) {
                    Some(true)
                } else {
                    dispatch_match
                };
                if dispatch_match == Some(false) {
                    continue;
                }
                let narrowed_type = class_narrowed_type
                    .or_else(|| {
                        literal_narrowing_safe
                            .then(|| Self::extract_when_literal_type(&when_node))
                            .flatten()
                    })
                    .or_else(|| {
                        self.when_hides_param_type(
                            class_name,
                            &when_node,
                            predicate_subject.as_ref(),
                            scope,
                        )
                        .then_some(Type::Untyped)
                    });
                let mut branch_scope = scope.fork_for_branch();
                if Self::when_sets_regexp_match_globals(&when_node) {
                    branch_scope.regexp_match_captures = true;
                    branch_scope.regexp_required_captures = 0;
                }
                if let (Some(subject), Some(narrow_ty)) = (&predicate_subject, &narrowed_type) {
                    branch_scope.narrow_subject(subject, narrow_ty.clone());
                }
                if let Some((var_name, key)) = &predicate_discriminant
                    && let Some(value_ty) = Self::extract_when_literal_singleton_type(&when_node)
                    && let Some(current) = scope.get(var_name)
                {
                    let current = self.resolve_narrowing_input_type(class_name, scope, current);
                    if let Some(narrowed) =
                        Self::narrow_record_union_by_discriminant_value(&current, key, &value_ty)
                    {
                        branch_scope.narrow(var_name, narrowed);
                    }
                }

                let when_type = if let Some(statements) = when_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut branch_scope,
                    )
                } else {
                    Type::Nil
                };
                branch_types.push(when_type);
                if dispatch_match == Some(true) {
                    static_path_reachable = false;
                }
            }
        }

        let else_reachable =
            static_path_reachable && !matches!(remaining_subject_type, Some(Type::Bot));
        if else_reachable && let Some(else_clause) = case_node.else_clause() {
            let mut else_scope = scope.fork_for_branch();
            if let (Some(subject), Some(remaining_type)) =
                (&predicate_subject, &remaining_subject_type)
            {
                else_scope.narrow_subject(subject, remaining_type.clone());
            }
            let else_type = if let Some(statements) = else_clause.statements() {
                self.infer_statements_return_type(
                    class_name,
                    &statements,
                    parse_result,
                    &mut else_scope,
                )
            } else {
                Type::Nil
            };
            branch_types.push(else_type);
        } else if else_reachable {
            branch_types.push(Type::Nil);
        }

        Self::merge_reachable_types(branch_types)
    }

    pub(in crate::inference) fn infer_case_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let case_node = node.as_case_node().expect("must be CaseNode");
        let predicate = case_node.predicate();
        let mut module_name_narrowing = predicate
            .as_ref()
            .and_then(|pred| self.case_module_name_receiver(class_name, pred, scope));
        let class_name_subject = predicate
            .as_ref()
            .and_then(|pred| self.case_class_name_subject(class_name, pred, scope));
        let predicate_subject = predicate.as_ref().and_then(|pred| {
            let subject = Self::extract_narrow_subject_in_scope(pred, scope)?;
            match &subject {
                NarrowSubject::SelfMethod(name)
                    if !self.is_pure_ivar_reader(class_name, scope.singleton_dispatch, name) =>
                {
                    None
                }
                _ => Some(subject),
            }
        });
        let has_predicate = predicate.is_some();
        let subject_type = predicate_subject
            .as_ref()
            .and_then(|subject| self.resolve_subject_input_type(class_name, scope, subject))
            .map(|ty| {
                // A pure reader stays deferred only while other writers can still add types.
                if matches!(ty, Type::MethodReturnRef(..) | Type::BlockCallRef(..)) {
                    ty
                } else {
                    self.resolve_receiver_method_refs(&ty)
                }
            })
            .or_else(|| {
                predicate.as_ref().and_then(|pred| {
                    self.static_case_expression_type(class_name, pred, parse_result, scope)
                })
            });
        let predicate_discriminant = predicate
            .as_ref()
            .and_then(|pred| Self::extract_record_index_local_target(pred, scope));
        let mut remaining_subject_type = subject_type
            .as_ref()
            .filter(|ty| Self::is_closed_case_subject_type(ty))
            .cloned();

        let prior_outputs = scope.take_control_outputs();
        let mut branch_types: Vec<Type> = Vec::new();
        let mut merged_scope: Option<Scope> = None;
        let mut terminating_scope: Option<Scope> = None;
        let mut terminating_branch_locals = Scope::default();
        let mut static_path_reachable = true;
        for condition in case_node.conditions().iter() {
            if let Node::WhenNode { .. } = &condition {
                let when_node = condition.as_when_node().expect("must be WhenNode");
                if !static_path_reachable || matches!(remaining_subject_type, Some(Type::Bot)) {
                    continue;
                }
                let (dispatch_match, literal_narrowing_safe) = self.static_case_when_result(
                    class_name,
                    has_predicate,
                    subject_type.as_ref(),
                    &when_node,
                    parse_result,
                    scope,
                );
                let module_name_narrowed_type =
                    module_name_narrowing.as_mut().and_then(|narrowing| {
                        narrowing.narrow_branch(
                            &when_node,
                            literal_narrowing_safe,
                            dispatch_match != Some(false),
                        )
                    });
                if matches!(module_name_narrowed_type, Some(Type::Bot)) {
                    continue;
                }
                let class_narrowed_type = (has_predicate
                    && (remaining_subject_type.is_some() || predicate_subject.is_some()))
                .then(|| {
                    self.case_when_branch_class_narrowing(
                        class_name,
                        &when_node,
                        parse_result,
                        scope,
                        &mut remaining_subject_type,
                    )
                })
                .flatten();
                if matches!(class_narrowed_type, Some(Type::Bot)) {
                    continue;
                }
                let module_name_match = module_name_narrowed_type.is_some()
                    && module_name_narrowing
                        .as_ref()
                        .is_some_and(|narrowing| narrowing.enabled);
                let dispatch_match = if module_name_match {
                    if module_name_narrowing
                        .as_ref()
                        .is_some_and(|narrowing| narrowing.remaining == 0)
                    {
                        Some(true)
                    } else {
                        None
                    }
                } else if matches!(remaining_subject_type, Some(Type::Bot)) {
                    Some(true)
                } else {
                    dispatch_match
                };
                if dispatch_match == Some(false) {
                    continue;
                }
                let narrowed_type = class_narrowed_type
                    .or_else(|| {
                        literal_narrowing_safe
                            .then(|| Self::extract_when_literal_type(&when_node))
                            .flatten()
                    })
                    .or_else(|| {
                        self.when_hides_param_type(
                            class_name,
                            &when_node,
                            predicate_subject.as_ref(),
                            scope,
                        )
                        .then_some(Type::Untyped)
                    });
                let mut branch_scope = scope.fork_for_branch();
                if let (Some(narrowing), Some(narrowed_type)) =
                    (&module_name_narrowing, &module_name_narrowed_type)
                {
                    branch_scope.narrow(&narrowing.local_name, narrowed_type.clone());
                }
                if literal_narrowing_safe
                    && let Some((subject, subject_type)) = &class_name_subject
                    && let Some(narrowed) =
                        self.case_class_name_branch_type(subject_type, &when_node)
                {
                    branch_scope.narrow_subject(subject, narrowed);
                }
                if Self::when_sets_regexp_match_globals(&when_node) {
                    branch_scope.regexp_match_captures = true;
                    branch_scope.regexp_required_captures = 0;
                }
                if let (Some(subject), Some(narrow_ty)) = (&predicate_subject, &narrowed_type) {
                    branch_scope.narrow_subject(subject, narrow_ty.clone());
                }
                if let Some((var_name, key)) = &predicate_discriminant
                    && let Some(value_ty) = Self::extract_when_literal_singleton_type(&when_node)
                    && let Some(current) = scope.get(var_name)
                {
                    let current = self.resolve_narrowing_input_type(class_name, scope, current);
                    if let Some(narrowed) =
                        Self::narrow_record_union_by_discriminant_value(&current, key, &value_ty)
                    {
                        branch_scope.narrow(var_name, narrowed);
                    }
                }
                let when_type = if let Some(statements) = when_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut branch_scope,
                    )
                } else {
                    Type::Nil
                };
                let branch_always_exits = when_node
                    .statements()
                    .is_some_and(|statements| Self::statements_always_exit(&statements))
                    || Self::type_never_returns(&when_type);
                branch_types.push(when_type);
                if branch_always_exits {
                    terminating_branch_locals.merge_exception_from_map(&branch_scope.locals);
                    terminating_scope = Some(match terminating_scope {
                        Some(current) => {
                            self.merge_terminal_scope_locals(scope, &current, &branch_scope)
                        }
                        None => branch_scope,
                    });
                } else {
                    merged_scope = Some(match merged_scope {
                        Some(current) => self.merge_scope_locals(scope, &current, &branch_scope),
                        None => branch_scope,
                    });
                }
                if dispatch_match == Some(true) {
                    static_path_reachable = false;
                }
            }
        }

        let else_reachable = static_path_reachable
            && !matches!(remaining_subject_type, Some(Type::Bot))
            && !module_name_narrowing
                .as_ref()
                .is_some_and(|narrowing| narrowing.enabled && narrowing.remaining == 0);
        let mut else_scope = scope.fork_for_branch();
        if let Some(narrowing) = &module_name_narrowing {
            let remaining_type = narrowing.remaining_type();
            if !matches!(remaining_type, Type::Bot) {
                else_scope.narrow(&narrowing.local_name, remaining_type);
            }
        }
        if let (Some(subject), Some(remaining_type)) = (&predicate_subject, &remaining_subject_type)
        {
            else_scope.narrow_subject(subject, remaining_type.clone());
        }
        let else_type = if !else_reachable {
            Type::Bot
        } else if let Some(else_clause) = case_node.else_clause()
            && let Some(statements) = else_clause.statements()
        {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut else_scope,
            )
        } else {
            Type::Nil
        };
        let else_always_exits = else_reachable
            && (case_node
                .else_clause()
                .and_then(|else_clause| else_clause.statements())
                .is_some_and(|statements| Self::statements_always_exit(&statements))
                || (case_node.else_clause().is_some() && Self::type_never_returns(&else_type)));
        if else_reachable {
            branch_types.push(else_type);
            if else_always_exits {
                terminating_scope = Some(match terminating_scope {
                    Some(current) => self.merge_terminal_scope_locals(scope, &current, &else_scope),
                    None => else_scope.clone(),
                });
            }
        }

        let (mut continuation_scope, has_continuation) =
            match (merged_scope, else_reachable, else_always_exits) {
                (Some(current), true, true) => (current, true),
                (Some(current), true, false) => {
                    (self.merge_scope_locals(scope, &current, &else_scope), true)
                }
                (Some(current), false, _) => (current, true),
                (None, true, true) | (None, false, _) => (scope.fork_for_branch(), false),
                (None, true, false) => (else_scope, true),
            };
        if has_continuation {
            if let Some(terminating_scope) = &terminating_scope {
                Self::merge_terminating_branch_outputs(&mut continuation_scope, terminating_scope);
            }
            if let Some(entry) = terminating_branch_locals.exception_entry.as_deref() {
                continuation_scope.merge_exception_from_entry(entry);
            }
        } else if let Some(terminating_scope) = terminating_scope {
            continuation_scope = terminating_scope;
        };
        continuation_scope.prepend_control_outputs(prior_outputs);
        *scope = continuation_scope;
        Self::merge_reachable_types(branch_types)
    }

    pub(in crate::inference) fn infer_case_match_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        if !self.supports_pattern_matching() {
            Type::Untyped
        } else {
            let case_node = node.as_case_match_node().expect("must be CaseMatchNode");
            let mut branch_types: Vec<Type> = Vec::new();

            let predicate_var = case_node.predicate().and_then(|pred| {
                if let Node::LocalVariableReadNode { .. } = &pred {
                    let read = pred
                        .as_local_variable_read_node()
                        .expect("must be LocalVariableReadNode");
                    Some(String::from_utf8_lossy(read.name().as_slice()).to_string())
                } else {
                    None
                }
            });
            let subject_type = case_node
                .predicate()
                .map(|predicate| self.infer_node_type(class_name, &predicate, parse_result, scope));
            let mut remaining_subject_type = subject_type.clone();
            let mut remaining_subject_is_known = subject_type.is_some();
            let mut literal_partitioning_enabled = subject_type.is_some();
            let mut rejected_numeric_literals = Vec::new();
            let mut fallthrough: Option<Scope> = None;

            for condition in case_node.conditions().iter() {
                if remaining_subject_is_known && remaining_subject_type.is_none() {
                    break;
                }
                if let Node::InNode { .. } = &condition {
                    let in_node = condition.as_in_node().expect("must be InNode");
                    let full_pattern = in_node.pattern();
                    let guard = Self::split_pattern_guard(&full_pattern);
                    let pattern = guard.as_ref().map_or(&full_pattern, |guard| &guard.0);
                    let arm_start = (
                        remaining_subject_type.clone(),
                        remaining_subject_is_known,
                        literal_partitioning_enabled,
                    );
                    let narrowed_type = if Self::is_irrefutable_variable_pattern(pattern) {
                        let matched_type = if literal_partitioning_enabled {
                            remaining_subject_type.clone()
                        } else {
                            None
                        };
                        remaining_subject_type = None;
                        remaining_subject_is_known = true;
                        literal_partitioning_enabled = false;
                        matched_type
                    } else if literal_partitioning_enabled {
                        if Self::numeric_literal_arm_already_rejected(
                            pattern,
                            remaining_subject_type.as_ref(),
                            &rejected_numeric_literals,
                        ) {
                            continue;
                        }
                        if let Some((matched_type, unmatched_type)) = self.partition_case_pattern(
                            class_name,
                            pattern,
                            remaining_subject_type.as_ref(),
                            scope,
                        ) {
                            if guard.is_none()
                                && let Some(value) = Self::numeric_literal_arm_value(pattern)
                            {
                                rejected_numeric_literals.push(value);
                            }
                            remaining_subject_type = unmatched_type;
                            remaining_subject_is_known = true;
                            let Some(matched_type) = matched_type else {
                                continue;
                            };
                            Some(matched_type)
                        } else {
                            literal_partitioning_enabled = false;
                            remaining_subject_is_known = false;
                            self.extract_pattern_narrowing(
                                class_name,
                                pattern,
                                parse_result,
                                subject_type.as_ref(),
                                scope,
                            )
                        }
                    } else {
                        self.extract_pattern_narrowing(
                            class_name,
                            pattern,
                            parse_result,
                            subject_type.as_ref(),
                            scope,
                        )
                    };
                    let mut branch_scope = fallthrough.as_ref().unwrap_or(scope).fork_for_branch();
                    if let (Some(var_name), Some(narrow_ty)) = (&predicate_var, &narrowed_type) {
                        branch_scope.narrow(var_name, narrow_ty.clone());
                    }
                    let binding_subject_type = predicate_var
                        .as_ref()
                        .and_then(|var_name| scope.get(var_name))
                        .or(subject_type.as_ref());
                    let binding_type =
                        Self::pattern_binding_type(binding_subject_type, narrowed_type.as_ref());
                    self.bind_pattern_locals(pattern, &binding_type, &mut branch_scope);
                    if let Some((_, guard_node, required)) = &guard {
                        let mut guard_fallthrough = fallthrough
                            .take()
                            .unwrap_or_else(|| scope.fork_for_branch());
                        let passes = self.apply_case_in_guard(
                            class_name,
                            pattern,
                            guard_node,
                            *required,
                            &binding_type,
                            arm_start.0.as_ref().or(subject_type.as_ref()),
                            parse_result,
                            &branch_scope,
                            &mut guard_fallthrough,
                        );
                        fallthrough = Some(guard_fallthrough);
                        if passes != Some(true) {
                            remaining_subject_type = arm_start.0;
                            remaining_subject_is_known = arm_start.1;
                            literal_partitioning_enabled = arm_start.2;
                            if passes == Some(false) {
                                continue;
                            }
                        }
                    }

                    let branch_type = if let Some(statements) = in_node.statements() {
                        self.infer_statements_return_type(
                            class_name,
                            &statements,
                            parse_result,
                            &mut branch_scope,
                        )
                    } else {
                        Type::Nil
                    };
                    branch_types.push(branch_type);
                }
            }

            let else_reachable = !remaining_subject_is_known || remaining_subject_type.is_some();
            if let Some(else_clause) = case_node.else_clause().filter(|_| else_reachable) {
                let else_type = if let Some(statements) = else_clause.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut fallthrough.as_ref().unwrap_or(scope).fork_for_branch(),
                    )
                } else {
                    Type::Nil
                };
                branch_types.push(else_type);
            }

            // A missing case/in match raises rather than returning nil.
            Self::merge_reachable_types(branch_types)
        }
    }

    pub(in crate::inference) fn infer_case_match_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        if !self.supports_pattern_matching() {
            return Type::Untyped;
        }
        let case_node = node.as_case_match_node().expect("must be CaseMatchNode");
        let predicate_var = case_node.predicate().and_then(|pred| {
            if let Node::LocalVariableReadNode { .. } = &pred {
                let read = pred.as_local_variable_read_node()?;
                Some(String::from_utf8_lossy(read.name().as_slice()).to_string())
            } else {
                None
            }
        });
        let subject_type = case_node
            .predicate()
            .map(|predicate| self.infer_node_type(class_name, &predicate, parse_result, scope));

        let prior_outputs = scope.take_control_outputs();
        let mut branch_types: Vec<Type> = Vec::new();
        let mut merged_scope: Option<Scope> = None;
        let mut terminating_scope: Option<Scope> = None;
        let mut terminating_branch_locals = Scope::default();
        let mut remaining_subject_type = subject_type.clone();
        let mut remaining_subject_is_known = subject_type.is_some();
        let mut literal_partitioning_enabled = subject_type.is_some();
        let mut rejected_numeric_literals = Vec::new();
        let mut fallthrough: Option<Scope> = None;
        for condition in case_node.conditions().iter() {
            if remaining_subject_is_known && remaining_subject_type.is_none() {
                break;
            }
            if let Node::InNode { .. } = &condition {
                let in_node = condition.as_in_node().expect("must be InNode");
                let full_pattern = in_node.pattern();
                let guard = Self::split_pattern_guard(&full_pattern);
                let pattern = guard.as_ref().map_or(&full_pattern, |guard| &guard.0);
                let arm_start = (
                    remaining_subject_type.clone(),
                    remaining_subject_is_known,
                    literal_partitioning_enabled,
                );
                let narrowed_type = if Self::is_irrefutable_variable_pattern(pattern) {
                    let matched_type = if literal_partitioning_enabled {
                        remaining_subject_type.clone()
                    } else {
                        None
                    };
                    remaining_subject_type = None;
                    remaining_subject_is_known = true;
                    literal_partitioning_enabled = false;
                    matched_type
                } else if literal_partitioning_enabled {
                    if Self::numeric_literal_arm_already_rejected(
                        pattern,
                        remaining_subject_type.as_ref(),
                        &rejected_numeric_literals,
                    ) {
                        continue;
                    }
                    if let Some((matched_type, unmatched_type)) = self.partition_case_pattern(
                        class_name,
                        pattern,
                        remaining_subject_type.as_ref(),
                        scope,
                    ) {
                        if guard.is_none()
                            && let Some(value) = Self::numeric_literal_arm_value(pattern)
                        {
                            rejected_numeric_literals.push(value);
                        }
                        remaining_subject_type = unmatched_type;
                        remaining_subject_is_known = true;
                        let Some(matched_type) = matched_type else {
                            continue;
                        };
                        Some(matched_type)
                    } else {
                        literal_partitioning_enabled = false;
                        remaining_subject_is_known = false;
                        self.extract_pattern_narrowing(
                            class_name,
                            pattern,
                            parse_result,
                            subject_type.as_ref(),
                            scope,
                        )
                    }
                } else {
                    self.extract_pattern_narrowing(
                        class_name,
                        pattern,
                        parse_result,
                        subject_type.as_ref(),
                        scope,
                    )
                };
                let mut branch_scope = fallthrough.as_ref().unwrap_or(&*scope).fork_for_branch();
                if let (Some(var_name), Some(narrow_ty)) = (&predicate_var, &narrowed_type) {
                    branch_scope.narrow(var_name, narrow_ty.clone());
                }
                let binding_subject_type = predicate_var
                    .as_ref()
                    .and_then(|var_name| scope.get(var_name))
                    .or(subject_type.as_ref());
                let binding_type =
                    Self::pattern_binding_type(binding_subject_type, narrowed_type.as_ref());
                self.bind_pattern_locals(pattern, &binding_type, &mut branch_scope);
                if let Some((_, guard_node, required)) = &guard {
                    let mut guard_fallthrough = fallthrough
                        .take()
                        .unwrap_or_else(|| scope.fork_for_branch());
                    let passes = self.apply_case_in_guard(
                        class_name,
                        pattern,
                        guard_node,
                        *required,
                        &binding_type,
                        arm_start.0.as_ref().or(subject_type.as_ref()),
                        parse_result,
                        &branch_scope,
                        &mut guard_fallthrough,
                    );
                    fallthrough = Some(guard_fallthrough);
                    if passes != Some(true) {
                        remaining_subject_type = arm_start.0;
                        remaining_subject_is_known = arm_start.1;
                        literal_partitioning_enabled = arm_start.2;
                        if passes == Some(false) {
                            continue;
                        }
                    }
                }
                let branch_type = if let Some(statements) = in_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut branch_scope,
                    )
                } else {
                    Type::Nil
                };
                let branch_always_exits = in_node
                    .statements()
                    .is_some_and(|statements| Self::statements_always_exit(&statements))
                    || Self::type_never_returns(&branch_type);
                branch_types.push(branch_type);
                if branch_always_exits {
                    terminating_branch_locals.merge_exception_from_map(&branch_scope.locals);
                    terminating_scope = Some(match terminating_scope {
                        Some(current) => {
                            self.merge_terminal_scope_locals(scope, &current, &branch_scope)
                        }
                        None => branch_scope,
                    });
                } else {
                    merged_scope = Some(match merged_scope {
                        Some(current) => self.merge_scope_locals(scope, &current, &branch_scope),
                        None => branch_scope,
                    });
                }
            }
        }

        let mut has_continuation = false;
        let else_reachable = !remaining_subject_is_known || remaining_subject_type.is_some();
        if let Some(else_clause) = case_node.else_clause().filter(|_| else_reachable) {
            let mut else_scope = fallthrough.as_ref().unwrap_or(&*scope).fork_for_branch();
            let else_type = if let Some(statements) = else_clause.statements() {
                self.infer_statements_return_type(
                    class_name,
                    &statements,
                    parse_result,
                    &mut else_scope,
                )
            } else {
                Type::Nil
            };
            let else_always_exits = else_clause
                .statements()
                .is_some_and(|statements| Self::statements_always_exit(&statements))
                || Self::type_never_returns(&else_type);
            branch_types.push(else_type);
            if else_always_exits {
                terminating_scope = Some(match terminating_scope {
                    Some(current) => self.merge_terminal_scope_locals(scope, &current, &else_scope),
                    None => else_scope,
                });
                if let Some(current) = merged_scope {
                    *scope = current;
                    has_continuation = true;
                }
            } else {
                *scope = if let Some(current) = merged_scope {
                    self.merge_scope_locals(scope, &current, &else_scope)
                } else {
                    else_scope
                };
                has_continuation = true;
            }
        } else if let Some(current) = merged_scope {
            // An unmatched case/in raises, so only matched branches reach this point.
            *scope = current;
            has_continuation = true;
        }
        if has_continuation {
            if let Some(terminating_scope) = &terminating_scope {
                Self::merge_terminating_branch_outputs(scope, terminating_scope);
            }
            if let Some(entry) = terminating_branch_locals.exception_entry.as_deref() {
                scope.merge_exception_from_entry(entry);
            }
        } else if let Some(terminating_scope) = terminating_scope {
            *scope = terminating_scope;
        }
        scope.prepend_control_outputs(prior_outputs);
        Self::merge_reachable_types(branch_types)
    }

    pub(in crate::inference) fn infer_and_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let and_node = node.as_and_node().expect("must be AndNode");
        self.bind_condition_assignment_target(class_name, &and_node.left(), parse_result, scope);
        let left_type = self.infer_node_type(class_name, &and_node.left(), parse_result, scope);
        let left_truthiness = Self::syntactic_node_truthiness(&and_node.left());
        if left_truthiness == Some(false) {
            self.apply_condition_effects(
                class_name,
                &and_node.left(),
                ConditionOutcome::Falsy,
                parse_result,
                scope,
            );
            return left_type;
        }
        let mut right_scope = scope.fork_for_branch();
        self.apply_compound_branch_leaf(
            class_name,
            &and_node.left(),
            parse_result,
            scope,
            &mut right_scope,
            true,
        );
        self.apply_condition_effects(
            class_name,
            &and_node.left(),
            ConditionOutcome::Truthy,
            parse_result,
            &mut right_scope,
        );
        if let Some((name, methods)) = self.extract_positive_respond_to_guard(
            class_name,
            &and_node.left(),
            parse_result,
            scope,
        ) {
            right_scope.add_respond_to_guard(&name, methods);
        }
        let right_type =
            self.infer_node_type(class_name, &and_node.right(), parse_result, &right_scope);
        let right_type = if self.record_short_circuit_control(
            class_name,
            &and_node.right(),
            parse_result,
            &right_scope,
            scope,
        ) {
            Type::Bot
        } else {
            right_type
        };
        if left_truthiness == Some(true) {
            self.apply_condition_effects(
                class_name,
                node,
                ConditionOutcome::Either,
                parse_result,
                scope,
            );
            return right_type;
        }
        if Self::type_never_returns(&right_type) {
            let base = scope.clone();
            self.apply_compound_branch_leaf(
                class_name,
                &and_node.left(),
                parse_result,
                &base,
                scope,
                false,
            );
            self.apply_condition_effects(
                class_name,
                &and_node.left(),
                ConditionOutcome::Falsy,
                parse_result,
                scope,
            );
            return Self::deferred_falsy_only(&left_type).unwrap_or(left_type);
        }
        self.apply_condition_effects(
            class_name,
            node,
            ConditionOutcome::Either,
            parse_result,
            scope,
        );
        let mut result_types = Vec::new();
        if let Some(falsy) = Self::deferred_falsy_only(&left_type) {
            result_types.push(falsy);
        }
        result_types.push(right_type);
        Type::from_type_vec_preserve_untyped(result_types)
    }

    pub(in crate::inference) fn infer_or_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let or_node = node.as_or_node().expect("must be OrNode");
        self.bind_condition_assignment_target(class_name, &or_node.left(), parse_result, scope);
        let left_type = self.infer_node_type(class_name, &or_node.left(), parse_result, scope);
        let left_truthiness = Self::syntactic_node_truthiness(&or_node.left());
        if left_truthiness == Some(true) {
            self.apply_condition_effects(
                class_name,
                &or_node.left(),
                ConditionOutcome::Truthy,
                parse_result,
                scope,
            );
            return left_type;
        }
        let mut right_scope = scope.fork_for_branch();
        self.apply_compound_branch_leaf(
            class_name,
            &or_node.left(),
            parse_result,
            scope,
            &mut right_scope,
            false,
        );
        self.apply_condition_effects(
            class_name,
            &or_node.left(),
            ConditionOutcome::Falsy,
            parse_result,
            &mut right_scope,
        );
        let right_type =
            self.infer_node_type(class_name, &or_node.right(), parse_result, &right_scope);
        let right_type = Self::optional_block_value_type(&or_node.right(), right_type, scope);
        let right_type = if self.record_short_circuit_control(
            class_name,
            &or_node.right(),
            parse_result,
            &right_scope,
            scope,
        ) {
            Type::Bot
        } else {
            right_type
        };
        if left_truthiness == Some(false) {
            self.apply_condition_effects(
                class_name,
                node,
                ConditionOutcome::Either,
                parse_result,
                scope,
            );
            return right_type;
        }
        if Self::type_never_returns(&right_type) {
            let base = scope.clone();
            self.apply_compound_branch_leaf(
                class_name,
                &or_node.left(),
                parse_result,
                &base,
                scope,
                true,
            );
            self.apply_condition_effects(
                class_name,
                &or_node.left(),
                ConditionOutcome::Truthy,
                parse_result,
                scope,
            );
            if let Node::LocalVariableWriteNode { .. } = or_node.left() {
                let write = or_node
                    .left()
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                if let Some(truthy) = Self::deferred_truthy_only(&left_type) {
                    scope.set(&name, truthy.clone());
                    return truthy;
                }
            }
            return Self::deferred_truthy_only(&left_type).unwrap_or(left_type);
        }
        self.apply_condition_effects(
            class_name,
            node,
            ConditionOutcome::Either,
            parse_result,
            scope,
        );
        let mut result_types = Vec::new();
        if let Some(truthy) = Self::deferred_truthy_only(&left_type) {
            result_types.push(truthy);
        }
        result_types.push(right_type);
        let preserve_empty_array_shape = result_types.len() == 2
            && matches!(&result_types[1], Type::Tuple(elements) if elements.is_empty())
            && Self::is_tuple_shape_union(&result_types[0]);
        if preserve_empty_array_shape {
            Type::from_type_vec_preserve_short_circuit_array_shape(result_types)
        } else {
            Type::from_type_vec_preserve_untyped(result_types)
        }
    }

    pub(in crate::inference) fn infer_begin_node_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let begin_node = node.as_begin_node().expect("must be BeginNode");
        let live_rescue = self.live_rescue_clause(class_name, &begin_node, parse_result, scope);
        let retries = live_rescue
            .as_ref()
            .is_some_and(|rescue| Self::rescue_clause_has_retry(rescue));
        let retry_limit = if retries { 4 } else { 1 };
        let mut entry_scope = scope.fork_for_branch();
        let mut merged_scope = entry_scope.clone();
        let mut result_type: Option<Type> = None;
        for _ in 0..retry_limit {
            let mut body_scope = entry_scope.clone();
            let body_type = if let Some(statements) = begin_node.statements() {
                self.infer_statements_return_type(
                    class_name,
                    &statements,
                    parse_result,
                    &mut body_scope,
                )
            } else {
                Type::Nil
            };

            let mut normal_scope = body_scope;
            let normal_type = if let Some(else_clause) = begin_node.else_clause()
                && let Some(statements) = else_clause.statements()
            {
                self.infer_statements_return_type(
                    class_name,
                    &statements,
                    parse_result,
                    &mut normal_scope,
                )
            } else {
                body_type
            };

            let normal_continues = !Self::type_never_returns(&normal_type);
            merged_scope = normal_scope.clone();
            result_type = Some(match result_type {
                Some(prev) => prev.union_with(normal_type),
                None => normal_type,
            });
            if let Some(rescue_clause) = live_rescue.as_ref() {
                for (name, _) in self.collect_rescue_reference_bindings(
                    class_name,
                    rescue_clause,
                    parse_result,
                    scope,
                ) {
                    if !normal_scope.locals.contains_key(&name) {
                        normal_scope.set(&name, Type::Nil);
                    }
                }
                let mut rescue_scope = scope.fork_for_branch();
                if let Some(entry) = normal_scope.exception_entry.clone() {
                    rescue_scope.exception_entry = Some(entry);
                    rescue_scope.apply_exception_entry_locals();
                }
                rescue_scope.clear_self_facts();
                let rescue_type = self.process_rescue_scope(
                    class_name,
                    rescue_clause,
                    parse_result,
                    &mut rescue_scope,
                );
                let rescue_continues = !Self::type_never_returns(&rescue_type)
                    && !Self::rescue_clause_always_exits(rescue_clause);
                merged_scope = self.merge_continuing_scope_branches(
                    scope,
                    &normal_scope,
                    normal_continues,
                    &rescue_scope,
                    rescue_continues,
                );
                result_type = Some(match result_type {
                    Some(prev) => prev.union_with(rescue_type),
                    None => rescue_type,
                });
                if retries {
                    entry_scope =
                        self.merge_scope_locals(&entry_scope, &entry_scope, &rescue_scope);
                }
            }
        }
        // The rescue merge keeps the returns seen before `begin`; without one, keep them here.
        if live_rescue.is_none() {
            Self::merge_prior_control_outputs(&mut merged_scope, scope);
        }

        if let Some(ensure_clause) = begin_node.ensure_clause()
            && let Some(statements) = ensure_clause.statements()
        {
            merged_scope.clear_self_facts();
            self.process_statements_for_returns(
                class_name,
                &statements,
                parse_result,
                &mut merged_scope,
            );
        }

        *scope = merged_scope;
        if Self::begin_ensure_always_exits(&begin_node) {
            Type::Bot
        } else {
            result_type.unwrap_or(Type::Nil)
        }
    }

    pub(in crate::inference) fn infer_match_predicate_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        if self.supports_pattern_matching() {
            let match_node = node
                .as_match_predicate_node()
                .expect("must be MatchPredicateNode");
            self.infer_node_type(class_name, &match_node.value(), parse_result, scope);
            Type::Bool
        } else {
            Type::Untyped
        }
    }

    pub(in crate::inference) fn infer_match_required_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        if self.supports_pattern_matching() {
            let match_node = node
                .as_match_required_node()
                .expect("must be MatchRequiredNode");
            self.infer_node_type(class_name, &match_node.value(), parse_result, scope);
            Type::Nil
        } else {
            Type::Untyped
        }
    }

    pub(in crate::inference) fn infer_match_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let match_node = node.as_match_write_node().expect("must be MatchWriteNode");
        self.infer_node_type(
            class_name,
            &match_node.call().as_node(),
            parse_result,
            scope,
        );
        Self::nilable_integer_type()
    }

    pub(in crate::inference) fn infer_flip_flop_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let flip = node.as_flip_flop_node().expect("must be FlipFlopNode");
        if let Some(left) = flip.left() {
            self.infer_node_type(class_name, &left, parse_result, scope);
        }
        if let Some(right) = flip.right() {
            self.infer_node_type(class_name, &right, parse_result, scope);
        }
        Type::Bool
    }

    pub(in crate::inference) fn infer_else_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let else_node = node.as_else_node().expect("must be ElseNode");
        if let Some(statements) = else_node.statements() {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut scope.fork_for_branch(),
            )
        } else {
            Type::Nil
        }
    }

    pub(in crate::inference) fn infer_and_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let and_node = node.as_and_node().expect("must be AndNode");
        let left_type = self.infer_node_type(class_name, &and_node.left(), parse_result, scope);
        let mut right_scope = scope.fork_for_branch();
        self.apply_compound_branch_leaf(
            class_name,
            &and_node.left(),
            parse_result,
            scope,
            &mut right_scope,
            true,
        );
        self.apply_condition_effects(
            class_name,
            &and_node.left(),
            ConditionOutcome::Truthy,
            parse_result,
            &mut right_scope,
        );
        if let Some((name, methods)) = self.extract_positive_respond_to_guard(
            class_name,
            &and_node.left(),
            parse_result,
            scope,
        ) {
            right_scope.add_respond_to_guard(&name, methods);
        }
        let right_type =
            self.infer_node_type(class_name, &and_node.right(), parse_result, &right_scope);
        let mut result_types = Vec::new();
        if let Some(falsy) = Self::deferred_falsy_only(&left_type) {
            result_types.push(falsy);
        }
        result_types.push(right_type);
        Type::from_type_vec_preserve_untyped(result_types)
    }

    pub(in crate::inference) fn infer_or_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let or_node = node.as_or_node().expect("must be OrNode");
        let left_type = self.infer_node_type(class_name, &or_node.left(), parse_result, scope);
        let mut right_scope = scope.fork_for_branch();
        self.apply_compound_branch_leaf(
            class_name,
            &or_node.left(),
            parse_result,
            scope,
            &mut right_scope,
            false,
        );
        self.apply_condition_effects(
            class_name,
            &or_node.left(),
            ConditionOutcome::Falsy,
            parse_result,
            &mut right_scope,
        );
        let right_type =
            self.infer_node_type(class_name, &or_node.right(), parse_result, &right_scope);
        let right_type = Self::optional_block_value_type(&or_node.right(), right_type, scope);
        let mut result_types = Vec::new();
        if let Some(truthy) = Self::deferred_truthy_only(&left_type) {
            result_types.push(truthy);
        }
        result_types.push(right_type);
        let preserve_empty_array_shape = result_types.len() == 2
            && matches!(&result_types[1], Type::Tuple(elements) if elements.is_empty())
            && Self::is_tuple_shape_union(&result_types[0]);
        if preserve_empty_array_shape {
            Type::from_type_vec_preserve_short_circuit_array_shape(result_types)
        } else {
            Type::from_type_vec_preserve_untyped(result_types)
        }
    }

    pub(in crate::inference) fn infer_parentheses_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let paren = node.as_parentheses_node().expect("must be ParenthesesNode");
        if let Some(body) = paren.body() {
            self.infer_body_return_type(
                class_name,
                &body,
                parse_result,
                &mut scope.fork_for_branch(),
            )
        } else {
            Type::Nil
        }
    }

    pub(in crate::inference) fn infer_statements_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let statements = node.as_statements_node().expect("must be StatementsNode");
        self.infer_statements_return_type(class_name, &statements, parse_result, &mut scope.clone())
    }

    pub(in crate::inference) fn infer_return_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let return_node = node.as_return_node().expect("must be ReturnNode");
        self.infer_control_arguments_type(class_name, return_node.arguments(), parse_result, scope)
    }

    pub(in crate::inference) fn infer_while_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let while_node = node.as_while_node().expect("must be WhileNode");
        self.infer_loop_type(
            class_name,
            &while_node.predicate(),
            while_node.statements(),
            while_node.is_begin_modifier(),
            false,
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_until_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let until_node = node.as_until_node().expect("must be UntilNode");
        self.infer_loop_type(
            class_name,
            &until_node.predicate(),
            until_node.statements(),
            until_node.is_begin_modifier(),
            true,
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_splat_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let splat = node.as_splat_node().expect("must be SplatNode");
        if let Some(expr) = splat.expression() {
            let inner = self.infer_node_type(class_name, &expr, parse_result, scope);
            match inner {
                Type::Array(_) => inner,
                _ => Type::Array(Some(Box::new(inner))),
            }
        } else {
            Type::Untyped
        }
    }

    pub(in crate::inference) fn infer_forwarding_super_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let block_node = node
            .as_forwarding_super_node()
            .and_then(|forwarding_super| forwarding_super.block());
        if let Some(body) = self.active_method_body.as_mut() {
            body.has_super_call = true;
        }
        let call_has_block = block_node.is_some();
        let block =
            self.register_forwarding_super_call_site(class_name, scope, block_node, parse_result);
        let ty = self
            .resolve_super_call_return(
                class_name,
                scope,
                None,
                None,
                block.as_ref(),
                call_has_block,
            )
            .unwrap_or(Type::Untyped);
        self.push_super_hover_snapshot(class_name, node, scope, &ty);
        ty
    }

    pub(in crate::inference) fn infer_super_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let super_node = node.as_super_node().expect("must be SuperNode");
        if let Some(body) = self.active_method_body.as_mut() {
            body.has_super_call = true;
        }
        let explicit_empty = super_node.arguments().is_none()
            && Self::source_slice_contains_explicit_empty_super(
                parse_result.source(),
                super_node.location().start_offset(),
                super_node.location().end_offset(),
            );
        let block = if explicit_empty {
            // `super()` is an explicit zero-argument call; it must not
            // forward the child method's arguments to the parent.
            if super_node.block().is_some() {
                self.register_super_call_site(class_name, node, parse_result, scope)
            } else {
                None
            }
        } else if super_node.arguments().is_none() {
            self.register_forwarding_super_call_site(
                class_name,
                scope,
                super_node.block().and_then(|block| block.as_block_node()),
                parse_result,
            )
        } else {
            self.register_super_call_site(class_name, node, parse_result, scope)
        };
        let ty = self
            .resolve_super_call_return(
                class_name,
                scope,
                Some(node),
                Some(parse_result),
                block.as_ref(),
                super_node.block().is_some(),
            )
            .unwrap_or(Type::Untyped);
        self.push_super_hover_snapshot(class_name, node, scope, &ty);
        ty
    }

    pub(in crate::inference) fn infer_yield_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let yield_node = node.as_yield_node().expect("must be YieldNode");
        let mut arg_types = Vec::new();
        if let Some(args) = yield_node.arguments() {
            for arg in args.arguments().iter() {
                arg_types.push(self.infer_node_type(class_name, &arg, parse_result, scope));
            }
        }
        Type::BlockReturnRef
    }

    pub(in crate::inference) fn infer_pre_execution_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let pre_node = node
            .as_pre_execution_node()
            .expect("must be PreExecutionNode");
        if let Some(statements) = pre_node.statements() {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut scope.clone(),
            )
        } else {
            Type::Nil
        }
    }

    pub(in crate::inference) fn infer_post_execution_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let post_node = node
            .as_post_execution_node()
            .expect("must be PostExecutionNode");
        if let Some(statements) = post_node.statements() {
            self.infer_statements_return_type(
                class_name,
                &statements,
                parse_result,
                &mut scope.clone(),
            )
        } else {
            Type::Nil
        }
    }

    pub(in crate::inference) fn infer_break_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let break_node = node.as_break_node().expect("must be BreakNode");
        self.infer_control_arguments_type(class_name, break_node.arguments(), parse_result, scope)
    }

    pub(in crate::inference) fn infer_next_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let next_node = node.as_next_node().expect("must be NextNode");
        self.infer_control_arguments_type(class_name, next_node.arguments(), parse_result, scope)
    }
}
