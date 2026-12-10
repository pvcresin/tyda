//! Resolving deferred receiver method references.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_receiver_method_refs(&mut self, ty: &Type) -> Type {
        if !Self::type_contains_receiver_resolution_ref(ty) {
            return ty.clone();
        }
        self.resolve_receiver_method_refs_after_preflight(ty)
    }

    pub(in crate::inference) fn resolve_receiver_method_refs_keeping_untyped(
        &mut self,
        ty: &Type,
    ) -> Type {
        let mut memo = std::mem::take(&mut self.receiver_ref_memo_scratch);
        let mut visiting = std::mem::take(&mut self.receiver_ref_visiting_scratch);
        memo.clear();
        visiting.clear();
        let resolved =
            self.resolve_receiver_method_refs_depth(ty, 0, &mut memo, &mut visiting, true);
        memo.clear();
        visiting.clear();
        self.receiver_ref_memo_scratch = memo;
        self.receiver_ref_visiting_scratch = visiting;
        resolved
    }

    pub(in crate::inference) fn resolve_receiver_method_refs_with_deferred_candidate(
        &mut self,
        ty: &Type,
    ) -> (Type, bool) {
        if !Self::type_contains_receiver_resolution_ref(ty) {
            return (ty.clone(), false);
        }

        let resolved = self.resolve_receiver_method_refs_after_preflight(ty);
        let has_deferred_method_ref = Self::type_contains_receiver_resolution_ref(&resolved);
        (resolved, has_deferred_method_ref)
    }

    fn resolve_receiver_method_refs_after_preflight(&mut self, ty: &Type) -> Type {
        let mut memo = std::mem::take(&mut self.receiver_ref_memo_scratch);
        let mut visiting = std::mem::take(&mut self.receiver_ref_visiting_scratch);
        memo.clear();
        visiting.clear();
        let resolved =
            self.resolve_receiver_method_refs_depth(ty, 0, &mut memo, &mut visiting, false);
        memo.clear();
        visiting.clear();
        self.receiver_ref_memo_scratch = memo;
        self.receiver_ref_visiting_scratch = visiting;
        resolved
    }

    pub(in crate::inference) fn resolve_receiver_method_refs_for_destructuring(
        &mut self,
        ty: &Type,
    ) -> Type {
        if !Self::type_contains_receiver_resolution_ref(ty) {
            return ty.clone();
        }
        let mut memo = std::mem::take(&mut self.receiver_ref_memo_scratch);
        let mut visiting = std::mem::take(&mut self.receiver_ref_visiting_scratch);
        memo.clear();
        visiting.clear();
        let resolved = self.resolve_receiver_method_refs_for_destructuring_depth(
            ty,
            0,
            &mut memo,
            &mut visiting,
        );
        memo.clear();
        visiting.clear();
        self.receiver_ref_memo_scratch = memo;
        self.receiver_ref_visiting_scratch = visiting;
        resolved
    }

    pub(in crate::inference) fn widen_virtual_attribute_from_setter_call(
        &mut self,
        class_name: &str,
        setter_name: &str,
        arg_type: &Type,
    ) {
        if *arg_type == Type::Untyped || !setter_name.ends_with('=') {
            return;
        }
        let getter_name = setter_name.trim_end_matches('=');
        // A generated writer (an association) takes what its generated reader returns, even
        // when the class overrides that reader.
        if self
            .registry
            .generated_module_method_return(class_name, setter_name, false)
            .is_some()
        {
            if let Some(generated_getter_type) = self
                .registry
                .generated_module_method_return(class_name, getter_name, false)
                .filter(|ty| !matches!(ty, Type::Untyped))
            {
                self.registry.update_method_param_default_type(
                    class_name,
                    setter_name,
                    0,
                    generated_getter_type.union_with(arg_type.clone()),
                );
            }
            return;
        }
        let methods = self.registry.get_methods(class_name);
        let getter_is_virtual = methods
            .iter()
            .rev()
            .find(|method| method.name == getter_name && !method.is_singleton)
            .is_some_and(|method| method.attr_ivar.is_none());
        let setter_is_virtual = methods
            .iter()
            .rev()
            .find(|method| method.name == setter_name && !method.is_singleton)
            .is_some_and(|method| method.attr_ivar.is_none());
        if !getter_is_virtual || !setter_is_virtual {
            return;
        }

        if let Some(current_getter_type) = self
            .registry
            .lookup_method_return_type(class_name, getter_name)
        {
            let widened = current_getter_type.union_with(arg_type.clone());
            self.registry
                .update_method_param_default_type(class_name, setter_name, 0, widened);
        }
    }

    /// Resolution rebuilds a type unchanged unless it holds a reference, a projection, or a
    /// union whose `untyped` member is subject to normalization.
    fn receiver_resolution_is_identity(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_)
            | Type::PatternIndexRef(..)
            | Type::PatternRestRef(_)
            | Type::PatternTrailingRef(..)
            | Type::BlockYieldRef(..)
            | Type::PatternKeyRef(..)
            | Type::PatternKeyRestRef(..)
            | Type::SplatRef(_) => false,
            Type::Union(parts) => {
                !parts.contains(&Type::Untyped)
                    && parts.iter().all(Self::receiver_resolution_is_identity)
            }
            Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().all(Self::receiver_resolution_is_identity)
            }
            Type::Array(Some(inner)) => Self::receiver_resolution_is_identity(inner),
            Type::Hash(key, value) => {
                key.as_deref()
                    .is_none_or(Self::receiver_resolution_is_identity)
                    && value
                        .as_deref()
                        .is_none_or(Self::receiver_resolution_is_identity)
            }
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::receiver_resolution_is_identity(&field.value)),
            Type::Proc(proc_type) => Self::receiver_resolution_is_identity(&proc_type.return_type),
            _ => true,
        }
    }

    pub(in crate::inference) fn resolve_receiver_method_refs_depth(
        &mut self,
        ty: &Type,
        depth: usize,
        memo: &mut FxHashMap<(Type, bool), Type>,
        visiting: &mut FxHashSet<(Type, bool)>,
        preserve_untyped: bool,
    ) -> Type {
        const MAX_DEPTH: usize = 32;
        if depth >= MAX_DEPTH {
            crate::guard_stats::hit(crate::guard_stats::Guard::ReceiverRefDepth);
            return ty.clone();
        }
        if Self::is_unknown_receiver_chain(ty) || Self::receiver_resolution_is_identity(ty) {
            return ty.clone();
        }
        // Only a reference can reach itself again or repeat costly lookups, and hashing whole
        // containers at every level would dominate large unions.
        let key = matches!(
            ty,
            Type::MethodReturnRef(..)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(..)
                | Type::DeferredSafeNavigation(..)
        )
        .then(|| (ty.clone(), preserve_untyped));
        if let Some(key) = &key {
            if let Some(cached) = memo.get(key) {
                return cached.clone();
            }
            if !visiting.insert(key.clone()) {
                return ty.clone();
            }
        }
        let resolved = match ty {
            Type::BlockCallRef(call, _) if !self.registry.call_reads_own_block(call) => self
                .resolve_receiver_method_refs_depth(
                    call,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                ),
            Type::MethodReturnRef(class_name, method_name) => {
                self.ensure_class_available(class_name);
                let resolved = self
                    .registry
                    .lookup_method_return_type(class_name, method_name)
                    .unwrap_or(Type::Untyped);
                if resolved == Type::Untyped
                    || TypeRegistry::type_contains_param_ref_static(&resolved)
                {
                    self.registry
                        .resolve_attr_reader_return_type(class_name, method_name, false)
                        .unwrap_or(Type::MethodReturnRef(*class_name, *method_name))
                } else {
                    self.resolve_receiver_method_refs_depth(
                        &resolved,
                        depth + 1,
                        memo,
                        visiting,
                        preserve_untyped,
                    )
                }
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver = self.resolve_receiver_method_refs_depth(
                    receiver_type,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                );
                if let Type::Union(parts) = &resolved_receiver
                    && parts.contains(&Type::Untyped)
                {
                    let arms = parts
                        .iter()
                        .map(|part| {
                            if *part == Type::Untyped {
                                return Type::Untyped;
                            }
                            self.resolve_receiver_method_refs_depth(
                                &Type::ReceiverMethodRef(Box::new(part.clone()), *method_name),
                                depth + 1,
                                memo,
                                visiting,
                                preserve_untyped,
                            )
                        })
                        .collect();
                    return Type::from_type_vec_preserve_untyped(arms);
                }
                if let Type::Singleton(name) | Type::Class(name) = &resolved_receiver
                    && self.other_file_class_method_waits(
                        name.as_str(),
                        method_name.as_str(),
                        matches!(resolved_receiver, Type::Singleton(_)),
                    )
                {
                    return Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name);
                }
                if let Some(result) =
                    self.resolve_receiver_ref_overloaded_return(&resolved_receiver, method_name)
                {
                    return result;
                }
                // A reference does not record whether the call had a block. Calls on a
                // reference mostly pass one, so a block-less `Enumerator` return reads the
                // block overload instead (`map` gives `Array`, not an `Enumerator`).
                if let Some(result) = self.resolve_rbs_no_arg_method_return_on_type(
                    &resolved_receiver,
                    method_name,
                    true,
                ) {
                    return self.block_overload_return_for_enumerator(
                        &resolved_receiver,
                        method_name.as_str(),
                        result,
                    );
                }
                let result = self.resolve_method_on_type(&resolved_receiver, method_name);
                let result = self.block_overload_return_for_enumerator(
                    &resolved_receiver,
                    method_name.as_str(),
                    result,
                );
                if result != Type::Untyped && Self::is_concrete(&result) {
                    result
                } else {
                    Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name)
                }
            }
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(self.resolve_receiver_method_refs_depth(
                    block,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                )),
            ),
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_receiver_method_refs_depth(
                        part,
                        depth + 1,
                        memo,
                        visiting,
                        preserve_untyped,
                    )
                })
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                let resolved_inner =
                    self.resolve_receiver_method_refs_depth(inner, depth + 1, memo, visiting, true);
                if Self::type_contains_receiver_resolution_ref(&resolved_inner) {
                    match ty {
                        Type::TruthyProjection(_) => {
                            Type::TruthyProjection(Box::new(resolved_inner))
                        }
                        Type::FalsyProjection(_) => Type::FalsyProjection(Box::new(resolved_inner)),
                        Type::NonNilProjection(_) => {
                            Type::NonNilProjection(Box::new(resolved_inner))
                        }
                        Type::OrWriteReader(_) => Type::OrWriteReader(Box::new(resolved_inner)),
                        _ => unreachable!(),
                    }
                } else {
                    let projected = match ty {
                        Type::TruthyProjection(_) => Type::project_truthy(&resolved_inner),
                        Type::FalsyProjection(_) => Type::project_falsy(&resolved_inner),
                        Type::NonNilProjection(_) => Some(Type::project_non_nil(&resolved_inner)),
                        Type::OrWriteReader(_) => Type::project_or_write_reader(&resolved_inner),
                        _ => unreachable!(),
                    };
                    projected.unwrap_or(Type::Bot)
                }
            }
            Type::Union(parts) => {
                let has_short_circuit_projection = parts.iter().any(|part| {
                    matches!(
                        part,
                        Type::TruthyProjection(_)
                            | Type::FalsyProjection(_)
                            | Type::NonNilProjection(_)
                            | Type::OrWriteReader(_)
                    )
                });
                let preserve_short_circuit_array_shape =
                    has_short_circuit_projection || Type::is_short_circuit_array_shape_union(ty);
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| {
                        self.resolve_receiver_method_refs_depth(
                            t,
                            depth + 1,
                            memo,
                            visiting,
                            preserve_untyped,
                        )
                    })
                    .collect();
                if preserve_untyped {
                    if preserve_short_circuit_array_shape {
                        Type::from_type_vec_preserve_short_circuit_array_shape(resolved)
                    } else {
                        Type::from_type_vec_preserve_untyped(resolved)
                    }
                } else if preserve_short_circuit_array_shape && !resolved.contains(&Type::Untyped) {
                    Type::from_type_vec_preserve_short_circuit_array_shape(resolved)
                } else {
                    Type::from_type_vec(resolved)
                }
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|t| {
                        self.resolve_receiver_method_refs_depth(
                            t,
                            depth + 1,
                            memo,
                            visiting,
                            preserve_untyped,
                        )
                    })
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(self.resolve_receiver_method_refs_depth(
                    inner,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                ))))
            }
            Type::Hash(Some(k), Some(v)) => Type::Hash(
                Some(Box::new(self.resolve_receiver_method_refs_depth(
                    k,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                ))),
                Some(Box::new(self.resolve_receiver_method_refs_depth(
                    v,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                ))),
            ),
            Type::Hash(Some(k), None) => Type::Hash(
                Some(Box::new(self.resolve_receiver_method_refs_depth(
                    k,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                ))),
                None,
            ),
            Type::Hash(None, Some(v)) => Type::Hash(
                None,
                Some(Box::new(self.resolve_receiver_method_refs_depth(
                    v,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                ))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_receiver_method_refs_depth(
                            &field.value,
                            depth + 1,
                            memo,
                            visiting,
                            preserve_untyped,
                        ),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => {
                let resolved: Vec<Type> = elems
                    .iter()
                    .map(|t| {
                        self.resolve_receiver_method_refs_depth(
                            t,
                            depth + 1,
                            memo,
                            visiting,
                            preserve_untyped,
                        )
                    })
                    .collect();
                Type::Tuple(resolved)
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                self.resolve_receiver_method_refs_depth(
                    return_type,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                )
            }))),
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = self.resolve_receiver_method_refs_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternIndexRef(Box::new(resolved_subject), *index)
                } else {
                    TypeRegistry::resolve_pattern_index_ref(&resolved_subject, *index)
                }
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = self.resolve_receiver_method_refs_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternRestRef(Box::new(resolved_subject))
                } else {
                    TypeRegistry::resolve_pattern_rest_ref(&resolved_subject)
                }
            }
            Type::SplatRef(subject) => {
                let resolved_subject = self.resolve_receiver_method_refs_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                );
                self.resolve_splat_parts(&resolved_subject)
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = self.resolve_receiver_method_refs_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternKeyRef(Box::new(resolved_subject), key.clone())
                } else {
                    TypeRegistry::resolve_pattern_key_ref(&resolved_subject, key)
                }
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = self.resolve_receiver_method_refs_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                    preserve_untyped,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternKeyRestRef(Box::new(resolved_subject), matched_keys.clone())
                } else {
                    TypeRegistry::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
                }
            }
            _ => ty.clone(),
        };
        if let Some(key) = key {
            visiting.remove(&key);
            memo.insert(key, resolved.clone());
        }
        resolved
    }

    fn resolve_receiver_method_refs_for_destructuring_depth(
        &mut self,
        ty: &Type,
        depth: usize,
        memo: &mut FxHashMap<(Type, bool), Type>,
        visiting: &mut FxHashSet<(Type, bool)>,
    ) -> Type {
        const MAX_DEPTH: usize = 32;
        if depth >= MAX_DEPTH {
            crate::guard_stats::hit(crate::guard_stats::Guard::DestructureRefDepth);
            return ty.clone();
        }
        let key = (ty.clone(), false);
        if let Some(cached) = memo.get(&key) {
            return cached.clone();
        }
        if !visiting.insert(key.clone()) {
            return ty.clone();
        }
        let resolved = match ty {
            Type::BlockCallRef(call, _) if !self.registry.call_reads_own_block(call) => self
                .resolve_receiver_method_refs_for_destructuring_depth(
                    call,
                    depth + 1,
                    memo,
                    visiting,
                ),
            Type::MethodReturnRef(class_name, method_name) => {
                self.ensure_class_available(class_name);
                let resolved = self
                    .registry
                    .lookup_method_return_type(class_name, method_name)
                    .unwrap_or(Type::Untyped);
                if resolved == Type::Untyped {
                    Type::MethodReturnRef(*class_name, *method_name)
                } else {
                    self.resolve_receiver_method_refs_for_destructuring_depth(
                        &resolved,
                        depth + 1,
                        memo,
                        visiting,
                    )
                }
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver = self.resolve_receiver_method_refs_for_destructuring_depth(
                    receiver_type,
                    depth + 1,
                    memo,
                    visiting,
                );
                // A private match here is usually a `Kernel` function standing in for a
                // method defined in a file this pass cannot see yet.
                if !matches!(
                    self.private_reach_on_type(&resolved_receiver, method_name),
                    PrivateReach::None
                ) {
                    return Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name);
                }
                if let Some(result) =
                    self.resolve_receiver_ref_overloaded_return(&resolved_receiver, method_name)
                {
                    return result;
                }
                if let Some(result) = self.resolve_rbs_no_arg_method_return_on_type(
                    &resolved_receiver,
                    method_name,
                    true,
                ) {
                    return result;
                }
                let result = self.resolve_method_on_type(&resolved_receiver, method_name);
                if result != Type::Untyped && Self::is_concrete(&result) {
                    result
                } else {
                    Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name)
                }
            }
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(self.resolve_receiver_method_refs_for_destructuring_depth(
                    block,
                    depth + 1,
                    memo,
                    visiting,
                )),
            ),
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_receiver_method_refs_for_destructuring_depth(
                        part,
                        depth + 1,
                        memo,
                        visiting,
                    )
                })
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| {
                        self.resolve_receiver_method_refs_for_destructuring_depth(
                            t,
                            depth + 1,
                            memo,
                            visiting,
                        )
                    })
                    .collect();
                Self::union_preserving_array_variants(resolved)
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|t| {
                        self.resolve_receiver_method_refs_for_destructuring_depth(
                            t,
                            depth + 1,
                            memo,
                            visiting,
                        )
                    })
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                self.resolve_receiver_method_refs_for_destructuring_depth(
                    inner,
                    depth + 1,
                    memo,
                    visiting,
                ),
            ))),
            Type::Hash(Some(k), Some(v)) => Type::Hash(
                Some(Box::new(
                    self.resolve_receiver_method_refs_for_destructuring_depth(
                        k,
                        depth + 1,
                        memo,
                        visiting,
                    ),
                )),
                Some(Box::new(
                    self.resolve_receiver_method_refs_for_destructuring_depth(
                        v,
                        depth + 1,
                        memo,
                        visiting,
                    ),
                )),
            ),
            Type::Hash(Some(k), None) => Type::Hash(
                Some(Box::new(
                    self.resolve_receiver_method_refs_for_destructuring_depth(
                        k,
                        depth + 1,
                        memo,
                        visiting,
                    ),
                )),
                None,
            ),
            Type::Hash(None, Some(v)) => Type::Hash(
                None,
                Some(Box::new(
                    self.resolve_receiver_method_refs_for_destructuring_depth(
                        v,
                        depth + 1,
                        memo,
                        visiting,
                    ),
                )),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_receiver_method_refs_for_destructuring_depth(
                            &field.value,
                            depth + 1,
                            memo,
                            visiting,
                        ),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => {
                let resolved: Vec<Type> = elems
                    .iter()
                    .map(|t| {
                        self.resolve_receiver_method_refs_for_destructuring_depth(
                            t,
                            depth + 1,
                            memo,
                            visiting,
                        )
                    })
                    .collect();
                Type::Tuple(resolved)
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                self.resolve_receiver_method_refs_for_destructuring_depth(
                    return_type,
                    depth + 1,
                    memo,
                    visiting,
                )
            }))),
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = self.resolve_receiver_method_refs_for_destructuring_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternIndexRef(Box::new(resolved_subject), *index)
                } else {
                    TypeRegistry::resolve_pattern_index_ref(&resolved_subject, *index)
                }
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = self.resolve_receiver_method_refs_for_destructuring_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternRestRef(Box::new(resolved_subject))
                } else {
                    TypeRegistry::resolve_pattern_rest_ref(&resolved_subject)
                }
            }
            Type::SplatRef(subject) => {
                let resolved_subject = self.resolve_receiver_method_refs_for_destructuring_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                self.resolve_splat_parts(&resolved_subject)
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = self.resolve_receiver_method_refs_for_destructuring_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternKeyRef(Box::new(resolved_subject), key.clone())
                } else {
                    TypeRegistry::resolve_pattern_key_ref(&resolved_subject, key)
                }
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = self.resolve_receiver_method_refs_for_destructuring_depth(
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                if Self::type_contains_receiver_resolution_ref(&resolved_subject) {
                    Type::PatternKeyRestRef(Box::new(resolved_subject), matched_keys.clone())
                } else {
                    TypeRegistry::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
                }
            }
            _ => ty.clone(),
        };
        visiting.remove(&key);
        memo.insert(key, resolved.clone());
        resolved
    }

    pub(in crate::inference) fn is_concrete(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_)
            | Type::SelfType
            | Type::InstanceType => false,
            Type::Union(parts) => parts.iter().all(Self::is_concrete),
            Type::Array(Some(inner)) => Self::is_concrete(inner),
            Type::Hash(Some(k), Some(v)) => Self::is_concrete(k) && Self::is_concrete(v),
            Type::Hash(Some(k), None) => Self::is_concrete(k),
            Type::Hash(None, Some(v)) => Self::is_concrete(v),
            Type::Record(fields) => fields.iter().all(|field| Self::is_concrete(&field.value)),
            Type::Tuple(elems) => elems.iter().all(Self::is_concrete),
            Type::Proc(proc_type) => Self::is_concrete(&proc_type.return_type),
            _ => true,
        }
    }

    pub(in crate::inference) fn is_record_or_record_union(ty: &Type) -> bool {
        match ty {
            Type::Record(_) => true,
            Type::Union(parts) => {
                !parts.is_empty() && parts.iter().all(|part| matches!(part, Type::Record(_)))
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn type_contains_untyped(ty: &Type) -> bool {
        match ty {
            Type::Untyped => true,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_contains_untyped)
            }
            Type::Generic { args, .. } => args.iter().any(Self::type_contains_untyped),
            Type::Array(Some(inner)) => Self::type_contains_untyped(inner),
            Type::Hash(key, value) => {
                key.as_deref().is_some_and(Self::type_contains_untyped)
                    || value.as_deref().is_some_and(Self::type_contains_untyped)
            }
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_untyped(&field.value)),
            Type::Proc(proc_type) => Self::type_contains_untyped(&proc_type.return_type),
            _ => false,
        }
    }

    pub(in crate::inference) fn source_method_return_waits_on_later_definition(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        let Some(raw_return) = self.source_method_raw_return(class_name, method_name, is_singleton)
        else {
            return false;
        };
        self.waits_on_later_definition(&raw_return, &mut Vec::new())
    }

    fn source_method_raw_return(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        self.registry
            .lookup_method_def_for_dispatch(class_name, method_name, is_singleton)
            .filter(|method| !method.origin.is_rbs_file_source())
            .map(|method| method.raw_return_type.clone())
    }

    /// A deferred call whose receiver class or target method is not defined yet.
    fn waits_on_later_definition(&mut self, ty: &Type, seen: &mut Vec<(Sym, Sym)>) -> bool {
        match ty {
            Type::Union(parts) => parts
                .iter()
                .any(|part| self.waits_on_later_definition(part, seen)),
            Type::ReceiverMethodRef(receiver, method_name) => {
                self.receiver_lacks_method_yet(receiver, method_name.as_str(), seen)
            }
            Type::MethodReturnRef(class_name, method_name) => !self
                .registry
                .has_any_method_variant(class_name.as_str(), method_name.as_str()),
            Type::BlockCallRef(call, _) => self.waits_on_later_definition(call, seen),
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => self.waits_on_later_definition(inner, seen),
            _ => false,
        }
    }

    fn receiver_lacks_method_yet(
        &mut self,
        receiver: &Type,
        method_name: &str,
        seen: &mut Vec<(Sym, Sym)>,
    ) -> bool {
        match receiver {
            Type::Singleton(name) | Type::Class(name) => {
                self.ensure_class_available(name.as_str());
                self.registry
                    .resolve_method_call_owners(
                        name.as_str(),
                        method_name,
                        matches!(receiver, Type::Singleton(_)),
                    )
                    .is_empty()
            }
            Type::Union(parts) => parts
                .iter()
                .any(|part| self.receiver_lacks_method_yet(part, method_name, seen)),
            // A source method's return is the receiver (`delegate ..., to: :assoc`).
            Type::MethodReturnRef(class_name, receiver_method)
                if self
                    .registry
                    .has_any_method_variant(class_name.as_str(), receiver_method.as_str()) =>
            {
                let key = (*class_name, *receiver_method);
                if seen.contains(&key) {
                    return false;
                }
                seen.push(key);
                self.source_method_raw_return(class_name.as_str(), receiver_method.as_str(), false)
                    .is_some_and(|raw_return| {
                        self.receiver_lacks_method_yet(&raw_return, method_name, seen)
                    })
            }
            other => self.waits_on_later_definition(other, seen),
        }
    }

    pub(in crate::inference) fn type_contains_receiver_resolution_ref(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..) => true,
            Type::Union(parts) | Type::Intersection(parts) => parts
                .iter()
                .any(Self::type_contains_receiver_resolution_ref),
            Type::Array(Some(inner)) => Self::type_contains_receiver_resolution_ref(inner),
            Type::Hash(Some(k), Some(v)) => {
                Self::type_contains_receiver_resolution_ref(k)
                    || Self::type_contains_receiver_resolution_ref(v)
            }
            Type::Hash(Some(k), None) => Self::type_contains_receiver_resolution_ref(k),
            Type::Hash(None, Some(v)) => Self::type_contains_receiver_resolution_ref(v),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_receiver_resolution_ref(&field.value)),
            Type::Tuple(elems) => elems
                .iter()
                .any(Self::type_contains_receiver_resolution_ref),
            Type::Proc(proc_type) => {
                Self::type_contains_receiver_resolution_ref(&proc_type.return_type)
            }
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::TruthyProjection(subject)
            | Type::FalsyProjection(subject)
            | Type::NonNilProjection(subject)
            | Type::OrWriteReader(subject) => Self::type_contains_receiver_resolution_ref(subject),
            Type::SplatRef(_) => true,
            _ => false,
        }
    }
}
