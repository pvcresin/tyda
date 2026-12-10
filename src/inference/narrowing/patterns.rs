//! Pattern matching bindings and narrowing.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn range_endpoint_name(ty: &Type) -> Option<String> {
        match ty {
            Type::Nil => Some("nil".to_string()),
            Type::Union(parts) if parts.len() == 2 => {
                let mut inner = None;
                let mut saw_nil = false;
                for part in parts {
                    if matches!(part, Type::Nil) {
                        saw_nil = true;
                    } else {
                        inner = Self::range_endpoint_name(part);
                    }
                }
                if saw_nil {
                    inner.map(|inner| format!("{inner}?"))
                } else {
                    None
                }
            }
            other => Self::static_type_to_class_name(other),
        }
    }

    pub(in crate::inference) fn pattern_binding_type(
        subject_type: Option<&Type>,
        narrowed_type: Option<&Type>,
    ) -> Type {
        if let (Some(subject_type), Some(narrowed_type)) = (subject_type, narrowed_type) {
            let subject_has_more_shape = matches!(
                narrowed_type,
                Type::Array(Some(inner)) if **inner == Type::Untyped
            ) || matches!(
                narrowed_type,
                Type::Hash(Some(key), Some(value))
                    if **key == Type::Untyped && **value == Type::Untyped
            );
            if subject_has_more_shape && *subject_type != Type::Untyped {
                return subject_type.clone();
            }
        }
        if let Some(narrowed_type) = narrowed_type {
            return narrowed_type.clone();
        }
        if let Some(subject_type) = subject_type
            && *subject_type != Type::Untyped
        {
            return subject_type.clone();
        }
        Type::Untyped
    }

    fn pattern_array_item_binding_type(matched_type: &Type, index: usize) -> Type {
        match matched_type {
            Type::Tuple(elems) => elems.get(index).cloned().unwrap_or(Type::Untyped),
            Type::Array(Some(elem)) => *elem.clone(),
            _ => Type::PatternIndexRef(Box::new(matched_type.clone()), index),
        }
    }

    fn pattern_array_rest_binding_type(
        matched_type: &Type,
        start: usize,
        post_count: usize,
    ) -> Type {
        match matched_type {
            Type::Tuple(elems) => {
                let end = elems.len().saturating_sub(post_count);
                if start < end {
                    Type::Tuple(elems[start..end].to_vec())
                } else {
                    Type::Tuple(Vec::new())
                }
            }
            Type::Array(Some(elem)) => Type::Array(Some(Box::new(*elem.clone()))),
            _ => Type::PatternRestRef(Box::new(matched_type.clone())),
        }
    }

    fn pattern_hash_field_binding_type(matched_type: &Type, key: &RecordKey) -> Type {
        match matched_type {
            Type::Union(parts) => {
                let mut resolved: Vec<Type> = parts
                    .iter()
                    .map(|part| Self::pattern_hash_field_binding_type(part, key))
                    .collect();
                if resolved.iter().any(|ty| *ty != Type::Untyped) {
                    resolved.retain(|ty| *ty != Type::Untyped);
                }
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Record(fields) => fields
                .iter()
                .find(|field| field.key == *key)
                .map(|field| field.value.clone())
                .unwrap_or(Type::Untyped),
            Type::Hash(key_type, Some(value_type))
                if key_type
                    .as_deref()
                    .map(|key_type| Self::hash_key_type_matches_pattern(key_type, key))
                    .unwrap_or(true) =>
            {
                *value_type.clone()
            }
            _ => Type::PatternKeyRef(Box::new(matched_type.clone()), Box::new(key.clone())),
        }
    }

    fn pattern_hash_rest_binding_type(matched_type: &Type, matched_keys: &[RecordKey]) -> Type {
        match matched_type {
            Type::Union(parts) => {
                let mut resolved: Vec<Type> = parts
                    .iter()
                    .map(|part| Self::pattern_hash_rest_binding_type(part, matched_keys))
                    .collect();
                if resolved
                    .iter()
                    .any(|ty| !Self::is_generic_pattern_binding_placeholder(ty))
                {
                    resolved.retain(|ty| !Self::is_generic_pattern_binding_placeholder(ty));
                }
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .filter(|field| !matched_keys.contains(&field.key))
                    .cloned()
                    .collect(),
            ),
            Type::Hash(Some(key), Some(value)) => {
                Type::Hash(Some(Box::new(*key.clone())), Some(Box::new(*value.clone())))
            }
            _ => Type::PatternKeyRestRef(Box::new(matched_type.clone()), matched_keys.into()),
        }
    }

    fn hash_key_type_matches_pattern(key_type: &Type, key: &RecordKey) -> bool {
        match (key_type, key) {
            (Type::Untyped | Type::Top, _) => true,
            (Type::Symbol, RecordKey::Symbol(_)) => true,
            (Type::String, RecordKey::String(_)) => true,
            (Type::LiteralSymbol(expected), RecordKey::Symbol(actual)) => expected == actual,
            (Type::LiteralString(expected), RecordKey::String(actual)) => expected == actual,
            (Type::Union(parts), _) => parts
                .iter()
                .any(|part| Self::hash_key_type_matches_pattern(part, key)),
            _ => false,
        }
    }

    fn is_generic_pattern_binding_placeholder(ty: &Type) -> bool {
        matches!(ty, Type::Untyped)
            || matches!(ty, Type::Array(Some(inner)) if **inner == Type::Untyped)
            || matches!(
                ty,
                Type::Hash(Some(key), Some(value))
                    if **key == Type::Untyped && **value == Type::Untyped
            )
    }

    fn pattern_local_target_name(pattern: &Node<'_>) -> Option<String> {
        match pattern {
            Node::LocalVariableTargetNode { .. } => {
                let target = pattern.as_local_variable_target_node()?;
                Some(String::from_utf8_lossy(target.name().as_slice()).to_string())
            }
            Node::ImplicitNode { .. } => {
                let implicit = pattern.as_implicit_node()?;
                Self::pattern_local_target_name(&implicit.value())
            }
            Node::SplatNode { .. } => {
                let splat = pattern.as_splat_node()?;
                splat
                    .expression()
                    .and_then(|expr| Self::pattern_local_target_name(&expr))
            }
            Node::AssocSplatNode { .. } => {
                let assoc = pattern.as_assoc_splat_node()?;
                assoc
                    .value()
                    .and_then(|value| Self::pattern_local_target_name(&value))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn extract_pattern_narrowing(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        parse_result: &ParseResult<'_>,
        subject_type: Option<&Type>,
        scope: &Scope,
    ) -> Option<Type> {
        if matches!(
            pattern,
            Node::ArrayPatternNode { .. }
                | Node::FindPatternNode { .. }
                | Node::HashPatternNode { .. }
        ) {
            self.load_nested_capture_classes(pattern, subject_type);
        }
        match pattern {
            Node::IfNode { .. } => {
                let if_node = pattern.as_if_node()?;
                let statements = if_node.statements()?;
                let inner = statements.body().iter().last()?;
                let narrowed = self.extract_pattern_narrowing(
                    class_name,
                    &inner,
                    parse_result,
                    subject_type,
                    scope,
                );
                let mut guard_scope = scope.fork_for_branch();
                if let Some(subject_type) = subject_type {
                    let binding_type =
                        Self::pattern_binding_type(Some(subject_type), narrowed.as_ref());
                    self.bind_pattern_locals(&inner, &binding_type, &mut guard_scope);
                }
                self.infer_node_type(class_name, &if_node.predicate(), parse_result, &guard_scope);
                narrowed
            }
            Node::ConstantReadNode { .. } => {
                let c = pattern.as_constant_read_node()?;
                let target_path = String::from_utf8_lossy(c.name().as_slice()).to_string();
                let target_class =
                    self.pattern_class_target_name(class_name, &target_path, scope)?;
                Some(Self::class_name_to_type(&target_class))
            }
            Node::ConstantPathNode { .. } => {
                let target_path =
                    String::from_utf8_lossy(pattern.location().as_slice()).to_string();
                let target_class =
                    self.pattern_class_target_name(class_name, &target_path, scope)?;
                Some(Self::class_name_to_type(&target_class))
            }
            Node::ArrayPatternNode { .. } | Node::FindPatternNode { .. } => {
                Some(Type::Array(Some(Box::new(Type::Untyped))))
            }
            Node::HashPatternNode { .. } => Some(Type::Hash(
                Some(Box::new(Type::Untyped)),
                Some(Box::new(Type::Untyped)),
            )),
            Node::CapturePatternNode { .. } => {
                let capture = pattern.as_capture_pattern_node()?;
                self.extract_pattern_narrowing(
                    class_name,
                    &capture.value(),
                    parse_result,
                    subject_type,
                    scope,
                )
            }
            Node::PinnedVariableNode { .. } => {
                if !self.supports_pin_pattern() {
                    return None;
                }
                let pinned = pattern.as_pinned_variable_node()?;
                let var_name = Self::extract_local_var_name(&pinned.variable())?;
                scope.get(&var_name).cloned()
            }
            Node::PinnedExpressionNode { .. } => {
                if !self.supports_pin_pattern() {
                    return None;
                }
                let pinned = pattern.as_pinned_expression_node()?;
                Some(self.infer_node_type(class_name, &pinned.expression(), parse_result, scope))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn bind_condition_assignment_target(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        match predicate {
            Node::ParenthesesNode { .. } => {
                if let Some(paren) = predicate.as_parentheses_node()
                    && let Some(body) = paren.body()
                {
                    let inner = if let Some(stmts) = body.as_statements_node() {
                        stmts.body().iter().last()
                    } else {
                        Some(body)
                    };
                    if let Some(inner) = inner {
                        self.bind_condition_assignment_target(
                            class_name,
                            &inner,
                            parse_result,
                            scope,
                        );
                    }
                }
            }
            Node::AndNode { .. } => {
                if let Some(and_node) = predicate.as_and_node() {
                    self.bind_condition_assignment_target(
                        class_name,
                        &and_node.left(),
                        parse_result,
                        scope,
                    );
                }
            }
            Node::OrNode { .. } => {
                if let Some(or_node) = predicate.as_or_node() {
                    self.bind_condition_assignment_target(
                        class_name,
                        &or_node.left(),
                        parse_result,
                        scope,
                    );
                }
            }
            Node::LocalVariableWriteNode { .. } => {
                let write = predicate
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write.value(), parse_result, scope);
                scope.set(&name, value_type);
            }
            Node::MatchWriteNode { .. } => {
                let match_node = predicate
                    .as_match_write_node()
                    .expect("must be MatchWriteNode");
                for target in match_node.targets().iter() {
                    self.assign_multi_target(
                        class_name,
                        &target,
                        Self::nilable_string_type(),
                        parse_result,
                        scope,
                    );
                }
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn extract_and_assignment_projection(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<AndAssignmentProjection> {
        let and_node = predicate.as_and_node()?;
        let guard = and_node.left().as_local_variable_read_node()?;
        let assignment = and_node.right().as_local_variable_write_node()?;
        let guard_name = String::from_utf8_lossy(guard.name().as_slice()).to_string();
        let local_name = String::from_utf8_lossy(assignment.name().as_slice()).to_string();
        let guard_type = scope.get(&guard_name).cloned().unwrap_or(Type::Nil);
        let guard_truthy = Self::truthy_only(&guard_type);
        let guard_falsy = Self::falsy_only(&guard_type);
        if guard_truthy.is_none() && guard_falsy.is_none() {
            return None;
        }

        let (assigned_truthy, assigned_falsy) = if guard_truthy.is_some() {
            let mut value_scope = scope.fork_for_branch();
            self.apply_compound_branch_leaf(
                class_name,
                &and_node.left(),
                parse_result,
                scope,
                &mut value_scope,
                true,
            );
            let value_type =
                self.infer_node_type(class_name, &assignment.value(), parse_result, &value_scope);
            if matches!(value_type, Type::Bot) {
                return None;
            }
            let assigned_truthy = Self::truthy_only(&value_type);
            let assigned_falsy = Self::falsy_only(&value_type);
            if assigned_truthy.is_none() && assigned_falsy.is_none() {
                return None;
            }
            (assigned_truthy, assigned_falsy)
        } else {
            (None, None)
        };

        let then_ty = assigned_truthy.unwrap_or(Type::Bot);
        let mut else_types = Vec::new();
        if let Some(guard_falsy) = guard_falsy {
            let previous_type = if guard_name == local_name {
                guard_falsy
            } else {
                scope.get(&local_name).cloned().unwrap_or(Type::Nil)
            };
            else_types.push(previous_type);
        }
        if guard_truthy.is_some()
            && let Some(assigned_falsy) = assigned_falsy
        {
            else_types.push(assigned_falsy);
        }
        let else_ty = Self::merge_reachable_types(else_types);
        let truthiness = match (!matches!(then_ty, Type::Bot), !matches!(else_ty, Type::Bot)) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        };

        Some(AndAssignmentProjection {
            local_name,
            then_ty,
            else_ty,
            truthiness,
        })
    }

    /// Drops the union members a class pattern cannot match. A member is dropped only when both
    /// superclass chains are fully known, so this stays safe without loading more classes.
    fn narrow_union_to_class_pattern(&self, value_pattern: &Node<'_>, ty: Type) -> Type {
        let Type::Union(members) = &ty else {
            return ty;
        };
        let target = match value_pattern {
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                String::from_utf8_lossy(value_pattern.location().as_slice()).to_string()
            }
            _ => return ty,
        };
        let target = target.trim_start_matches("::");
        if self
            .registry
            .class_data_for(target)
            .is_none_or(|data| data.is_module)
        {
            return ty;
        }
        let Some(target_chain) = self.complete_superclass_chain(target) else {
            return ty;
        };
        let kept: Vec<Type> = members
            .iter()
            .filter(|member| {
                let Some(member_class) = self.type_to_class_name(member) else {
                    return true;
                };
                let Some(member_chain) = self.complete_superclass_chain(&member_class) else {
                    return true;
                };
                member_chain.iter().any(|name| name == target)
                    || target_chain.contains(&member_class)
            })
            .cloned()
            .collect();
        if kept.is_empty() || kept.len() == members.len() {
            return ty;
        }
        Type::from_type_vec(kept)
    }

    /// The class and its superclasses up to `BasicObject`, or `None` when part of it is not loaded.
    pub(in crate::inference) fn complete_superclass_chain(
        &self,
        class_name: &str,
    ) -> Option<Vec<String>> {
        let mut chain = vec![class_name.to_string()];
        let mut current = class_name.to_string();
        loop {
            if current == "BasicObject" {
                return Some(chain);
            }
            if self
                .registry
                .class_data_for(&current)
                .is_none_or(|data| data.is_module)
            {
                return None;
            }
            match self.registry.get_superclass(&current) {
                Some(superclass) => {
                    if chain.iter().any(|name| name == superclass) {
                        return None;
                    }
                    current = superclass.to_string();
                    chain.push(current.clone());
                }
                // A loaded class declared without a superclass inherits from `Object`.
                None => {
                    for implicit in ["Object", "BasicObject"] {
                        if !chain.iter().any(|name| name == implicit) {
                            chain.push(implicit.to_string());
                        }
                    }
                    return Some(chain);
                }
            }
        }
    }

    fn pattern_capture_bound_type(value_pattern: &Node<'_>, matched_type: &Type) -> Type {
        let pattern_ty = match value_pattern {
            Node::ConstantReadNode { .. } => value_pattern
                .as_constant_read_node()
                .map(|c| Self::class_name_to_type(&String::from_utf8_lossy(c.name().as_slice()))),
            Node::ConstantPathNode { .. } => Some(Self::class_name_to_type(
                &String::from_utf8_lossy(value_pattern.location().as_slice()),
            )),
            _ => None,
        };
        match pattern_ty {
            Some(ty)
                if Self::is_unresolved_receiver(matched_type)
                    || matches!(
                        matched_type,
                        Type::PatternIndexRef(..)
                            | Type::PatternRestRef(..)
                            | Type::PatternTrailingRef(..)
                            | Type::BlockYieldRef(..)
                            | Type::PatternKeyRef(..)
                            | Type::PatternKeyRestRef(..)
                    ) =>
            {
                ty
            }
            _ => matched_type.clone(),
        }
    }

    fn bind_pattern_locals_with_failure(
        &self,
        pattern: &Node<'_>,
        matched_type: &Type,
        possible_failure: bool,
        scope: &mut Scope,
    ) {
        let previous_locals = scope.locals.clone();
        let mut matched_scope = scope.clone();
        self.bind_pattern_locals(pattern, matched_type, &mut matched_scope);
        let mut changed_names: Vec<String> = Vec::new();
        previous_locals.diff(&matched_scope.locals, |name, _, matched| {
            if matched.is_some() {
                changed_names.push(name.to_string());
            }
        });

        for name in changed_names {
            let Some(matched_type) = matched_scope.get(&name).cloned() else {
                continue;
            };
            let output_type = if possible_failure {
                let failure_type = previous_locals.get(&name).cloned().unwrap_or(Type::Nil);
                matched_type.union_with(failure_type)
            } else {
                matched_type
            };
            scope.set(&name, output_type);
        }
    }

    /// Splits `pattern if guard` into the pattern, the guard, and the truthiness the guard needs.
    pub(in crate::inference) fn split_pattern_guard<'pr>(
        pattern: &Node<'pr>,
    ) -> Option<(Node<'pr>, Node<'pr>, bool)> {
        let (predicate, statements, required) = if let Some(if_node) = pattern.as_if_node() {
            (if_node.predicate(), if_node.statements(), true)
        } else {
            let unless_node = pattern.as_unless_node()?;
            (unless_node.predicate(), unless_node.statements(), false)
        };
        let inner = statements?.body().iter().last()?;
        Some((inner, predicate, required))
    }

    /// Evaluates an `in` guard against the arm's bindings. Unless the guard certainly passes,
    /// the captures stay bound for later arms. Returns whether the guard passes, if known.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn apply_case_in_guard(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        guard: &Node<'_>,
        required: bool,
        binding_type: &Type,
        subject_before_arm: Option<&Type>,
        parse_result: &ParseResult<'_>,
        branch_scope: &Scope,
        fallthrough: &mut Scope,
    ) -> Option<bool> {
        let guard_type = self.infer_node_type(class_name, guard, parse_result, branch_scope);
        let passes = self
            .branch_truthiness(class_name, guard, &guard_type, parse_result, branch_scope)
            .map(|truthy| truthy == required);
        if passes != Some(true) {
            let possible_failure = !subject_before_arm.is_some_and(|subject| {
                self.pattern_definitely_matches_subject(class_name, pattern, subject, fallthrough)
            });
            self.bind_pattern_locals_with_failure(
                pattern,
                binding_type,
                possible_failure,
                fallthrough,
            );
        }
        passes
    }

    pub(in crate::inference) fn bind_match_predicate_captures(
        &mut self,
        class_name: &str,
        match_node: &ruby_prism::MatchPredicateNode<'_>,
        outcome: ConditionOutcome,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let pattern = match_node.pattern();
        if outcome == ConditionOutcome::Falsy && !Self::pattern_can_fail_after_binding(&pattern) {
            return;
        }
        let subject_type =
            self.infer_node_type(class_name, &match_node.value(), parse_result, scope);
        let narrowed = self.extract_pattern_narrowing(
            class_name,
            &pattern,
            parse_result,
            Some(&subject_type),
            scope,
        );
        let binding_type = Self::pattern_binding_type(Some(&subject_type), narrowed.as_ref());
        let possible_failure = match outcome {
            ConditionOutcome::Truthy => false,
            ConditionOutcome::Falsy => true,
            ConditionOutcome::Either => {
                !self.pattern_definitely_matches_subject(class_name, &pattern, &subject_type, scope)
            }
        };
        self.bind_pattern_locals_with_failure(&pattern, &binding_type, possible_failure, scope);
    }

    /// A failed match leaves earlier captures of a composite pattern bound. A lone
    /// `Pattern => name` binds only after its value pattern succeeded.
    fn pattern_can_fail_after_binding(pattern: &Node<'_>) -> bool {
        matches!(
            pattern,
            Node::ArrayPatternNode { .. }
                | Node::FindPatternNode { .. }
                | Node::HashPatternNode { .. }
        )
    }

    pub(in crate::inference) fn pattern_definitely_matches_subject(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        subject_type: &Type,
        scope: &Scope,
    ) -> bool {
        if self
            .partition_case_pattern(class_name, pattern, Some(subject_type), scope)
            .is_some_and(|(matched, unmatched)| matched.is_some() && unmatched.is_none())
        {
            return true;
        }

        let (Node::ArrayPatternNode { .. }, Type::Tuple(elements)) = (pattern, subject_type) else {
            return false;
        };
        let Some(array) = pattern.as_array_pattern_node() else {
            return false;
        };
        let requireds: Vec<_> = array.requireds().iter().collect();
        let posts: Vec<_> = array.posts().iter().collect();
        let Some(minimum_length) = requireds.len().checked_add(posts.len()) else {
            return false;
        };
        let shape_matches = if array.rest().is_some() {
            elements.len() >= minimum_length
        } else {
            elements.len() == minimum_length
        };
        shape_matches
            && requireds
                .iter()
                .all(|node| Self::is_irrefutable_pattern(node))
            && posts.iter().all(|node| Self::is_irrefutable_pattern(node))
            && array
                .rest()
                .is_none_or(|rest| Self::is_irrefutable_pattern(&rest))
    }

    fn is_irrefutable_pattern(pattern: &Node<'_>) -> bool {
        match pattern {
            Node::LocalVariableTargetNode { .. } => true,
            Node::ImplicitNode { .. } => pattern
                .as_implicit_node()
                .is_some_and(|implicit| Self::is_irrefutable_pattern(&implicit.value())),
            Node::SplatNode { .. } => pattern.as_splat_node().is_some_and(|splat| {
                splat
                    .expression()
                    .is_none_or(|expression| Self::is_irrefutable_pattern(&expression))
            }),
            _ => false,
        }
    }

    pub(in crate::inference) fn bind_pattern_locals(
        &self,
        pattern: &Node<'_>,
        matched_type: &Type,
        scope: &mut Scope,
    ) {
        match pattern {
            Node::IfNode { .. } | Node::UnlessNode { .. } => {
                if let Some((inner, _, _)) = Self::split_pattern_guard(pattern) {
                    self.bind_pattern_locals(&inner, matched_type, scope);
                }
            }
            Node::LocalVariableTargetNode { .. } => {
                let target = pattern
                    .as_local_variable_target_node()
                    .expect("must be LocalVariableTargetNode");
                let name = String::from_utf8_lossy(target.name().as_slice()).to_string();
                scope.set(&name, matched_type.clone());
            }
            Node::CapturePatternNode { .. } => {
                let capture = pattern
                    .as_capture_pattern_node()
                    .expect("must be CapturePatternNode");
                let bound_ty = Self::pattern_capture_bound_type(&capture.value(), matched_type);
                let bound_ty = self.narrow_union_to_class_pattern(&capture.value(), bound_ty);
                self.bind_pattern_locals(&capture.value(), &bound_ty, scope);
                let target = capture.target();
                let name = String::from_utf8_lossy(target.name().as_slice()).to_string();
                scope.set(&name, bound_ty);
            }
            Node::ImplicitNode { .. } => {
                let implicit = pattern.as_implicit_node().expect("must be ImplicitNode");
                self.bind_pattern_locals(&implicit.value(), matched_type, scope);
            }
            Node::SplatNode { .. } => {
                let splat = pattern.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    self.bind_pattern_locals(&expr, matched_type, scope);
                }
            }
            Node::ArrayPatternNode { .. } => {
                let array = pattern
                    .as_array_pattern_node()
                    .expect("must be ArrayPatternNode");
                let requireds: Vec<_> = array.requireds().iter().collect();
                let posts: Vec<_> = array.posts().iter().collect();
                for (index, required) in requireds.iter().enumerate() {
                    let item_ty = Self::pattern_array_item_binding_type(matched_type, index);
                    self.bind_pattern_locals(required, &item_ty, scope);
                }
                if let Some(rest) = array.rest() {
                    let rest_ty = Self::pattern_array_rest_binding_type(
                        matched_type,
                        requireds.len(),
                        posts.len(),
                    );
                    self.bind_pattern_locals(&rest, &rest_ty, scope);
                }
                for (index, post) in posts.iter().enumerate() {
                    let post_index = requireds.len() + index;
                    let item_ty = Self::pattern_array_item_binding_type(matched_type, post_index);
                    self.bind_pattern_locals(post, &item_ty, scope);
                }
            }
            Node::FindPatternNode { .. } => {
                let find = pattern
                    .as_find_pattern_node()
                    .expect("must be FindPatternNode");
                let left = find.left();
                if let Some(expr) = left.expression() {
                    self.bind_pattern_locals(
                        &expr,
                        &Self::pattern_array_rest_binding_type(matched_type, 0, 0),
                        scope,
                    );
                }
                let elem_ty = match matched_type {
                    Type::Array(Some(elem)) => *elem.clone(),
                    Type::Tuple(elems) => Type::from_type_vec(elems.clone()),
                    _ => Type::PatternIndexRef(Box::new(matched_type.clone()), 0),
                };
                for required in find.requireds().iter() {
                    self.bind_pattern_locals(&required, &elem_ty, scope);
                }
                let right = find.right();
                self.bind_pattern_locals(
                    &right.as_node(),
                    &Self::pattern_array_rest_binding_type(matched_type, 0, 0),
                    scope,
                );
            }
            Node::HashPatternNode { .. } => {
                let hash = pattern
                    .as_hash_pattern_node()
                    .expect("must be HashPatternNode");
                let mut matched_keys = Vec::new();
                for elem in hash.elements().iter() {
                    match &elem {
                        Node::AssocNode { .. } => {
                            let assoc = elem.as_assoc_node().expect("must be AssocNode");
                            let value_ty = Self::pattern_record_key_from_node(&assoc.key())
                                .map(|key| {
                                    matched_keys.push(key.clone());
                                    Self::pattern_hash_field_binding_type(matched_type, &key)
                                })
                                .unwrap_or(Type::Untyped);
                            if let Some(name) = Self::pattern_local_target_name(&assoc.value()) {
                                scope.set(&name, value_ty);
                            } else {
                                self.bind_pattern_locals(&assoc.value(), &value_ty, scope);
                            }
                        }
                        Node::AssocSplatNode { .. } => {
                            let assoc = elem.as_assoc_splat_node().expect("must be AssocSplatNode");
                            if let Some(value) = assoc.value() {
                                let rest_ty = Self::pattern_hash_rest_binding_type(
                                    matched_type,
                                    &matched_keys,
                                );
                                if let Some(name) = Self::pattern_local_target_name(&value) {
                                    scope.set(&name, rest_ty);
                                } else {
                                    self.bind_pattern_locals(&value, &rest_ty, scope);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(rest) = hash.rest() {
                    let rest_ty = Self::pattern_hash_rest_binding_type(matched_type, &matched_keys);
                    if let Some(name) = Self::pattern_local_target_name(&rest) {
                        scope.set(&name, rest_ty);
                    } else {
                        self.bind_pattern_locals(&rest, &rest_ty, scope);
                    }
                }
            }
            Node::AssocSplatNode { .. } => {
                let assoc = pattern
                    .as_assoc_splat_node()
                    .expect("must be AssocSplatNode");
                if let Some(value) = assoc.value() {
                    self.bind_pattern_locals(&value, matched_type, scope);
                }
            }
            _ => {}
        }
    }
}
