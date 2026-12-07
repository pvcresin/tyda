//! Ruby code that extends a class at runtime: mixin hooks that open their target, and class
//! macros written in Ruby source that include modules or define methods on the caller.

use super::*;

impl TypeRegistry {
    pub(crate) fn mark_mixin_hook_opens_base(&mut self, module_name: &str, hook_kind: &MixinKind) {
        self.class_data_mut(module_name)
            .cold_mut()
            .opening_mixin_hooks |= hook_kind.hook_bit();
    }

    /// Whether a mixin of a walked class runs a hook that changes the class in a way Tyda
    /// does not model. `extend` is not part of the ancestor walk, so every mixin kind of a
    /// walked class is checked here, and so are the mixins those hooks add, whether or not
    /// they were applied yet.
    pub(super) fn walked_closure_runs_opening_mixin_hook(&self, classes: &[String]) -> bool {
        let mut pending: Vec<(String, MixinKind)> = Vec::new();
        for class_name in classes {
            let Some(data) = self.class_data.get(class_name.as_str()) else {
                continue;
            };
            for mixin in &data.mixins {
                let owner = self.resolve_scoped_class_ref(class_name, mixin.module_name.as_ref());
                pending.push((owner, mixin.kind.clone()));
            }
        }
        let mut seen: Vec<(String, MixinKind)> = Vec::new();
        while let Some((owner, kind)) = pending.pop() {
            if seen.contains(&(owner.clone(), kind.clone())) {
                continue;
            }
            if let Some(owner_data) = self.class_data.get(owner.as_str()) {
                if owner_data
                    .cold_opt()
                    .is_some_and(|cold| cold.opening_mixin_hooks & kind.hook_bit() != 0)
                {
                    return true;
                }
                for hook_mixin in owner_data.hook_mixins_by_kind(&kind) {
                    let target = self
                        .resolve_mixin_hook_mixin_target(&owner, hook_mixin.module_name.as_ref());
                    pending.push((target, hook_mixin.kind.clone()));
                }
            }
            seen.push((owner, kind));
        }
        false
    }

    pub(crate) fn record_macro_surface_facts(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        facts: Option<MacroSurfaceFacts>,
    ) {
        let method_name = Sym::new(method_name);
        let has_entry = self
            .class_data
            .get(class_name)
            .and_then(|data| data.cold_opt())
            .is_some_and(|cold| {
                cold.macro_surface_facts
                    .iter()
                    .any(|entry| entry.method == method_name && entry.is_singleton == is_singleton)
            });
        if !has_entry && facts.is_none() {
            return;
        }
        let entries = &mut self
            .class_data_mut(class_name)
            .cold_mut()
            .macro_surface_facts;
        entries
            .retain(|entry| !(entry.method == method_name && entry.is_singleton == is_singleton));
        entries.extend(facts);
    }

