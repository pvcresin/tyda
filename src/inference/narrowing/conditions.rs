//! Narrowing from `if` / `unless` conditions and their combinations.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn subtract_narrowed_union_parts(
        current: &Type,
        narrow_ty: &Type,
    ) -> Option<Type> {
        let Type::Union(current_parts) = current else {
            return None;
        };
        let narrowed_parts: HashSet<Type> = match narrow_ty {
            Type::Union(parts) => parts.iter().cloned().collect(),
            other => std::iter::once(other.clone()).collect(),
        };
        let remaining: Vec<Type> = current_parts
            .iter()
            .filter(|part| !narrowed_parts.contains(*part))
            .cloned()
            .collect();
        match remaining.len() {
            0 => None,
            1 => remaining.into_iter().next(),
            _ => Some(Type::from_type_vec_preserve_untyped(remaining)),
        }
    }

    fn union_option_types(left: Option<Type>, right: Option<Type>) -> Option<Type> {
        match (left, right) {
            (Some(a), Some(b)) => Some(a.union_with(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    fn intersect_option_types(left: Option<Type>, right: Option<Type>) -> Option<Type> {
        match (left, right) {
            (Some(a), Some(b)) => Self::intersect_types(&a, &b),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    fn intersect_types(left: &Type, right: &Type) -> Option<Type> {
        let left_parts = match left {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        let right_parts = match right {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        let kept: Vec<Type> = left_parts
            .into_iter()
            .filter(|left_part| right_parts.iter().any(|right_part| left_part == right_part))
            .collect();
        match kept.len() {
            0 => None,
            1 => kept.into_iter().next(),
            _ => Some(Type::from_type_vec(kept)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_compound_condition_narrowing(
        &mut self,
        class_name: &str,
        left: &Node<'_>,
        right: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        allow_pattern_matching: bool,
        is_and: bool,
    ) -> Option<CondNarrowing> {
        let left = self.extract_condition_narrowing(
            class_name,
            left,
            parse_result,
            scope,
            allow_pattern_matching,
        );
        let right = self.extract_condition_narrowing(
            class_name,
            right,
            parse_result,
            scope,
            allow_pattern_matching,
        );
        match (left, right) {
            (None, None) => None,
            (Some(only), None) | (None, Some(only)) => Some(CondNarrowing {
                subject: only.subject,
                then_ty: if is_and { only.then_ty } else { None },
                else_ty: if is_and { None } else { only.else_ty },
            }),
            (Some(left), Some(right)) if left.subject == right.subject => {
                if is_and {
                    Some(CondNarrowing {
                        subject: left.subject,
                        then_ty: Self::intersect_option_types(left.then_ty, right.then_ty),
                        else_ty: None,
                    })
                } else {
                    Some(CondNarrowing {
                        subject: left.subject,
                        then_ty: Self::union_option_types(left.then_ty, right.then_ty),
                        else_ty: Self::intersect_option_types(left.else_ty, right.else_ty),
                    })
                }
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_type_test_target_name(
        &mut self,
        target: &Node<'_>,
        class_context: &str,
    ) -> Option<String> {
        match target {
            Node::ConstantReadNode { .. } => {
                let constant = target.as_constant_read_node()?;
                let constant_name = String::from_utf8_lossy(constant.name().as_slice());
                match self.resolve_constant_type_in_scope(&constant_name, class_context) {
                    Type::Singleton(target_name) => Some(target_name.to_string()),
                    _ => None,
                }
            }
            Node::ConstantPathNode { .. } => {
                let target_path = String::from_utf8_lossy(target.location().as_slice()).to_string();
                if let Type::Singleton(target) =
                    self.resolve_constant_type_in_scope(&target_path, class_context)
                {
                    return Some(target.to_string());
                }
                if target_path.starts_with("::") {
                    return None;
                }

                let raw_path = target_path.trim_scope_prefix().to_string();
                if raw_path.is_empty() || raw_path == "Unknown" {
                    return None;
                }
                self.ensure_class_available(&raw_path);
                if Self::is_real_class_data(&self.registry, &raw_path) {
                    return None;
                }
                Some(raw_path)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn extract_condition_narrowing(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        allow_pattern_matching: bool,
    ) -> Option<CondNarrowing> {
        match predicate {
            Node::ParenthesesNode { .. } => {
                let paren = predicate.as_parentheses_node()?;
                let body = paren.body()?;
                let inner = if let Some(stmts) = body.as_statements_node() {
                    stmts.body().iter().last()?
                } else {
                    body
                };
                self.extract_condition_narrowing(
                    class_name,
                    &inner,
                    parse_result,
                    scope,
                    allow_pattern_matching,
                )
            }
            Node::CallNode { .. } => {
                let call = predicate.as_call_node()?;
                let method = String::from_utf8_lossy(call.name().as_slice()).to_string();
                if call.receiver().is_none() || is_self_reader_call(&call) {
                    if !is_self_reader_call(&call)
                        || !self.self_call_is_narrowable(
                            class_name,
                            scope.singleton_dispatch,
                            &method,
                        )
                    {
                        return None;
                    }
                    let subject = NarrowSubject::SelfMethod(method);
                    let current = self.resolve_subject_input_type(class_name, scope, &subject)?;
                    let truthy = Self::truthy_only(&current)?;
                    return Some(
                        self.narrowing_with_default_negation(class_name, scope, subject, truthy),
                    );
                }
                let receiver = call.receiver()?;

                // The condition walk already observed the read; this query sees it again.
                let observations = self.suspend_source_observations();
                let hash_key_subject = self
                    .truthy_hash_key_subject(class_name, &call, parse_result, scope)
                    .map(|subject| {
                        (
                            subject,
                            self.infer_node_type(class_name, predicate, parse_result, scope),
                        )
                    });
                self.resume_source_observations(observations);
                if let Some(((receiver_name, key), current)) = hash_key_subject {
                    return Some(CondNarrowing {
                        subject: NarrowSubject::HashKey(receiver_name, key),
                        then_ty: Self::truthy_only(&current),
                        else_ty: None,
                    });
                }

                if let Some(key) = const_index_fact_key(predicate).or_else(|| {
                    local_reader_fact_key(predicate).filter(|_| {
                        self.is_attribute_reader_call(
                            class_name,
                            &receiver,
                            &method,
                            parse_result,
                            scope,
                        )
                    })
                }) {
                    let current = self.infer_node_type(class_name, predicate, parse_result, scope);
                    return Some(CondNarrowing {
                        subject: NarrowSubject::SourceRead(key),
                        then_ty: Self::truthy_only(&current),
                        else_ty: Self::falsy_only(&current),
                    });
                }

                if method == "!" {
                    let inner = self.extract_condition_narrowing(
                        class_name,
                        &receiver,
                        parse_result,
                        scope,
                        allow_pattern_matching,
                    )?;
                    return Some(CondNarrowing {
                        subject: inner.subject,
                        then_ty: inner.else_ty,
                        else_ty: inner.then_ty,
                    });
                }

                if call.is_safe_navigation() {
                    let subject = Self::extract_narrow_subject_in_scope(&receiver, scope)?;
                    let current = self.resolve_subject_input_type(class_name, scope, &subject)?;
                    return Some(CondNarrowing {
                        subject,
                        then_ty: Self::non_nil_subject_type(&current),
                        else_ty: Some(current),
                    });
                }

                match method.as_str() {
                    "==" | "!=" => {
                        let Some((var, ty)) = self.extract_equality_condition_narrowing(
                            class_name,
                            &call,
                            method.as_str(),
                            parse_result,
                            scope,
                        ) else {
                            let first_arg = call.arguments()?.arguments().iter().next()?;
                            if matches!(
                                Self::literal_singleton_type_from_node(&first_arg)?,
                                Type::Nil
                            ) {
                                return None;
                            }
                            // `nil == literal` is false, so a true `==` proves a non-nil result.
                            return self.safe_navigation_receiver_narrowing(
                                class_name,
                                &receiver,
                                scope,
                                method == "==",
                            );
                        };
                        Some(self.narrowing_with_default_negation(
                            class_name,
                            scope,
                            NarrowSubject::Local(var),
                            ty,
                        ))
                    }
                    "is_a?" | "kind_of?" => {
                        let subject = Self::extract_narrow_subject_in_scope(&receiver, scope)?;
                        let args = call.arguments()?;
                        let first_arg = args.arguments().iter().next()?;
                        let target_name = match &first_arg {
                            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                                self.resolve_type_test_target_name(&first_arg, class_name)?
                            }
                            _ => return None,
                        };
                        let current = self
                            .resolve_subject_input_type(class_name, scope, &subject)
                            .or_else(|| Self::uncollected_ivar_type(&subject, scope))?;
                        let has_override = self.type_has_known_source_instance_method_override(
                            &current, &method, scope,
                        ) || (Self::type_has_unknown_class_member(&current)
                            && self.unknown_receiver_method_may_be_overridden(&method, scope));
                        if has_override {
                            return None;
                        }
                        self.ensure_external_class(&target_name);
                        let target_is_module = self
                            .registry
                            .class_data_for(&target_name)
                            .is_some_and(|data| data.is_module);
                        let narrowed = self.narrow_type_by_kind_of(&current, &target_name);
                        if target_is_module {
                            let narrowed = narrowed?;
                            if narrowed == current {
                                return None;
                            }
                            return Some(self.narrowing_with_default_negation(
                                class_name, scope, subject, narrowed,
                            ));
                        }
                        match narrowed {
                            Some(narrowed) if narrowed != current => {
                                Some(self.narrowing_with_default_negation(
                                    class_name, scope, subject, narrowed,
                                ))
                            }
                            Some(_)
                                if matches!(current, Type::ParamRef(_))
                                    || Self::contains_unresolved_ref(&current) =>
                            {
                                let narrowed = Self::class_name_to_type(&target_name);
                                Some(self.narrowing_with_default_negation(
                                    class_name, scope, subject, narrowed,
                                ))
                            }
                            Some(_) => None,
                            None if self.type_definitely_disjoint_from_kind_of_target(
                                &current,
                                &target_name,
                            ) =>
                            {
                                Some(CondNarrowing {
                                    subject,
                                    then_ty: Some(Type::Bot),
                                    else_ty: Some(current),
                                })
                            }
                            None => None,
                        }
                    }
                    "===" => self.extract_class_case_equality_narrowing(class_name, &call, scope),
                    "instance_of?" => {
                        let subject = Self::extract_narrow_subject_in_scope(&receiver, scope)?;
                        let args = call.arguments()?;
                        let first_arg = args.arguments().iter().next()?;
                        let target_class = match &first_arg {
                            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                                self.resolve_type_test_target_name(&first_arg, class_name)?
                            }
                            _ => return None,
                        };
                        // instance_of? on a module (e.g. a namespace reference) can't be narrowed
                        // to a class, so we don't narrow it.
                        self.ensure_external_class(&target_class);
                        let target_is_module = self
                            .registry
                            .class_data_for(&target_class)
                            .is_some_and(|data| data.is_module);
                        if target_is_module {
                            return None;
                        }
                        let current =
                            self.resolve_subject_input_type(class_name, scope, &subject)?;
                        if self.type_has_source_instance_method_override(
                            &current,
                            "instance_of?",
                            scope,
                        ) || (Self::type_has_unknown_class_member(&current)
                            && self
                                .unknown_receiver_method_may_be_overridden("instance_of?", scope))
                        {
                            return None;
                        }
                        if self.type_definitely_not_instance_of_target(&current, &target_class) {
                            return Some(CondNarrowing {
                                subject,
                                then_ty: Some(Type::Bot),
                                else_ty: Some(current),
                            });
                        }
                        Some(self.narrowing_with_default_negation(
                            class_name,
                            scope,
                            subject,
                            Self::class_name_to_type(&target_class),
                        ))
                    }
                    "even?" | "odd?" => {
                        let var_name = Self::extract_local_var_name_in_scope(&receiver, scope)?;
                        let current = self.resolve_narrowing_input_type(
                            class_name,
                            scope,
                            scope.get(&var_name)?,
                        );
                        let narrowed = Self::filter_integer_parity(&current, method == "even?")?;
                        Some(self.narrowing_with_default_negation(
                            class_name,
                            scope,
                            NarrowSubject::Local(var_name),
                            narrowed,
                        ))
                    }
                    "nil?" => {
                        let Some(subject) = Self::extract_narrow_subject_in_scope(&receiver, scope)
                        else {
                            return self.safe_navigation_receiver_narrowing(
                                class_name, &receiver, scope, false,
                            );
                        };
                        Some(self.narrowing_with_default_negation(
                            class_name,
                            scope,
                            subject,
                            Type::Nil,
                        ))
                    }
                    "exist?" => {
                        let receiver_type =
                            self.infer_node_type(class_name, &receiver, parse_result, scope);
                        let receiver_class = self.type_to_class_name(&receiver_type)?;
                        if Self::class_type_base_name(&receiver_class) != "File" {
                            return None;
                        }
                        let args = call.arguments()?;
                        let path_node = args.arguments().iter().next()?;
                        let subject = Self::extract_narrow_subject_in_scope(&path_node, scope)?;
                        let current =
                            self.resolve_subject_input_type(class_name, scope, &subject)?;
                        // File.exist? raises for nil, so a true result proves the path is non-nil.
                        let path_type = if Self::contains_unresolved_ref(&current) {
                            Type::project_non_nil(&current)
                        } else {
                            Self::remove_nil(&current)
                        };
                        Some(CondNarrowing {
                            subject,
                            then_ty: Some(path_type),
                            else_ty: None,
                        })
                    }
                    "present?" | "presence" => {
                        let subject = Self::extract_narrow_subject_in_scope(&receiver, scope)?;
                        let current =
                            self.resolve_subject_input_type(class_name, scope, &subject)?;
                        Some(CondNarrowing {
                            subject,
                            then_ty: Some(Self::truthy_only(&current).unwrap_or(Type::Bot)),
                            else_ty: Some(Self::blank_only(&current).unwrap_or(Type::Bot)),
                        })
                    }
                    "blank?" => {
                        let subject = Self::extract_narrow_subject_in_scope(&receiver, scope)?;
                        let current =
                            self.resolve_subject_input_type(class_name, scope, &subject)?;
                        Some(CondNarrowing {
                            subject,
                            then_ty: Some(Self::blank_only(&current).unwrap_or(Type::Bot)),
                            else_ty: Some(Self::truthy_only(&current).unwrap_or(Type::Bot)),
                        })
                    }
                    "respond_to?" => {
                        let (var, then_ty, else_ty) = self.extract_respond_to_condition_narrowing(
                            class_name,
                            &call,
                            parse_result,
                            scope,
                        )?;
                        Some(CondNarrowing {
                            subject: NarrowSubject::Local(var),
                            then_ty: Some(then_ty),
                            else_ty: Some(else_ty),
                        })
                    }
                    "key?" | "has_key?" | "include?" | "member?" => {
                        let (var, ty) = self.extract_record_key_condition_narrowing(
                            class_name,
                            &call,
                            parse_result,
                            scope,
                        )?;
                        Some(self.narrowing_with_default_negation(
                            class_name,
                            scope,
                            NarrowSubject::Local(var),
                            ty,
                        ))
                    }
                    _ => self.extract_predicate_method_narrowing(class_name, &call, scope),
                }
            }
            Node::AndNode { .. } => {
                let and_node = predicate.as_and_node()?;
                self.merge_compound_condition_narrowing(
                    class_name,
                    &and_node.left(),
                    &and_node.right(),
                    parse_result,
                    scope,
                    allow_pattern_matching,
                    true,
                )
            }
            Node::OrNode { .. } => {
                let or_node = predicate.as_or_node()?;
                self.merge_compound_condition_narrowing(
                    class_name,
                    &or_node.left(),
                    &or_node.right(),
                    parse_result,
                    scope,
                    allow_pattern_matching,
                    false,
                )
            }
            Node::LocalVariableReadNode { .. } => {
                let read = predicate.as_local_variable_read_node()?;
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let current =
                    self.resolve_narrowing_input_type(class_name, scope, scope.get(&name)?);
                Some(CondNarrowing {
                    subject: NarrowSubject::Local(name),
                    then_ty: Self::truthy_only(&current),
                    else_ty: Self::falsy_only(&current),
                })
            }
            Node::InstanceVariableReadNode { .. } => {
                let read = predicate.as_instance_variable_read_node()?;
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let current = if let Some(current) = scope
                    .self_facts
                    .get(&name)
                    .filter(|ty| !Self::contains_unresolved_ref(ty))
                {
                    current.clone()
                } else {
                    let subject = NarrowSubject::Ivar(name.clone());
                    let current = self.resolve_subject_input_type(class_name, scope, &subject)?;
                    if Self::node_truthiness(&current).is_some()
                        && self.ivar_written_in_another_method(class_name, scope, &name)
                    {
                        // Writers in other methods may still widen the type, so project at resolution time.
                        Type::IvarRef(Sym::new(&name))
                    } else {
                        current
                    }
                };
                let subject = NarrowSubject::Ivar(name);
                Some(CondNarrowing {
                    subject,
                    then_ty: Some(Self::truthy_only(&current).unwrap_or(Type::Bot)),
                    else_ty: Some(Self::falsy_only(&current).unwrap_or(Type::Bot)),
                })
            }
            Node::LocalVariableWriteNode { .. } => {
                let write = predicate.as_local_variable_write_node()?;
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let current =
                    self.resolve_narrowing_input_type(class_name, scope, scope.get(&name)?);
                Some(CondNarrowing {
                    subject: NarrowSubject::Local(name),
                    then_ty: Self::truthy_only(&current),
                    else_ty: Self::falsy_only(&current),
                })
            }
            Node::MatchPredicateNode { .. } => {
                if !allow_pattern_matching {
                    return None;
                }
                let match_node = predicate.as_match_predicate_node()?;
                let var_name = Self::extract_local_var_name_in_scope(&match_node.value(), scope)?;
                let subject_type = scope.get(&var_name);
                let narrow_ty = self.extract_pattern_narrowing(
                    class_name,
                    &match_node.pattern(),
                    parse_result,
                    subject_type,
                    scope,
                )?;
                let definitely_matches = subject_type.is_some_and(|subject_type| {
                    self.pattern_definitely_matches_subject(
                        class_name,
                        &match_node.pattern(),
                        subject_type,
                        scope,
                    )
                });
                let mut narrowing = self.narrowing_with_default_negation(
                    class_name,
                    scope,
                    NarrowSubject::Local(var_name),
                    narrow_ty,
                );
                if definitely_matches {
                    narrowing.else_ty = Some(Type::Bot);
                }
                Some(narrowing)
            }
            _ => None,
        }
    }

    fn type_definitely_not_instance_of_target(&mut self, ty: &Type, target_name: &str) -> bool {
        if matches!(ty, Type::Untyped | Type::Top | Type::Todo)
            || Self::type_contains_untyped(ty)
            || Self::contains_unresolved_ref(ty)
        {
            return false;
        }
        match ty {
            Type::Union(parts) => {
                !parts.is_empty()
                    && parts
                        .iter()
                        .all(|part| self.type_definitely_not_instance_of_target(part, target_name))
            }
            Type::Singleton(_) => false,
            _ => {
                let Some(class_name) = self.type_to_class_name(ty) else {
                    return false;
                };
                if self.registry.class_data_for(&class_name).is_none() {
                    self.ensure_class_available(&class_name);
                }
                if self.registry.class_data_for(target_name).is_none() {
                    self.ensure_class_available(target_name);
                }
                if self.registry.class_data_for(&class_name).is_none()
                    || self.registry.class_data_for(target_name).is_none()
                {
                    return false;
                }
                self.class_kind_of_target_relation(target_name, &class_name) == Some(false)
            }
        }
    }

    fn type_definitely_disjoint_from_kind_of_target(
        &mut self,
        ty: &Type,
        target_name: &str,
    ) -> bool {
        if matches!(
            ty,
            Type::Untyped | Type::Top | Type::Todo | Type::ParamRef(_)
        ) || Self::contains_unresolved_ref(ty)
        {
            return false;
        }
        match ty {
            Type::Union(parts) => {
                !parts.is_empty()
                    && parts.iter().all(|part| {
                        self.type_definitely_disjoint_from_kind_of_target(part, target_name)
                    })
            }
            Type::Singleton(_) => false,
            _ => {
                let Some(class_name) = self.type_to_class_name(ty) else {
                    return false;
                };
                if self.registry.class_data_for(&class_name).is_none() {
                    self.ensure_class_available(&class_name);
                }
                if self.registry.class_data_for(target_name).is_none() {
                    self.ensure_class_available(target_name);
                }
                if self.registry.class_data_for(&class_name).is_none()
                    || self.registry.class_data_for(target_name).is_none()
                {
                    return false;
                }
                self.class_kind_of_target_relation(&class_name, target_name) == Some(false)
                    && self.class_kind_of_target_relation(target_name, &class_name) == Some(false)
            }
        }
    }

    pub(in crate::inference) fn extract_class_case_equality_narrowing(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        scope: &Scope,
    ) -> Option<CondNarrowing> {
        let receiver = call.receiver()?;
        if !matches!(
            &receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return None;
        }
        let mut args = call.arguments()?.arguments().iter();
        let subject_node = args.next()?;
        if args.next().is_some() {
            return None;
        }
        let subject = Self::extract_narrow_subject_in_scope(&subject_node, scope)?;
        let current = self.resolve_subject_input_type(class_name, scope, &subject)?;

        let receiver_name = String::from_utf8_lossy(receiver.location().as_slice());
        let Type::Singleton(target_name) =
            self.resolve_constant_type_in_scope(&receiver_name, class_name)
        else {
            return None;
        };
        let target_name = target_name.to_string();

        if !self.uses_standard_class_case_equality_in_scope(&target_name, scope) {
            let guard = self.source_case_equality_guard(&target_name, &current, scope)?;
            return Some(CondNarrowing { subject, ..guard });
        }
        if self
            .registry
            .class_data_for(&target_name)
            .is_none_or(|class| class.is_module)
        {
            return None;
        }

        if let Some(narrowed) = self.narrow_type_by_kind_of(&current, &target_name) {
            if narrowed == current {
                return None;
            }
            return Some(
                self.narrowing_with_default_negation(class_name, scope, subject, narrowed),
            );
        }

        self.type_definitely_disjoint_from_kind_of_target(&current, &target_name)
            .then_some(CondNarrowing {
                subject,
                then_ty: Some(Type::Bot),
                else_ty: Some(current),
            })
    }

    pub(in crate::inference) fn apply_compound_branch_narrowings(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        base_scope: &Scope,
        target_scope: &mut Scope,
        is_true_branch: bool,
    ) {
        self.apply_array_element_guard(
            class_name,
            predicate,
            parse_result,
            base_scope,
            target_scope,
            is_true_branch,
        );
        if is_true_branch
            && let Some((key, element_type)) = self.array_guard_fact_from_conjunction(
                class_name,
                predicate,
                parse_result,
                base_scope,
            )
        {
            target_scope.set_array_first_fact(key, element_type);
        }
        match predicate {
            Node::ParenthesesNode { .. } => self.apply_compound_branch_leaf(
                class_name,
                predicate,
                parse_result,
                base_scope,
                target_scope,
                is_true_branch,
            ),
            Node::CallNode { .. } => {
                if is_true_branch {
                    self.apply_source_predicate_effect(class_name, predicate, target_scope);
                } else if let Some(operand) = Self::negated_operand(predicate) {
                    self.apply_source_predicate_effect(class_name, &operand, target_scope);
                }
            }
            Node::AndNode { .. } if is_true_branch => {
                if let Some(and_node) = predicate.as_and_node() {
                    self.apply_compound_branch_leaf(
                        class_name,
                        &and_node.left(),
                        parse_result,
                        base_scope,
                        target_scope,
                        true,
                    );
                    self.apply_compound_branch_leaf(
                        class_name,
                        &and_node.right(),
                        parse_result,
                        base_scope,
                        target_scope,
                        true,
                    );
                }
            }
            Node::OrNode { .. } if !is_true_branch => {
                if let Some(or_node) = predicate.as_or_node() {
                    self.apply_compound_branch_leaf(
                        class_name,
                        &or_node.left(),
                        parse_result,
                        base_scope,
                        target_scope,
                        false,
                    );
                    self.apply_compound_branch_leaf(
                        class_name,
                        &or_node.right(),
                        parse_result,
                        base_scope,
                        target_scope,
                        false,
                    );
                }
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn apply_compound_branch_leaf(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        base_scope: &Scope,
        target_scope: &mut Scope,
        is_true_branch: bool,
    ) {
        if let Some(paren) = predicate.as_parentheses_node()
            && let Some(body) = paren.body()
        {
            let inner = if let Some(stmts) = body.as_statements_node() {
                stmts.body().iter().last()
            } else {
                Some(body)
            };
            if let Some(inner) = inner {
                self.apply_compound_branch_leaf(
                    class_name,
                    &inner,
                    parse_result,
                    base_scope,
                    target_scope,
                    is_true_branch,
                );
            }
            return;
        }
        if let Some(call) = predicate.as_call_node() {
            let method = String::from_utf8_lossy(call.name().as_slice());
            if method == "!"
                && let Some(receiver) = call.receiver()
            {
                self.apply_compound_branch_leaf(
                    class_name,
                    &receiver,
                    parse_result,
                    base_scope,
                    target_scope,
                    !is_true_branch,
                );
                return;
            }
        }
        match predicate {
            Node::AndNode { .. } if is_true_branch => {
                if let Some(n) = predicate.as_and_node() {
                    self.apply_compound_branch_leaf(
                        class_name,
                        &n.left(),
                        parse_result,
                        base_scope,
                        target_scope,
                        true,
                    );
                    self.apply_compound_branch_leaf(
                        class_name,
                        &n.right(),
                        parse_result,
                        base_scope,
                        target_scope,
                        true,
                    );
                }
                return;
            }
            Node::OrNode { .. } if !is_true_branch => {
                if let Some(n) = predicate.as_or_node() {
                    self.apply_compound_branch_leaf(
                        class_name,
                        &n.left(),
                        parse_result,
                        base_scope,
                        target_scope,
                        false,
                    );
                    self.apply_compound_branch_leaf(
                        class_name,
                        &n.right(),
                        parse_result,
                        base_scope,
                        target_scope,
                        false,
                    );
                }
                return;
            }
            _ => {}
        }
        if is_true_branch {
            self.apply_source_predicate_effect(class_name, predicate, target_scope);
        }
        let Some(narrowing) = self.extract_condition_narrowing(
            class_name,
            predicate,
            parse_result,
            base_scope,
            self.supports_pattern_matching(),
        ) else {
            return;
        };
        let applied = if is_true_branch {
            narrowing.then_ty
        } else {
            narrowing.else_ty
        };
        if let Some(ty) = applied {
            target_scope.narrow_subject(&narrowing.subject, ty);
        }
    }

    pub(in crate::inference) fn condition_has_flow_effects(node: &Node<'_>) -> bool {
        match node {
            Node::MatchPredicateNode { .. } | Node::LocalVariableWriteNode { .. } => true,
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|paren| paren.body())
                .is_some_and(|body| Self::condition_has_flow_effects(&body)),
            Node::StatementsNode { .. } => node.as_statements_node().is_some_and(|statements| {
                statements
                    .body()
                    .iter()
                    .any(|statement| Self::condition_has_flow_effects(&statement))
            }),
            Node::AndNode { .. } => node.as_and_node().is_some_and(|and_node| {
                Self::condition_has_flow_effects(&and_node.left())
                    || Self::condition_has_flow_effects(&and_node.right())
            }),
            Node::OrNode { .. } => node.as_or_node().is_some_and(|or_node| {
                Self::condition_has_flow_effects(&or_node.left())
                    || Self::condition_has_flow_effects(&or_node.right())
            }),
            Node::CallNode { .. } => Self::negated_operand(node)
                .is_some_and(|operand| Self::condition_has_flow_effects(&operand)),
            _ => false,
        }
    }

    pub(in crate::inference) fn condition_has_pattern_capture(node: &Node<'_>) -> bool {
        match node {
            Node::MatchPredicateNode { .. } => true,
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|paren| paren.body())
                .is_some_and(|body| Self::condition_has_pattern_capture(&body)),
            Node::StatementsNode { .. } => node.as_statements_node().is_some_and(|statements| {
                statements
                    .body()
                    .iter()
                    .any(|statement| Self::condition_has_pattern_capture(&statement))
            }),
            Node::AndNode { .. } => node.as_and_node().is_some_and(|and_node| {
                Self::condition_has_pattern_capture(&and_node.left())
                    || Self::condition_has_pattern_capture(&and_node.right())
            }),
            Node::OrNode { .. } => node.as_or_node().is_some_and(|or_node| {
                Self::condition_has_pattern_capture(&or_node.left())
                    || Self::condition_has_pattern_capture(&or_node.right())
            }),
            Node::CallNode { .. } => Self::negated_operand(node)
                .is_some_and(|operand| Self::condition_has_pattern_capture(&operand)),
            _ => false,
        }
    }

    pub(in crate::inference) fn negated_operand<'pr>(node: &Node<'pr>) -> Option<Node<'pr>> {
        let call = node.as_call_node()?;
        if call.name().as_slice() == b"!" && call.arguments().is_none() {
            call.receiver()
        } else {
            None
        }
    }

    /// Applies the local bindings a condition leaves behind when evaluation reaches `outcome`.
    /// Only the operands that ran on that path contribute: `a && b` is falsy either through
    /// `a` alone or through `a` then `b`, and those two paths are joined.
    pub(in crate::inference) fn apply_condition_effects(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        outcome: ConditionOutcome,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if outcome == ConditionOutcome::Truthy {
            if let Some(required) = Self::truthy_predicate_regexp_captures(node) {
                scope.regexp_match_captures = true;
                scope.regexp_required_captures = required;
            } else if Self::predicate_matches_interpolated_regexp(node) {
                // The groups of an interpolated pattern are not known, so captures stay unknown.
                scope.regexp_match_captures = false;
                scope.regexp_required_captures = 0;
            }
        }
        if !Self::condition_has_flow_effects(node) {
            return;
        }
        match node {
            Node::ParenthesesNode { .. } => {
                if let Some(body) = node.as_parentheses_node().and_then(|paren| paren.body()) {
                    self.apply_condition_effects(class_name, &body, outcome, parse_result, scope);
                }
            }
            Node::StatementsNode { .. } => {
                let Some(statements) = node.as_statements_node() else {
                    return;
                };
                let mut body = statements.body().iter().peekable();
                while let Some(statement) = body.next() {
                    if body.peek().is_some() {
                        self.process_statement(class_name, &statement, parse_result, scope);
                    } else {
                        self.apply_condition_effects(
                            class_name,
                            &statement,
                            outcome,
                            parse_result,
                            scope,
                        );
                    }
                }
            }
            Node::AndNode { .. } => {
                if let Some(and_node) = node.as_and_node() {
                    self.apply_short_circuit_effects(
                        class_name,
                        (&and_node.left(), &and_node.right()),
                        ConditionOutcome::Truthy,
                        outcome,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::OrNode { .. } => {
                if let Some(or_node) = node.as_or_node() {
                    self.apply_short_circuit_effects(
                        class_name,
                        (&or_node.left(), &or_node.right()),
                        ConditionOutcome::Falsy,
                        outcome,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::CallNode { .. } => {
                if let Some(operand) = Self::negated_operand(node) {
                    self.apply_condition_effects(
                        class_name,
                        &operand,
                        outcome.negated(),
                        parse_result,
                        scope,
                    );
                }
            }
            Node::MatchPredicateNode { .. } => {
                if self.supports_pattern_matching()
                    && let Some(match_node) = node.as_match_predicate_node()
                {
                    self.bind_match_predicate_captures(
                        class_name,
                        &match_node,
                        outcome,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::LocalVariableWriteNode { .. } => {
                let Some(write) = node.as_local_variable_write_node() else {
                    return;
                };
                let value = write.value();
                let value_type = self.infer_node_type(class_name, &value, parse_result, scope);
                self.apply_condition_effects(class_name, &value, outcome, parse_result, scope);
                let projected = match outcome {
                    ConditionOutcome::Truthy => Self::truthy_only(&value_type),
                    ConditionOutcome::Falsy => Self::falsy_only(&value_type),
                    ConditionOutcome::Either => None,
                }
                .unwrap_or(value_type);
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let loc =
                    offset_to_location(parse_result.source(), write.location().start_offset());
                scope.set_with_definition(&name, projected, loc);
            }
            _ => {}
        }
    }

    /// `continues_on` is the left outcome that evaluates the right operand.
    fn apply_short_circuit_effects(
        &mut self,
        class_name: &str,
        (left, right): (&Node<'_>, &Node<'_>),
        continues_on: ConditionOutcome,
        outcome: ConditionOutcome,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if let Some(left_truthiness) = Self::syntactic_node_truthiness(left) {
            let left_outcome = if left_truthiness {
                ConditionOutcome::Truthy
            } else {
                ConditionOutcome::Falsy
            };
            self.apply_condition_effects(class_name, left, left_outcome, parse_result, scope);
            if left_outcome == continues_on {
                self.apply_condition_effects(class_name, right, outcome, parse_result, scope);
            }
            return;
        }
        if outcome == continues_on {
            self.apply_condition_effects(class_name, left, continues_on, parse_result, scope);
            self.apply_condition_effects(class_name, right, outcome, parse_result, scope);
            return;
        }
        let mut stopped = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            left,
            continues_on.negated(),
            parse_result,
            &mut stopped,
        );
        let mut continued = scope.fork_for_branch();
        self.apply_condition_effects(class_name, left, continues_on, parse_result, &mut continued);
        self.apply_condition_effects(class_name, right, outcome, parse_result, &mut continued);
        *scope = self.merge_scope_locals(scope, &stopped, &continued);
    }
}
