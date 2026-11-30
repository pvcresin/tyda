//! Joining scopes and types where control flow meets.

use crate::inference::*;

fn merge_identical_scope_maps<T: Clone + PartialEq>(
    left: &HashMap<String, T>,
    right: &HashMap<String, T>,
) -> Arc<HashMap<String, T>> {
    let mut merged = HashMap::new();
    for (name, value) in left {
        if right.get(name) == Some(value) {
            merged.insert(name.clone(), value.clone());
        }
    }
    Arc::new(merged)
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn merge_terminating_branch_outputs(
        target: &mut Scope,
        branch: &Scope,
    ) {
        target
            .return_types
            .extend(branch.return_types.iter().cloned());
        target.next_types.extend(branch.next_types.iter().cloned());
        target
            .break_types
            .extend(branch.break_types.iter().cloned());
        target
            .enumerator_yielded_types
            .extend(branch.enumerator_yielded_types.iter().cloned());
        if let Some(entry) = branch.exception_entry.as_deref() {
            target.merge_exception_from_entry(entry);
        }
        Self::merge_jump_locals(target, branch);
    }

    pub(in crate::inference) fn merge_jump_locals(target: &mut Scope, source: &Scope) {
        target.next_locals = union_jump_locals(
            target.next_locals.as_ref(),
            source.next_locals.as_ref(),
            target.jump_entry_locals.as_ref(),
        );
        target.break_locals = union_jump_locals(
            target.break_locals.as_ref(),
            source.break_locals.as_ref(),
            target.jump_entry_locals.as_ref(),
        );
    }

    pub(in crate::inference) fn merge_scope_locals(
        &self,
        base: &Scope,
        then_scope: &Scope,
        else_scope: &Scope,
    ) -> Scope {
        self.merge_scope_locals_with_missing_local_nil(base, then_scope, else_scope, true)
    }

    pub(in crate::inference) fn merge_terminal_scope_locals(
        &self,
        base: &Scope,
        then_scope: &Scope,
        else_scope: &Scope,
    ) -> Scope {
        self.merge_scope_locals_with_missing_local_nil(base, then_scope, else_scope, false)
    }

    pub(in crate::inference) fn merge_continuing_scope_branches(
        &self,
        base: &Scope,
        then_scope: &Scope,
        then_continues: bool,
        else_scope: &Scope,
        else_continues: bool,
    ) -> Scope {
        match (then_continues, else_continues) {
            (false, false) => self.merge_terminal_scope_locals(base, then_scope, else_scope),
            (false, true) => {
                let mut merged = else_scope.clone();
                Self::merge_terminating_branch_outputs(&mut merged, then_scope);
                Self::merge_prior_control_outputs(&mut merged, base);
                merged
            }
            (true, false) => {
                let mut merged = then_scope.clone();
                Self::merge_terminating_branch_outputs(&mut merged, else_scope);
                Self::merge_prior_control_outputs(&mut merged, base);
                merged
            }
            (true, true) => self.merge_scope_locals(base, then_scope, else_scope),
        }
    }

    pub(in crate::inference) fn merge_prior_control_outputs(target: &mut Scope, base: &Scope) {
        target
            .return_types
            .splice(0..0, base.return_types.iter().cloned());
        target
            .next_types
            .splice(0..0, base.next_types.iter().cloned());
        target
            .break_types
            .splice(0..0, base.break_types.iter().cloned());
        Self::merge_jump_locals(target, base);
    }

    fn merge_scope_locals_with_missing_local_nil(
        &self,
        base: &Scope,
        then_scope: &Scope,
        else_scope: &Scope,
        missing_local_is_nil: bool,
    ) -> Scope {
        let mut names: HashSet<String> = base.locals.keys().map(str::to_string).collect();
        names.extend(then_scope.locals.keys().map(str::to_string));
        names.extend(else_scope.locals.keys().map(str::to_string));
        if names.len() > Self::MAX_PRECISE_SCOPE_MERGE_LOCALS {
            crate::guard_stats::hit(crate::guard_stats::Guard::ScopeMergeLocals);
            let mut merged = base.clone();
            let mut return_types = Vec::with_capacity(
                base.return_types.len()
                    + then_scope.return_types.len()
                    + else_scope.return_types.len(),
            );
            return_types.extend(base.return_types.iter().cloned());
            return_types.extend(then_scope.return_types.clone());
            return_types.extend(else_scope.return_types.clone());
            merged.return_types = return_types;
            let mut next_types = Vec::with_capacity(
                base.next_types.len() + then_scope.next_types.len() + else_scope.next_types.len(),
            );
            next_types.extend(base.next_types.iter().cloned());
            next_types.extend(then_scope.next_types.clone());
            next_types.extend(else_scope.next_types.clone());
            merged.next_types = next_types;
            let mut break_types = Vec::with_capacity(
                base.break_types.len()
                    + then_scope.break_types.len()
                    + else_scope.break_types.len(),
            );
            break_types.extend(base.break_types.iter().cloned());
            break_types.extend(then_scope.break_types.clone());
            break_types.extend(else_scope.break_types.clone());
            merged.break_types = break_types;
            Self::merge_jump_locals(&mut merged, then_scope);
            Self::merge_jump_locals(&mut merged, else_scope);
            let mut yielded_types = Vec::with_capacity(
                base.enumerator_yielded_types.len()
                    + then_scope.enumerator_yielded_types.len()
                    + else_scope.enumerator_yielded_types.len(),
            );
            yielded_types.extend(base.enumerator_yielded_types.iter().cloned());
            yielded_types.extend(then_scope.enumerator_yielded_types.clone());
            yielded_types.extend(else_scope.enumerator_yielded_types.clone());
            merged.enumerator_yielded_types = yielded_types;
            merged.self_override = Self::merge_branch_self_override(base, then_scope, else_scope);
            merged.self_facts = Self::merge_branch_self_facts(then_scope, else_scope);
            merged.array_first_facts = Arc::default();
            merged.hash_key_facts = Arc::default();
            merged.array_element_facts = Arc::default();
            merged.exclusive_receiver_facts = Arc::default();
            merged.initialized_record_keys = Arc::new(
                then_scope
                    .initialized_record_keys
                    .intersection(&else_scope.initialized_record_keys)
                    .cloned()
                    .collect(),
            );
            merged.callback_mutated_record_locals =
                Self::merge_callback_mutated_record_locals(base, then_scope, else_scope);
            merged.runtime_facts =
                merge_identical_scope_maps(&then_scope.runtime_facts, &else_scope.runtime_facts);
            if !then_scope.respond_to_guards.is_empty() || !else_scope.respond_to_guards.is_empty()
            {
                merged.respond_to_guards = merge_identical_scope_maps(
                    &then_scope.respond_to_guards,
                    &else_scope.respond_to_guards,
                );
            }
            merged.local_singleton_methods = merge_identical_scope_maps(
                &then_scope.local_singleton_methods,
                &else_scope.local_singleton_methods,
            );
            merged.dsl_bindings =
                merge_identical_scope_maps(&then_scope.dsl_bindings, &else_scope.dsl_bindings);
            merged.exclusive_local_alts = None;
            return merged;
        }
        let mut merged = Scope {
            locals: LocalMap::default(),
            aliases: base.aliases.clone(),
            definitions: LocalMap::default(),
            return_types: Vec::with_capacity(
                base.return_types.len()
                    + then_scope.return_types.len()
                    + else_scope.return_types.len(),
            ),
            next_types: Vec::with_capacity(
                base.next_types.len() + then_scope.next_types.len() + else_scope.next_types.len(),
            ),
            break_types: Vec::with_capacity(
                base.break_types.len()
                    + then_scope.break_types.len()
                    + else_scope.break_types.len(),
            ),
            method_name: base.method_name.clone(),
            singleton_dispatch: base.singleton_dispatch,
            class_body_self: base.class_body_self,
            method_context_singleton_dispatch: base.method_context_singleton_dispatch,
            yield_param_types: base.yield_param_types.clone(),
            current_block_param_name: base.current_block_param_name.clone(),
            forwarded_block: base.forwarded_block.clone(),
            forwarding_rest: base.forwarding_rest.clone(),
            forwarding_kw: base.forwarding_kw.clone(),
            exception_entry: Self::merge_exception_entries(
                base.exception_entry.as_deref(),
                then_scope.exception_entry.as_deref(),
                else_scope.exception_entry.as_deref(),
            ),
            next_locals: union_jump_locals(
                union_jump_locals(
                    base.next_locals.as_ref(),
                    then_scope.next_locals.as_ref(),
                    base.jump_entry_locals.as_ref(),
                )
                .as_ref(),
                else_scope.next_locals.as_ref(),
                base.jump_entry_locals.as_ref(),
            ),
            jump_entry_locals: base.jump_entry_locals.clone(),
            break_locals: union_jump_locals(
                union_jump_locals(
                    base.break_locals.as_ref(),
                    then_scope.break_locals.as_ref(),
                    base.jump_entry_locals.as_ref(),
                )
                .as_ref(),
                else_scope.break_locals.as_ref(),
                base.jump_entry_locals.as_ref(),
            ),
            enumerator_yielder_names: base.enumerator_yielder_names.clone(),
            enumerator_yielded_types: Vec::with_capacity(
                base.enumerator_yielded_types.len()
                    + then_scope.enumerator_yielded_types.len()
                    + else_scope.enumerator_yielded_types.len(),
            ),
            loop_depth: base.loop_depth,
            self_override: Self::merge_branch_self_override(base, then_scope, else_scope),
            self_facts: Self::merge_branch_self_facts(then_scope, else_scope),
            array_first_facts: Arc::default(),
            hash_key_facts: Arc::new(hash_key_flow::merge_hash_key_facts(
                &then_scope.hash_key_facts,
                &else_scope.hash_key_facts,
            )),
            array_element_facts: Arc::new(array_element_flow::merge_array_element_facts(
                &then_scope.array_element_facts,
                &else_scope.array_element_facts,
            )),
            exclusive_receiver_facts: Arc::new(receiver_attr_flow::merge_exclusive_receiver_facts(
                &then_scope.exclusive_receiver_facts,
                &else_scope.exclusive_receiver_facts,
            )),
            runtime_facts: base.runtime_facts.clone(),
            respond_to_guards: Arc::default(),
            local_singleton_methods: base.local_singleton_methods.clone(),
            active_refinements: base.active_refinements.clone(),
            dsl_bindings: base.dsl_bindings.clone(),
            rspec_context: base.rspec_context,
            regexp_match_captures: then_scope.regexp_match_captures
                || else_scope.regexp_match_captures
                || base.regexp_match_captures,
            regexp_required_captures: then_scope.regexp_required_captures
                & else_scope.regexp_required_captures,
            exclusive_local_alts: None,
            initialized_record_keys: Arc::new(
                then_scope
                    .initialized_record_keys
                    .intersection(&else_scope.initialized_record_keys)
                    .cloned()
                    .collect(),
            ),
            callback_mutated_record_locals: Self::merge_callback_mutated_record_locals(
                base, then_scope, else_scope,
            ),
        };

        let mut correlated_names = Vec::new();
        let mut changed_local_count = 0;
        let mut has_disjoint_primitive_pair = false;
        let mut overlaps_previous = base.exclusive_local_alts.as_ref().is_some_and(|base_alts| {
            !then_scope
                .exclusive_local_alts
                .as_ref()
                .is_some_and(|branch_alts| Arc::ptr_eq(base_alts, branch_alts))
                || !else_scope
                    .exclusive_local_alts
                    .as_ref()
                    .is_some_and(|branch_alts| Arc::ptr_eq(base_alts, branch_alts))
        });
        for name in &names {
            let base_ty = base.get(name).cloned();
            let then_ty = then_scope.get(name).cloned().or_else(|| base_ty.clone());
            let else_ty = else_scope.get(name).cloned().or_else(|| base_ty.clone());
            let then_def = then_scope
                .definition_location(name)
                .or_else(|| base.definition_location(name));
            let else_def = else_scope
                .definition_location(name)
                .or_else(|| base.definition_location(name));
            match (then_ty, else_ty) {
                (Some(left), Some(right)) => {
                    if left != right {
                        changed_local_count += 1;
                        has_disjoint_primitive_pair |=
                            has_disjoint_primitive_flow_types(&left, &right);
                        if Self::is_exclusive_join_type(&left)
                            || Self::is_exclusive_join_type(&right)
                        {
                            overlaps_previous |= base
                                .exclusive_local_alts
                                .as_ref()
                                .is_some_and(|correlated| correlated.index_of(name).is_some());
                            correlated_names.push(name.clone());
                        }
                    }
                    merged.set(name, Self::merge_branch_types(left, right))
                }
                (Some(only), None) => {
                    let ty = if missing_local_is_nil {
                        if only != Type::Nil {
                            changed_local_count += 1;
                            has_disjoint_primitive_pair |=
                                has_disjoint_primitive_flow_types(&only, &Type::Nil);
                        }
                        Self::merge_branch_types(only, Type::Nil)
                    } else {
                        only
                    };
                    merged.set(name, ty)
                }
                (None, Some(only)) => {
                    let ty = if missing_local_is_nil {
                        if only != Type::Nil {
                            changed_local_count += 1;
                            has_disjoint_primitive_pair |=
                                has_disjoint_primitive_flow_types(&Type::Nil, &only);
                        }
                        Self::merge_branch_types(Type::Nil, only)
                    } else {
                        only
                    };
                    merged.set(name, ty)
                }
                (None, None) => {}
            }
            if let (Some(left), Some(right)) = (then_def, else_def)
                && left == right
            {
                merged.set_definition(name, left);
            }
        }

        if has_disjoint_primitive_pair && changed_local_count >= 2 {
            correlated_names.clear();
            correlated_names.reserve_exact(changed_local_count);
            overlaps_previous = false;
            for name in &names {
                let base_ty = base.get(name);
                let missing_type = (missing_local_is_nil && base_ty.is_none()).then_some(Type::Nil);
                let left = then_scope
                    .get(name)
                    .or(base_ty)
                    .cloned()
                    .or_else(|| missing_type.clone());
                let right = else_scope.get(name).or(base_ty).cloned().or(missing_type);
                if let (Some(left), Some(right)) = (left, right)
                    && left != right
                {
                    overlaps_previous |= base
                        .exclusive_local_alts
                        .as_ref()
                        .is_some_and(|correlated| correlated.index_of(name).is_some());
                    correlated_names.push(name.clone());
                }
            }
        }

        let mut return_types = Vec::with_capacity(
            base.return_types.len() + then_scope.return_types.len() + else_scope.return_types.len(),
        );
        return_types.extend(base.return_types.iter().cloned());
        return_types.extend(then_scope.return_types.clone());
        return_types.extend(else_scope.return_types.clone());
        merged.return_types = return_types;
        let mut next_types = Vec::with_capacity(
            base.next_types.len() + then_scope.next_types.len() + else_scope.next_types.len(),
        );
        next_types.extend(base.next_types.iter().cloned());
        next_types.extend(then_scope.next_types.clone());
        next_types.extend(else_scope.next_types.clone());
        merged.next_types = next_types;
        let mut break_types = Vec::with_capacity(
            base.break_types.len() + then_scope.break_types.len() + else_scope.break_types.len(),
        );
        break_types.extend(base.break_types.iter().cloned());
        break_types.extend(then_scope.break_types.clone());
        break_types.extend(else_scope.break_types.clone());
        merged.break_types = break_types;
        merged
            .enumerator_yielded_types
            .extend(base.enumerator_yielded_types.iter().cloned());
        merged
            .enumerator_yielded_types
            .extend(then_scope.enumerator_yielded_types.clone());
        merged
            .enumerator_yielded_types
            .extend(else_scope.enumerator_yielded_types.clone());
        merged.enumerator_yielder_names = base.enumerator_yielder_names.clone();
        merged.runtime_facts =
            merge_identical_scope_maps(&then_scope.runtime_facts, &else_scope.runtime_facts);
        if !then_scope.respond_to_guards.is_empty() || !else_scope.respond_to_guards.is_empty() {
            merged.respond_to_guards = merge_identical_scope_maps(
                &then_scope.respond_to_guards,
                &else_scope.respond_to_guards,
            );
        }
        merged.local_singleton_methods = merge_identical_scope_maps(
            &then_scope.local_singleton_methods,
            &else_scope.local_singleton_methods,
        );
        merged.dsl_bindings =
            merge_identical_scope_maps(&then_scope.dsl_bindings, &else_scope.dsl_bindings);
        merged.callback_mutated_record_locals =
            Self::merge_callback_mutated_record_locals(base, then_scope, else_scope);
        merged.exclusive_local_alts = Self::merge_correlated_worlds(
            base,
            (then_scope, else_scope),
            correlated_names,
            overlaps_previous,
            missing_local_is_nil,
        );
        merged
    }

    fn merge_callback_mutated_record_locals(
        base: &Scope,
        then_scope: &Scope,
        else_scope: &Scope,
    ) -> Arc<HashSet<String>> {
        let mut names = base.callback_mutated_record_locals.as_ref().clone();
        names.extend(then_scope.callback_mutated_record_locals.iter().cloned());
        names.extend(else_scope.callback_mutated_record_locals.iter().cloned());
        Arc::new(names)
    }

    /// Each branch contributes its own paths, so nested branches stay separate worlds.
    fn merge_correlated_worlds(
        base: &Scope,
        (then_scope, else_scope): (&Scope, &Scope),
        changed_names: Vec<String>,
        overlaps_previous: bool,
        missing_local_is_nil: bool,
    ) -> Option<Arc<CorrelatedWorlds>> {
        let inherits_base = |branch: &Scope| match (
            base.exclusive_local_alts.as_ref(),
            branch.exclusive_local_alts.as_ref(),
        ) {
            (Some(base_worlds), Some(branch_worlds)) => Arc::ptr_eq(base_worlds, branch_worlds),
            (None, None) => true,
            _ => false,
        };
        let forms_correlation =
            (2..=Self::MAX_PRECISE_SCOPE_MERGE_LOCALS).contains(&changed_names.len());
        let branch_keeps_worlds = !(inherits_base(then_scope) && inherits_base(else_scope))
            && (then_scope.exclusive_local_alts.is_some()
                || else_scope.exclusive_local_alts.is_some());
        if !forms_correlation && !branch_keeps_worlds {
            return if overlaps_previous {
                None
            } else {
                base.exclusive_local_alts.clone()
            };
        }

        let mut names = changed_names;
        for branch in [then_scope, else_scope] {
            for name in branch
                .exclusive_local_alts
                .iter()
                .flat_map(|correlated| correlated.names.iter())
            {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        if names.len() > Self::MAX_PRECISE_SCOPE_MERGE_LOCALS {
            crate::guard_stats::hit(crate::guard_stats::Guard::CorrelationLocals);
            return None;
        }
        let mut worlds = Vec::new();
        for branch in [then_scope, else_scope] {
            match branch.exclusive_local_alts.as_deref() {
                Some(correlated) => {
                    for world in &correlated.worlds {
                        worlds.push(Self::project_correlated_world(
                            base,
                            branch,
                            &names,
                            Some((correlated, world)),
                            missing_local_is_nil,
                        )?);
                    }
                }
                None => worlds.push(Self::project_correlated_world(
                    base,
                    branch,
                    &names,
                    None,
                    missing_local_is_nil,
                )?),
            }
        }
        if worlds.len() > Self::MAX_CORRELATED_WORLDS {
            crate::guard_stats::hit(crate::guard_stats::Guard::CorrelatedWorlds);
            return None;
        }
        CorrelatedWorlds { names, worlds }
            .normalized()
            .map(Arc::new)
    }

    fn project_correlated_world(
        base: &Scope,
        branch: &Scope,
        names: &[String],
        world: Option<(&CorrelatedWorlds, &Vec<Type>)>,
        missing_local_is_nil: bool,
    ) -> Option<Vec<Type>> {
        names
            .iter()
            .map(|name| {
                world
                    .and_then(|(correlated, world)| {
                        correlated.index_of(name).map(|index| world[index].clone())
                    })
                    .or_else(|| branch.get(name).or_else(|| base.get(name)).cloned())
                    .or_else(|| missing_local_is_nil.then_some(Type::Nil))
            })
            .collect()
    }

    fn is_exclusive_join_type(ty: &Type) -> bool {
        match ty {
            Type::Record(_) | Type::Hash(_, _) | Type::Array(_) | Type::Tuple(_) => true,
            Type::Union(parts) => parts.iter().any(Self::is_exclusive_join_type),
            _ => false,
        }
    }

    pub(in crate::inference) fn merge_block_scope_locals(
        &self,
        base: &Scope,
        block_scope: &Scope,
        local_names: &HashSet<String>,
    ) -> Scope {
        let mut masked = block_scope.clone();
        masked.join_next_locals();
        masked.join_break_locals();
        masked.remove_locals(local_names);
        let mut merged = self.merge_scope_locals(base, base, &masked);
        merged.return_types = masked.return_types.clone();
        merged.enumerator_yielded_types = masked.enumerator_yielded_types.clone();
        merged.next_types = base.next_types.clone();
        merged.break_types = base.break_types.clone();
        merged.next_locals = base.next_locals.clone();
        merged.break_locals = base.break_locals.clone();
        merged.jump_entry_locals = base.jump_entry_locals.clone();
        merged.self_override = base.self_override.clone();
        merged
    }

    /// A block that certainly ran replaces the outer locals it assigns. A mutation may repeat
    /// with each run, so it keeps the widening of an ordinary block merge.
    pub(in crate::inference) fn replace_with_block_scope_locals(
        &self,
        base: &Scope,
        block_scope: &Scope,
        block: &ruby_prism::BlockNode<'_>,
        local_names: &HashSet<String>,
    ) -> Scope {
        let mut merged = self.merge_block_scope_locals(base, block_scope, local_names);
        let joined;
        let block_scope = if block_scope.next_locals.is_some() || block_scope.break_locals.is_some()
        {
            let mut scope = block_scope.clone();
            scope.join_next_locals();
            scope.join_break_locals();
            joined = scope;
            &joined
        } else {
            block_scope
        };
        for name in block_flow::block_assigned_local_names(block) {
            if !local_names.contains(&name)
                && let Some(ty) = block_scope.get(&name)
            {
                merged.set(&name, ty.clone());
            }
        }
        merged
    }

    /// `loop_scope` continues from `base`, so its collected outputs already hold the ones of
    /// `base`.
    pub(in crate::inference) fn merge_loop_scope_locals(
        &self,
        base: &Scope,
        loop_scope: &Scope,
    ) -> Scope {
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
    pub(in crate::inference) fn widen_self_nesting(ty: &Type, previous: &Type) -> Option<Type> {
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

    pub(in crate::inference) fn loop_locals_stable(before: &Scope, after: &Scope) -> bool {
        before.locals.same_entries(&after.locals)
    }

    fn merge_branch_self_facts(
        then_scope: &Scope,
        else_scope: &Scope,
    ) -> Arc<HashMap<String, Type>> {
        if then_scope.self_facts.is_empty() {
            return then_scope.self_facts.clone();
        }
        if else_scope.self_facts.is_empty() {
            return else_scope.self_facts.clone();
        }
        let mut merged = HashMap::new();
        for (name, then_ty) in then_scope.self_facts.iter() {
            if let Some(else_ty) = else_scope.self_facts.get(name) {
                merged.insert(
                    name.clone(),
                    Self::merge_branch_types(then_ty.clone(), else_ty.clone()),
                );
            }
        }
        Arc::new(merged)
    }

    fn merge_branch_self_override(
        base: &Scope,
        then_scope: &Scope,
        else_scope: &Scope,
    ) -> Option<Type> {
        let then_ty = then_scope
            .self_override
            .clone()
            .or_else(|| base.self_override.clone());
        let else_ty = else_scope
            .self_override
            .clone()
            .or_else(|| base.self_override.clone());
        match (then_ty, else_ty) {
            (Some(left), Some(right)) if left == right => Some(left),
            (Some(left), Some(right)) => {
                Some(Type::from_type_vec_preserve_untyped(vec![left, right]))
            }
            _ => None,
        }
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

    pub(in crate::inference) fn merge_branch_types(left: Type, right: Type) -> Type {
        match (left, right) {
            (Type::Tuple(left), Type::Tuple(right)) => Self::merge_tuple_types(left, right),
            // An array with no elements on both sides still has none, not unknown ones.
            (Type::Array(None), Type::Array(None)) => Type::Array(None),
            (Type::Tuple(elems), Type::Array(None)) | (Type::Array(None), Type::Tuple(elems))
                if elems.is_empty() =>
            {
                Type::Array(None)
            }
            (Type::Array(left), Type::Array(right)) => {
                let merged = Type::from_type_vec(
                    [left.map(|t| *t), right.map(|t| *t)]
                        .into_iter()
                        .flatten()
                        .collect(),
                );
                Type::Array(Some(Box::new(merged)))
            }
            (Type::Tuple(left), Type::Array(right)) | (Type::Array(right), Type::Tuple(left)) => {
                let mut elems = left;
                if let Some(inner) = right {
                    elems.push(*inner);
                }
                Type::Array(Some(Box::new(Type::from_type_vec(elems))))
            }
            (Type::Record(left), Type::Record(right)) => Self::merge_record_types(left, right),
            (Type::Record(fields), hash @ Type::Hash(_, _))
            | (hash @ Type::Hash(_, _), Type::Record(fields))
                if fields.is_empty() =>
            {
                Type::from_type_vec_preserve_untyped(vec![Type::Record(Vec::new()), hash])
            }
            (Type::Record(fields), Type::Hash(key, value))
            | (Type::Hash(key, value), Type::Record(fields)) => {
                let mut value_types: Vec<Type> =
                    fields.into_iter().map(|field| field.value).collect();
                if let Some(inner) = value {
                    value_types.push(*inner);
                }
                Type::Hash(
                    Some(Box::new(key.map(|inner| *inner).unwrap_or(Type::Symbol))),
                    Some(Box::new(Type::from_type_vec(value_types))),
                )
            }
            (left, right)
                if Self::nominal_base_name(&left) == Some("Set")
                    && Self::nominal_base_name(&right) == Some("Set") =>
            {
                let left_elem = Self::set_element_type(&left).unwrap_or(Type::Untyped);
                let right_elem = Self::set_element_type(&right).unwrap_or(Type::Untyped);
                Self::set_type(Self::merge_set_element_types(left_elem, right_elem))
            }
            (left, right) => Type::from_type_vec_preserve_untyped(vec![left, right]),
        }
    }

    fn merge_tuple_types(left: Vec<Type>, right: Vec<Type>) -> Type {
        if left.len() == right.len() {
            Type::Tuple(
                left.into_iter()
                    .zip(right)
                    .map(|(lhs, rhs)| Self::merge_branch_types(lhs, rhs))
                    .collect(),
            )
        } else {
            let mut elems = left;
            elems.extend(right);
            Type::Array(Some(Box::new(Type::from_type_vec(elems))))
        }
    }

    fn merge_record_types(left: Vec<RecordField>, right: Vec<RecordField>) -> Type {
        let mut ordered_keys: Vec<RecordKey> = left.iter().map(|field| field.key.clone()).collect();
        for key in right.iter().map(|field| field.key.clone()) {
            if !ordered_keys.contains(&key) {
                ordered_keys.push(key);
            }
        }

        let mut merged = Vec::new();
        for key in ordered_keys {
            let left_field = left.iter().find(|field| field.key == key);
            let right_field = right.iter().find(|field| field.key == key);
            match (left_field, right_field) {
                (Some(lhs), Some(rhs)) => merged.push(RecordField {
                    key: key.clone(),
                    value: Self::merge_branch_types(lhs.value.clone(), rhs.value.clone()),
                    optional: lhs.optional || rhs.optional,
                }),
                (Some(lhs), None) => merged.push(RecordField {
                    key: key.clone(),
                    value: lhs.value.clone(),
                    optional: true,
                }),
                (None, Some(rhs)) => merged.push(RecordField {
                    key,
                    value: rhs.value.clone(),
                    optional: true,
                }),
                (None, None) => {}
            }
        }
        Type::Record(merged)
    }
}