    fn macro_surface_facts(
        &self,
        owner: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<&MacroSurfaceFacts> {
        self.class_data
            .get(owner)?
            .cold_opt()?
            .macro_surface_facts
            .iter()
            .find(|entry| entry.method == method_name && entry.is_singleton == is_singleton)
    }

    fn is_source_method(&self, owner: &str, method_name: &str, is_singleton: bool) -> bool {
        self.lookup_method_def(owner, method_name, is_singleton)
            .is_some_and(|method| !method.origin.is_rbs_file_source() && method.loc.is_some())
    }

    /// The source method a receiverless class-body call on `class_name` runs, if any.
    fn source_class_macro_owner(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<(SharedName, bool)> {
        let (owner, is_singleton) =
            self.first_method_call_owner_cached(class_name, method_name, true)?;
        self.is_source_method(&owner, method_name, is_singleton)
            .then_some((owner, is_singleton))
    }

    /// Applies what a class macro written in Ruby source does to the calling class: its
    /// static mixins on self are added, and a body that defines methods Tyda does not replay
    /// leaves the class surface open. Macros it calls in turn are followed. Returns whether
    /// a mixin was added, or `None` when no definition of the macro is known yet.
    pub(crate) fn apply_source_class_macro_surface(
        &mut self,
        class_name: &str,
        macro_name: &str,
    ) -> Option<bool> {
        let (owner, is_singleton) =
            self.first_method_call_owner_cached(class_name, macro_name, true)?;
        if !self.is_source_method(&owner, macro_name, is_singleton) {
            return Some(false);
        }
        // The last field says whether every call of the root macro reaches the method.
        let mut pending = vec![(owner, Sym::new(macro_name), is_singleton, true)];
        let mut visited: Vec<(SharedName, Sym, bool, bool)> = Vec::new();
        let mut mixins: Vec<(String, MixinKind)> = Vec::new();
        let mut opens = false;
        while let Some(entry) = pending.pop() {
            if visited.contains(&entry) {
                continue;
            }
            let (owner, method, is_singleton, definite) = &entry;
            if let Some(facts) =
                self.macro_surface_facts(owner.as_ref(), method.as_str(), *is_singleton)
            {
                opens |= facts.defines_methods;
                if *definite {
                    for (module_name, kind) in facts.mixins.iter() {
                        let target = self
                            .resolve_mixin_hook_mixin_target(owner.as_ref(), module_name.as_str());
                        mixins.push((target, kind.clone()));
                    }
                } else {
                    opens |= !facts.mixins.is_empty();
                }
                for (call, call_definite) in facts.calls.iter() {
                    if let Some((callee_owner, callee_singleton)) =
                        self.source_class_macro_owner(class_name, call.as_str())
                    {
                        pending.push((
                            callee_owner,
                            *call,
                            callee_singleton,
                            *definite && *call_definite,
                        ));
                    }
                }
            }
            visited.push(entry);
        }
        let mut added_mixin = false;
        for (module_name, kind) in mixins {
            self.mark_user_defined(class_name);
            added_mixin |= self.add_mixin(class_name, &module_name, kind);
        }
        if opens {
            self.mark_dynamic_method_surface(class_name);
        }
        Some(added_mixin)
    }

    pub(crate) fn push_unresolved_class_macro_call(&mut self, class_name: &str, macro_name: &str) {
        let macro_name = Sym::new(macro_name);
        let calls = &mut self
            .class_data_mut(class_name)
            .cold_mut()
            .unresolved_class_macro_calls;
        if !calls.contains(&macro_name) {
            calls.push(macro_name);
            self.mixin_hook_mixins_applied = false;
        }
    }

    /// Names of source methods that can change a caller's surface: they add a mixin or define
    /// methods themselves, or call a method of such a name. Most unresolved class-body calls
    /// are not among them.
    fn surface_changing_macro_names(&self) -> rustc_hash::FxHashSet<Sym> {
        let facts = || {
            self.class_data
                .values()
                .filter_map(|data| data.cold_opt())
                .flat_map(|cold| cold.macro_surface_facts.iter())
        };
        let mut names: rustc_hash::FxHashSet<Sym> = facts()
            .filter(|facts| facts.defines_methods || !facts.mixins.is_empty())
            .map(|facts| facts.method)
            .collect();
        if names.is_empty() {
            return names;
        }
        loop {
            let callers: Vec<Sym> = facts()
                .filter(|facts| {
                    !names.contains(&facts.method)
                        && facts.calls.iter().any(|(call, _)| names.contains(call))
                })
                .map(|facts| facts.method)
                .collect();
            if callers.is_empty() {
                return names;
            }
            names.extend(callers);
        }
    }

    /// Applies the class macros that had no definition when their call was collected.
    /// Returns whether any class gained a mixin.
    pub(super) fn apply_class_macro_surfaces(&mut self) -> bool {
        let macro_names = self.surface_changing_macro_names();
        if macro_names.is_empty() {
            return false;
        }
        let calls: Vec<(Sym, Sym)> = self
            .class_data
            .iter()
            .filter_map(|(class_name, data)| Some((*class_name, data.cold_opt()?)))
            .flat_map(|(class_name, cold)| {
                cold.unresolved_class_macro_calls
                    .iter()
                    .filter(|name| macro_names.contains(*name))
                    .map(move |name| (class_name, *name))
            })
            .collect();
        let mut added_mixin = false;
        for (class_name, macro_name) in calls {
            added_mixin |= self
                .apply_source_class_macro_surface(class_name.as_str(), macro_name.as_str())
                .unwrap_or(false);
        }
        added_mixin
    }

    pub(crate) fn push_deferred_constant_mixin(
        &mut self,
        scope: &str,
        entry: DeferredConstantMixin,
    ) {
        self.file_contribution_names.insert(scope.to_string());
        let entries = &mut self
            .class_data_mut(scope)
            .cold_mut()
            .deferred_constant_mixins;
        if !entries.contains(&entry) {
            entries.push(entry);
        }
        self.mixin_hook_mixins_applied = false;
    }

    /// Adds deferred `Receiver.include Module` calls to receivers that are now known.
    pub(super) fn apply_deferred_constant_mixins(&mut self) {
        let mut jobs: Vec<(String, Option<String>, MixinKind)> = Vec::new();
        for (scope, data) in &self.class_data {
            let Some(cold) = data.cold_opt() else {
                continue;
            };
            for entry in &cold.deferred_constant_mixins {
                let receiver = self.resolve_mixin_hook_mixin_target(scope, entry.receiver.as_str());
                if !self
                    .class_data
                    .get(receiver.as_str())
                    .is_some_and(|data| data.has_type_substance())
                {
                    continue;
                }
                let module = entry
                    .module
                    .map(|module| self.resolve_mixin_hook_mixin_target(scope, module.as_str()));
                jobs.push((receiver, module, entry.kind.clone()));
            }
        }
        for (receiver, module, kind) in jobs {
            match module {
                Some(module) => {
                    self.add_mixin(&receiver, &module, kind);
                }
                None => self.mark_dynamic_method_surface(&receiver),
            }
        }
    }
}
