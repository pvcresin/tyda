//! The lexical scope a walk carries: locals, facts, and collected jump values.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct CorrelatedWorlds {
    pub(super) names: Vec<String>,
    pub(super) worlds: Vec<Vec<Type>>,
}

impl CorrelatedWorlds {
    pub(super) fn index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|candidate| candidate == name)
    }

    /// Keeps the locals that still differ between paths. Correlation needs two of them.
    pub(super) fn normalized(self) -> Option<Self> {
        let first = self.worlds.first()?;
        let varying: Vec<usize> = (0..self.names.len())
            .filter(|&index| self.worlds.iter().any(|world| world[index] != first[index]))
            .collect();
        if varying.len() < 2 {
            return None;
        }
        let names = varying
            .iter()
            .map(|&index| self.names[index].clone())
            .collect();
        let mut worlds: Vec<Vec<Type>> = Vec::with_capacity(self.worlds.len());
        for world in &self.worlds {
            let projected: Vec<Type> = varying.iter().map(|&index| world[index].clone()).collect();
            if !worlds.contains(&projected) {
                worlds.push(projected);
            }
        }
        (worlds.len() >= 2).then_some(Self { names, worlds })
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct ExceptionEntry {
    pub(super) locals: LocalMap<Type>,
    pub(super) exception_type: Option<Type>,
    pub(super) has_unknown_exception: bool,
}

pub(super) struct JumpTargets {
    pub(super) next_types: Vec<Type>,
    pub(super) break_types: Vec<Type>,
    pub(super) next_locals: Option<Arc<HashMap<String, Type>>>,
    pub(super) break_locals: Option<Arc<HashMap<String, Type>>>,
    pub(super) jump_entry_locals: Option<LocalMap<Type>>,
}

/// `return`, `next` and `break` values a scope has collected so far.
pub(super) struct ControlOutputs {
    pub(super) return_types: Vec<Type>,
    pub(super) next_types: Vec<Type>,
    pub(super) break_types: Vec<Type>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Scope {
    pub(super) locals: LocalMap<Type>,
    pub(super) aliases: Arc<HashMap<String, AliasTarget>>,
    pub(super) definitions: LocalMap<SourceLocation>,
    pub(super) return_types: Vec<Type>,
    pub(super) next_types: Vec<Type>,
    pub(super) break_types: Vec<Type>,
    pub(super) method_name: Option<String>,
    pub(super) singleton_dispatch: bool,
    /// The scope is a class body, where `self` is the class itself.
    pub(super) class_body_self: bool,
    /// The scope is a block body, which a DSL can run with another `self`.
    pub(super) in_block: bool,
    pub(super) method_context_singleton_dispatch: Option<bool>,
    pub(super) yield_param_types: Vec<Vec<Type>>,
    pub(super) current_block_param_name: Option<String>,
    pub(super) forwarded_block: Option<(String, bool)>,
    pub(super) forwarding_rest: Option<Box<Type>>,
    pub(super) forwarding_kw: Option<Type>,
    /// State at `raise`/`fail` points, used as the rescue entry scope.
    pub(super) exception_entry: Option<Arc<ExceptionEntry>>,
    /// Locals at `next` points of the innermost loop or block, joined into its back edge.
    pub(super) next_locals: Option<Arc<HashMap<String, Type>>>,
    /// Locals at `break` points of the innermost loop or block, joined into its exit.
    pub(super) break_locals: Option<Arc<HashMap<String, Type>>>,
    /// Locals when the innermost loop or block was entered. A local still holding that value
    /// at a jump adds nothing the usual loop join does not already have.
    pub(super) jump_entry_locals: Option<LocalMap<Type>>,
    pub(super) enumerator_yielder_names: Arc<HashSet<String>>,
    pub(super) enumerator_yielded_types: Vec<Type>,
    pub(super) loop_depth: usize,
    pub(super) self_override: Option<Type>,
    pub(super) self_facts: Arc<HashMap<String, Type>>,
    pub(super) array_first_facts: Arc<HashMap<ArrayGuardKey, Type>>,
    pub(super) hash_key_facts: Arc<hash_key_flow::HashKeyFacts>,
    pub(super) array_element_facts: Arc<array_element_flow::ArrayElementFacts>,
    pub(super) exclusive_receiver_facts: Arc<receiver_attr_flow::ExclusiveReceiverFacts>,
    pub(super) runtime_facts: Arc<HashMap<String, RuntimeFact>>,
    pub(super) respond_to_guards: Arc<HashMap<String, Vec<Vec<String>>>>,
    pub(super) initialized_record_keys: Arc<HashSet<(String, String)>>,
    pub(super) callback_mutated_record_locals: Arc<HashSet<String>>,
    pub(super) local_singleton_methods: Arc<HashMap<String, HashMap<String, LocalSingletonMethod>>>,
    pub(super) active_refinements: Arc<HashSet<String>>,
    pub(super) dsl_bindings: Arc<HashMap<String, Type>>,
    pub(super) rspec_context: bool,
    pub(super) regexp_match_captures: bool,
    /// Bit `n - 1` is set when `$n` is surely a String after the last regexp match.
    pub(super) regexp_required_captures: u64,
    /// Bounded alternatives from the last then/else join, used for tuple shape
    /// and local correlation. Dropped on the next write to a tracked name.
    pub(super) exclusive_local_alts: Option<Arc<CorrelatedWorlds>>,
}

impl Scope {
    pub(crate) fn locals_len_for_stats(&self) -> String {
        format!(
            "locals={} ret={} next={} brk={} yield={} enum_yield={}",
            self.locals.len(),
            self.return_types.len(),
            self.next_types.len(),
            self.break_types.len(),
            self.yield_param_types.len(),
            self.enumerator_yielded_types.len()
        )
    }
}

/// `entry` holds the locals when the loop or block started. A local it has but a jump omits
/// still holds that value there; any other omitted local is not assigned yet and reads nil.
pub(super) fn union_jump_locals(
    left: Option<&Arc<HashMap<String, Type>>>,
    right: Option<&Arc<HashMap<String, Type>>>,
    entry: Option<&LocalMap<Type>>,
) -> Option<Arc<HashMap<String, Type>>> {
    let omitted = |name: &str, ty: &Type| match entry.and_then(|entry| entry.get(name)) {
        Some(before) => ty.clone().union_with(before.clone()),
        None => ty.clone().union_with(Type::Nil),
    };
    match (left, right) {
        (Some(left), Some(right)) if !Arc::ptr_eq(left, right) => {
            let mut merged = HashMap::with_capacity(left.len().max(right.len()));
            for (name, ty) in left.iter() {
                let joined = match right.get(name) {
                    Some(other) if other == ty => ty.clone(),
                    Some(other) => ty.clone().union_with(other.clone()),
                    None => omitted(name, ty),
                };
                merged.insert(name.clone(), joined);
            }
            for (name, ty) in right.iter() {
                if !left.contains_key(name) {
                    merged.insert(name.clone(), omitted(name, ty));
                }
            }
            Some(Arc::new(merged))
        }
        (Some(side), _) | (None, Some(side)) => Some(side.clone()),
        (None, None) => None,
    }
}

impl Scope {
    pub(super) fn fork_for_branch(&self) -> Self {
        Self {
            locals: self.locals.clone(),
            aliases: self.aliases.clone(),
            definitions: self.definitions.clone(),
            return_types: Vec::new(),
            next_types: Vec::new(),
            break_types: Vec::new(),
            method_name: self.method_name.clone(),
            singleton_dispatch: self.singleton_dispatch,
            class_body_self: self.class_body_self,
            in_block: self.in_block,
            method_context_singleton_dispatch: self.method_context_singleton_dispatch,
            yield_param_types: self.yield_param_types.clone(),
            current_block_param_name: self.current_block_param_name.clone(),
            forwarded_block: self.forwarded_block.clone(),
            forwarding_rest: self.forwarding_rest.clone(),
            forwarding_kw: self.forwarding_kw.clone(),
            exception_entry: self.exception_entry.clone(),
            next_locals: self.next_locals.clone(),
            break_locals: self.break_locals.clone(),
            jump_entry_locals: self.jump_entry_locals.clone(),
            enumerator_yielder_names: self.enumerator_yielder_names.clone(),
            enumerator_yielded_types: self.enumerator_yielded_types.clone(),
            loop_depth: self.loop_depth,
            self_override: self.self_override.clone(),
            self_facts: self.self_facts.clone(),
            array_first_facts: self.array_first_facts.clone(),
            hash_key_facts: self.hash_key_facts.clone(),
            array_element_facts: self.array_element_facts.clone(),
            exclusive_receiver_facts: self.exclusive_receiver_facts.clone(),
            runtime_facts: self.runtime_facts.clone(),
            respond_to_guards: self.respond_to_guards.clone(),
            initialized_record_keys: self.initialized_record_keys.clone(),
            callback_mutated_record_locals: self.callback_mutated_record_locals.clone(),
            local_singleton_methods: self.local_singleton_methods.clone(),
            active_refinements: self.active_refinements.clone(),
            dsl_bindings: self.dsl_bindings.clone(),
            rspec_context: self.rspec_context,
            regexp_match_captures: self.regexp_match_captures,
            regexp_required_captures: self.regexp_required_captures,
            exclusive_local_alts: self.exclusive_local_alts.clone(),
        }
    }

    pub(super) fn fork_for_block(&self) -> Self {
        let mut scope = self.clone();
        scope.in_block = true;
        // A block in a class body is mostly a DSL block that runs on an instance later.
        if scope.class_body_self {
            scope.class_body_self = false;
            scope.singleton_dispatch = false;
        }
        scope.enter_jump_target();
        scope.clear_array_first_facts();
        scope.hash_key_facts = Arc::default();
        scope.array_element_facts = Arc::default();
        scope.exclusive_receiver_facts = Arc::default();
        scope
    }

    pub(super) fn record_exception_entry(
        &mut self,
        exception_type: Option<Type>,
        has_unknown_exception: bool,
    ) {
        self.merge_exception_from_entry(&ExceptionEntry {
            locals: self.locals.clone(),
            exception_type,
            has_unknown_exception,
        });
    }

    pub(super) fn merge_exception_from_map(&mut self, incoming: &LocalMap<Type>) {
        self.merge_exception_from_entry(&ExceptionEntry {
            locals: incoming.clone(),
            ..ExceptionEntry::default()
        });
    }

    pub(super) fn merge_exception_from_entry(&mut self, incoming: &ExceptionEntry) {
        match &self.exception_entry {
            None => self.exception_entry = Some(Arc::new(incoming.clone())),
            Some(existing) => {
                let mut joined = Vec::new();
                existing.locals.diff(&incoming.locals, |name, prev, ty| {
                    let ty = match (prev, ty) {
                        (Some(prev), Some(ty)) => prev.clone().union_with(ty.clone()),
                        (Some(only), None) | (None, Some(only)) => only.clone(),
                        (None, None) => return,
                    };
                    joined.push((name, ty));
                });
                let locals = LocalMap::with_updates(&[&existing.locals, &incoming.locals], joined);
                let exception_type = match (&existing.exception_type, &incoming.exception_type) {
                    (Some(previous), Some(current)) => {
                        Some(previous.clone().union_with(current.clone()))
                    }
                    (Some(previous), None) => Some(previous.clone()),
                    (None, Some(current)) => Some(current.clone()),
                    (None, None) => None,
                };
                self.exception_entry = Some(Arc::new(ExceptionEntry {
                    locals,
                    exception_type,
                    has_unknown_exception: existing.has_unknown_exception
                        || incoming.has_unknown_exception,
                }));
            }
        }
    }

    pub(super) fn apply_exception_entry_locals(&mut self) {
        let Some(entry) = self.exception_entry.clone() else {
            return;
        };
        for (name, ty) in entry.locals.iter() {
            self.set(name, ty.clone());
        }
    }

    pub(super) fn narrow_subject(&mut self, subject: &NarrowSubject, ty: Type) {
        match subject {
            NarrowSubject::Local(name) => self.narrow_correlated_local(name, ty),
            NarrowSubject::Ivar(name)
            | NarrowSubject::SelfMethod(name)
            | NarrowSubject::SourceRead(name) => {
                self.set_self_fact(name, ty);
            }
            NarrowSubject::HashKey(receiver, key) => {
                if InferenceEngine::truthy_only(&ty).as_ref() == Some(&ty) {
                    hash_key_flow::record_truthy_hash_key(self, receiver, key);
                }
            }
        }
    }

    pub(super) fn set_self_fact(&mut self, name: &str, ty: Type) {
        Arc::make_mut(&mut self.self_facts).insert(name.to_string(), ty);
    }

    pub(super) fn set_array_first_fact(&mut self, key: ArrayGuardKey, ty: Type) {
        Arc::make_mut(&mut self.array_first_facts).insert(key, ty);
    }

    pub(super) fn clear_array_first_facts(&mut self) {
        if !self.array_first_facts.is_empty() {
            Arc::make_mut(&mut self.array_first_facts).clear();
        }
    }

    fn narrow_correlated_local(&mut self, name: &str, ty: Type) {
        let Some(correlated) = self.exclusive_local_alts.clone() else {
            self.narrow(name, ty);
            return;
        };
        let Some(subject) = correlated.index_of(name) else {
            self.narrow(name, ty);
            return;
        };
        if !is_stable_primitive_flow_type(&ty)
            || !correlated
                .worlds
                .iter()
                .all(|world| is_stable_primitive_flow_type(&world[subject]))
        {
            self.narrow(name, ty);
            return;
        }
        let selected: Vec<&Vec<Type>> = correlated
            .worlds
            .iter()
            .filter(|world| primitive_flow_types_may_overlap(&world[subject], &ty))
            .collect();
        if selected.is_empty() {
            self.narrow(name, ty);
            return;
        }

        for (index, local) in correlated.names.iter().enumerate() {
            if index != subject {
                let joined = selected
                    .iter()
                    .map(|world| world[index].clone())
                    .reduce(InferenceEngine::merge_branch_types);
                if let Some(joined) = joined {
                    self.write_correlated_view(local, joined);
                }
            }
        }
        self.write_correlated_view(name, ty.clone());
        self.exclusive_local_alts = (selected.len() >= 2)
            .then(|| CorrelatedWorlds {
                names: correlated.names.clone(),
                worlds: selected
                    .into_iter()
                    .map(|world| {
                        let mut world = world.clone();
                        world[subject] = ty.clone();
                        world
                    })
                    .collect(),
            })
            .and_then(CorrelatedWorlds::normalized)
            .map(Arc::new);
    }

    fn write_correlated_view(&mut self, name: &str, ty: Type) {
        self.locals.insert(name, ty);
        Arc::make_mut(&mut self.aliases).remove(name);
    }

    /// An assignment gives the local one type on every path, keeping the other correlations.
    fn assign_correlated_local(&mut self, name: &str, ty: &Type) {
        let Some(index) = self
            .exclusive_local_alts
            .as_ref()
            .and_then(|correlated| correlated.index_of(name))
        else {
            return;
        };
        if let Some(correlated) = self.exclusive_local_alts.as_mut() {
            for world in &mut Arc::make_mut(correlated).worlds {
                world[index] = ty.clone();
            }
        }
    }

    pub(super) fn clear_self_facts(&mut self) {
        if !self.self_facts.is_empty() {
            Arc::make_mut(&mut self.self_facts).clear();
        }
    }

    pub(super) fn apply_self_fact_effect(&mut self, effect: &SelfFactEffect) {
        if effect.is_any() {
            self.clear_self_facts();
            return;
        }
        for ivar in effect.ivars() {
            self.invalidate_self_facts_for_ivar_write(ivar);
        }
    }

    pub(super) fn invalidate_self_facts_for_ivar_write(&mut self, ivar_name: &str) {
        if self.self_facts.is_empty() {
            return;
        }
        let needs_change = self
            .self_facts
            .keys()
            .any(|key| key == ivar_name || !key.starts_with('@'));
        if needs_change {
            Arc::make_mut(&mut self.self_facts)
                .retain(|key, _| key != ivar_name && key.starts_with('@'));
        }
    }

    pub(super) fn set(&mut self, name: &str, ty: Type) {
        self.assign_correlated_local(name, &ty);
        self.locals.insert(name, ty);
        Arc::make_mut(&mut self.aliases).remove(name);
        if self.respond_to_guards.contains_key(name) {
            Arc::make_mut(&mut self.respond_to_guards).remove(name);
        }
        Arc::make_mut(&mut self.enumerator_yielder_names).remove(name);
        Arc::make_mut(&mut self.runtime_facts).remove(name);
        Arc::make_mut(&mut self.local_singleton_methods).remove(name);
        Arc::make_mut(&mut self.callback_mutated_record_locals).remove(name);
    }

    pub(super) fn narrow(&mut self, name: &str, ty: Type) {
        self.locals.insert(name, ty);
        Arc::make_mut(&mut self.aliases).remove(name);
        self.invalidate_exclusive_local_alts(name);
    }

    pub(super) fn invalidate_exclusive_local_alts(&mut self, name: &str) {
        if self
            .exclusive_local_alts
            .as_ref()
            .is_some_and(|correlated| correlated.index_of(name).is_some())
        {
            self.exclusive_local_alts = None;
        }
    }

    pub(super) fn set_with_definition(&mut self, name: &str, ty: Type, loc: SourceLocation) {
        self.set(name, ty);
        self.set_definition(name, loc);
    }

    pub(super) fn get(&self, name: &str) -> Option<&Type> {
        self.locals.get(name)
    }

    pub(super) fn add_respond_to_guard(&mut self, name: &str, method_names: Vec<String>) {
        let guards = Arc::make_mut(&mut self.respond_to_guards)
            .entry(name.to_string())
            .or_default();
        if !guards.contains(&method_names) {
            guards.push(method_names);
        }
    }

    pub(super) fn respond_to_guards_for_local(&self, name: &str) -> Vec<Vec<String>> {
        self.respond_to_guards
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn set_runtime_fact(&mut self, name: &str, fact: RuntimeFact) {
        Arc::make_mut(&mut self.runtime_facts).insert(name.to_string(), fact);
    }

    pub(super) fn runtime_fact(&self, name: &str) -> Option<&RuntimeFact> {
        self.runtime_facts.get(name)
    }

    pub(super) fn set_dsl_binding(&mut self, name: &str, ty: Type) {
        Arc::make_mut(&mut self.dsl_bindings).insert(name.to_string(), ty);
    }

    pub(super) fn dsl_binding(&self, name: &str) -> Option<&Type> {
        self.dsl_bindings.get(name)
    }

    pub(super) fn set_local_singleton_method(
        &mut self,
        receiver: &str,
        method_name: &str,
        method: LocalSingletonMethod,
    ) {
        Arc::make_mut(&mut self.local_singleton_methods)
            .entry(receiver.to_string())
            .or_default()
            .insert(method_name.to_string(), method);
    }

    pub(super) fn local_singleton_method(
        &self,
        receiver: &str,
        method_name: &str,
    ) -> Option<&LocalSingletonMethod> {
        self.local_singleton_methods
            .get(receiver)
            .and_then(|methods| methods.get(method_name))
    }

    pub(super) fn set_alias(&mut self, name: &str, target: AliasTarget, ty: Type) {
        self.locals.insert(name, ty);
        Arc::make_mut(&mut self.aliases).insert(name.to_string(), target);
        Arc::make_mut(&mut self.runtime_facts).remove(name);
        Arc::make_mut(&mut self.local_singleton_methods).remove(name);
        self.invalidate_exclusive_local_alts(name);
    }

    pub(super) fn set_alias_with_definition(
        &mut self,
        name: &str,
        target: AliasTarget,
        ty: Type,
        loc: SourceLocation,
    ) {
        self.set_alias(name, target, ty);
        self.set_definition(name, loc);
    }

    pub(super) fn set_definition(&mut self, name: &str, loc: SourceLocation) {
        self.definitions.insert(name, loc);
    }

    pub(super) fn definition_location(&self, name: &str) -> Option<SourceLocation> {
        self.definitions.get(name).copied()
    }

    pub(super) fn resolve_alias_target(&self, name: &str) -> AliasTarget {
        let mut current = name;
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.to_string()) {
                return AliasTarget::Local(name.to_string());
            }
            match self.aliases.get(current) {
                Some(AliasTarget::Local(next)) => current = next,
                Some(other) => return other.clone(),
                None => return AliasTarget::Local(current.to_string()),
            }
        }
    }

    pub(super) fn add_return_type(&mut self, ty: Type) {
        self.return_types.push(ty);
    }

    pub(super) fn add_next_type(&mut self, ty: Type, locals: &LocalMap<Type>) {
        self.next_types.push(ty);
        if let Some(changed) = self.locals_changed_since_jump_entry(locals) {
            self.next_locals = union_jump_locals(
                self.next_locals.as_ref(),
                Some(&changed),
                self.jump_entry_locals.as_ref(),
            );
        }
    }

    pub(super) fn add_break_type(&mut self, ty: Type, locals: &LocalMap<Type>) {
        self.break_types.push(ty);
        if let Some(changed) = self.locals_changed_since_jump_entry(locals) {
            self.break_locals = union_jump_locals(
                self.break_locals.as_ref(),
                Some(&changed),
                self.jump_entry_locals.as_ref(),
            );
        }
    }

    /// The locals at a jump that differ from the loop or block entry, or `None` if none do.
    fn locals_changed_since_jump_entry(
        &self,
        locals: &LocalMap<Type>,
    ) -> Option<Arc<HashMap<String, Type>>> {
        let Some(entry) = &self.jump_entry_locals else {
            return Some(Arc::new(
                locals
                    .iter()
                    .map(|(name, ty)| (name.to_string(), ty.clone()))
                    .collect(),
            ));
        };
        let mut changed = HashMap::new();
        entry.diff(locals, |name, _, ty| {
            if let Some(ty) = ty {
                changed.insert(name.to_string(), ty.clone());
            }
        });
        (!changed.is_empty()).then(|| Arc::new(changed))
    }

    /// Starts a loop body: its `next`/`break` targets are this loop, not an outer one.
    pub(super) fn enter_jump_target(&mut self) {
        self.next_types.clear();
        self.break_types.clear();
        self.next_locals = None;
        self.break_locals = None;
        self.jump_entry_locals = Some(self.locals.clone());
    }

    /// Sets the collected outputs aside while a construct joins its branches, so that each
    /// join counts them once. `prepend_control_outputs` puts them back.
    pub(super) fn take_control_outputs(&mut self) -> ControlOutputs {
        ControlOutputs {
            return_types: std::mem::take(&mut self.return_types),
            next_types: std::mem::take(&mut self.next_types),
            break_types: std::mem::take(&mut self.break_types),
        }
    }

    pub(super) fn prepend_control_outputs(&mut self, prior: ControlOutputs) {
        self.return_types.splice(0..0, prior.return_types);
        self.next_types.splice(0..0, prior.next_types);
        self.break_types.splice(0..0, prior.break_types);
    }

    pub(super) fn take_jump_targets(&mut self) -> JumpTargets {
        JumpTargets {
            next_types: std::mem::take(&mut self.next_types),
            break_types: std::mem::take(&mut self.break_types),
            next_locals: self.next_locals.take(),
            break_locals: self.break_locals.take(),
            jump_entry_locals: self.jump_entry_locals.take(),
        }
    }

    /// Ends a loop: its `break` points reach the code after it, and the outer targets return.
    pub(super) fn leave_jump_target(&mut self, outer: JumpTargets) {
        self.join_break_locals();
        self.next_types = outer.next_types;
        self.break_types = outer.break_types;
        self.next_locals = outer.next_locals;
        self.break_locals = outer.break_locals;
        self.jump_entry_locals = outer.jump_entry_locals;
    }

    pub(super) fn join_next_locals(&mut self) {
        if let Some(locals) = self.next_locals.take() {
            self.join_jump_locals(&locals);
        }
    }

    pub(super) fn join_break_locals(&mut self) {
        if let Some(locals) = self.break_locals.take() {
            self.join_jump_locals(&locals);
        }
    }

    fn join_jump_locals(&mut self, locals: &HashMap<String, Type>) {
        for (name, ty) in locals {
            let joined = match self.get(name) {
                Some(current) if current == ty => continue,
                Some(current) => current.clone().union_with(ty.clone()),
                None => ty.clone().union_with(Type::Nil),
            };
            self.set(name, joined);
        }
    }

    pub(super) fn current_self_type(&self, class_name: &str) -> Type {
        self.self_override.clone().unwrap_or_else(|| {
            if self.singleton_dispatch {
                Type::Singleton(Sym::new(class_name))
            } else {
                Type::Class(Sym::new(class_name))
            }
        })
    }

    pub(super) fn remove_locals(&mut self, names: &HashSet<String>) {
        if names.is_empty() {
            return;
        }
        for name in names {
            self.invalidate_exclusive_local_alts(name);
        }
        for name in names {
            self.locals.remove(name);
        }
        let aliases = Arc::make_mut(&mut self.aliases);
        for name in names {
            aliases.remove(name);
        }
        if names
            .iter()
            .any(|name| self.respond_to_guards.contains_key(name))
        {
            let respond_to_guards = Arc::make_mut(&mut self.respond_to_guards);
            for name in names {
                respond_to_guards.remove(name);
            }
        }
        for name in names {
            self.definitions.remove(name);
        }
        let yielder_names = Arc::make_mut(&mut self.enumerator_yielder_names);
        for name in names {
            yielder_names.remove(name);
        }
        Arc::make_mut(&mut self.callback_mutated_record_locals)
            .retain(|name| !names.contains(name));
        let runtime_facts = Arc::make_mut(&mut self.runtime_facts);
        for name in names {
            runtime_facts.remove(name);
        }
        let singleton_methods = Arc::make_mut(&mut self.local_singleton_methods);
        for name in names {
            singleton_methods.remove(name);
        }
    }

    pub(super) fn mark_enumerator_yielder(&mut self, name: &str) {
        Arc::make_mut(&mut self.enumerator_yielder_names).insert(name.to_string());
    }

    pub(super) fn is_enumerator_yielder(&self, name: &str) -> bool {
        self.enumerator_yielder_names.contains(name)
    }

    pub(super) fn add_enumerator_yielded_type(&mut self, ty: Type) {
        self.enumerator_yielded_types.push(ty);
    }
}

pub(super) fn merge_identical_scope_maps<T: Clone + PartialEq>(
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
