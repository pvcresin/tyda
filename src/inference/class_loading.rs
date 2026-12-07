//! Loading classes from stdlib, external RBS, and other sources on demand.

use super::*;

impl<'a> InferenceEngine<'a> {
    /// `untyped` for each type parameter of `class_name`: a source reference such as
    /// `class Pairs < Hash` names no arguments, but RBS rejects a generic class without them.
    pub(crate) fn untyped_type_args_for(&mut self, class_name: &str) -> Vec<rbs_ir::RbsType> {
        let class_name = class_name.trim_scope_prefix();
        self.ensure_stdlib_class(class_name);
        vec![rbs_ir::RbsType::Untyped; self.registry.get_class_type_params(class_name).len()]
    }

    pub(in crate::inference) fn set_source_superclass(
        &mut self,
        class_name: &str,
        superclass: &str,
        is_absolute: bool,
    ) {
        self.registry
            .set_superclass_with_absolute(class_name, superclass, is_absolute);
        let type_args = self.untyped_type_args_for(superclass);
        self.registry
            .set_superclass_type_args(class_name, type_args);
    }

    /// A reopened core class (`class Hash`) is declared with the core type parameters.
    pub(in crate::inference) fn record_source_class_definition(
        &mut self,
        class_name: &str,
        loc: SourceLocation,
    ) {
        self.registry.record_source_definition(class_name, loc);
        if let Some(loader) = self.lazy_loader {
            loader.copy_class_type_params_into(class_name, &mut self.registry);
        }
    }

    pub(in crate::inference) fn ensure_stdlib_class(&mut self, class_name: &str) {
        if let Some(loader) = self.lazy_loader {
            for stdlib_class in [class_name, "Kernel"] {
                if self.merged_stdlib_classes.contains(stdlib_class) {
                    continue;
                }
                self.merged_stdlib_classes.insert(stdlib_class.to_string());
                if loader.merge_class_into(stdlib_class, &mut self.registry) {
                    self.class_loads += 1;
                    continue;
                }
                if let Some((head, _)) = stdlib_class.split_once("::")
                    && loader.is_loadable_namespace_head(head)
                    && self.merged_stdlib_classes.insert(head.to_string())
                    && loader.merge_class_into(head, &mut self.registry)
                {
                    self.class_loads += 1;
                }
            }
        }
    }

    pub(in crate::inference) fn ensure_external_class(&mut self, class_name: &str) {
        // Absolute references (`include ::Foo`, `class X < ::Bar`) carry a leading `::` that is not part of the stored registry / external key, so normalize before lookup — otherwise the external class (and its nested `ClassMethods`) never merges in the lazy per-file path.
        let class_name = class_name.trim_scope_prefix();
        self.ensure_replay_workspace_class(class_name);
        if self.merged_external_classes.contains(class_name) {
            return;
        }
        if self.suppress_external_merge {
            return;
        }
        let mut merged = false;
        if let Some(external_rbs) = self.external_rbs
            && external_rbs
                .class_data_for(class_name)
                .is_some_and(ClassData::has_type_substance)
        {
            self.registry.merge_rbs_class_from(external_rbs, class_name);
            // The workspace decides the `void` convention once returns resolve; a class read
            // from it carries that decision.
            for method_name in external_rbs.void_when_unknown_methods_of(class_name) {
                self.registry.update_method_return_type_variant(
                    class_name,
                    &method_name,
                    false,
                    Type::Void,
                );
            }
            merged = true;
        }

        // Generated declarations (`sorbet/rbi/`) compose with the source definition rather than being shadowed by it: a project class defined in Ruby can still owe part of its surface to tapioca dsl RBI (schema attributes, scopes), exactly as Sorbet composes source with RBI.
        // The merge is additive — an existing method variant wins over the RBI one — so source stays authoritative.
        if let (Some(lazy_rbi_loader), Some(stdlib_loader)) =
            (self.lazy_rbi_loader, self.lazy_loader)
        {
            merged =
                lazy_rbi_loader.merge_class_into(class_name, &mut self.registry, stdlib_loader)
                    || merged;
        }

        if !merged {
            if Self::is_sorbet_runtime_module(class_name) && !self.registry.has_class(class_name) {
                self.synthesize_sorbet_runtime_module(class_name);
            }
            self.merged_external_classes.insert(class_name.to_string());
            return;
        }

        self.merged_external_classes.insert(class_name.to_string());
        self.class_loads += 1;

        let Some(class_data) = self.registry.class_data_for(class_name) else {
            return;
        };
        let mixins = class_data.mixins.clone();
        let superclass_is_absolute = class_data.superclass_is_absolute;

        if let Some(superclass) = self.registry.get_superclass(class_name).map(str::to_string) {
            if superclass_is_absolute {
                self.ensure_external_class(&superclass);
            } else {
                self.ensure_external_class_in_scope(class_name, &superclass);
            }
        }
        for mixin in mixins {
            self.ensure_external_class_in_scope(class_name, &mixin.module_name);
        }
        // By the `include M` convention, `M::ClassMethods` can be resolved as the includer's class methods, so once the module itself is merged, also explicitly load the nested `ClassMethods`. The gem's actual implementation does `base.extend(ClassMethods)` in a `self.included` hook (Concern just formalizes this), but a tapioca-generated RBI strips the body, so that hook edge isn't visible statically.
        // ClassMethods is a nested constant, not a mixin edge, so it needs to be loaded separately.
        self.ensure_external_class(&crate::sym::join_scope(class_name, "ClassMethods"));
        self.forget_column_accessors_replaced_elsewhere(class_name);
    }

    /// A class body in another source may replace a column accessor the schema generated
    /// (`serialize :settings`, `def settings`), and that body is merged only after this file.
    /// Until then the accessor is unknown here, like any method another file defines, so calls
    /// to it wait for the merged definition instead of taking the column type. The class whose
    /// table has the column keeps the accessor when its body is in this source.
    fn forget_column_accessors_replaced_elsewhere(&mut self, class_name: &str) {
        let Some(bodies) = &self.source_class_bodies else {
            return;
        };
        // A replay that reads the merged registry has the real accessors.
        if self.replay_loads_workspace_classes || bodies.contains(class_name) {
            return;
        }
        let Some(names) = self
            .external_rbs
            .and_then(|registry| registry.source_accessor_overrides(class_name))
        else {
            return;
        };
        let forgotten: Vec<(String, Sym)> = names
            .iter()
            .filter_map(|name| {
                let (owner, false) = self.registry.first_method_call_owner_cached(
                    class_name,
                    name.as_str(),
                    false,
                )?
                else {
                    return None;
                };
                (!bodies.contains(owner.as_ref())
                    && self
                        .registry
                        .is_schema_column_accessor(owner.as_ref(), name.as_str()))
                .then(|| (owner.to_string(), *name))
            })
            .collect();
        for (owner, name) in forgotten {
            let Some(accessor) = self
                .registry
                .lookup_method_def(&owner, name.as_str(), false)
                .cloned()
            else {
                continue;
            };
            self.registry
                .remove_method_variant(&owner, name.as_str(), false);
            // An ancestor's method of the same name would answer the read here, while the
            // merged registry still reaches the column accessor first.
            if self
                .registry
                .first_method_call_owner_cached(class_name, name.as_str(), false)
                .is_some_and(|(exposed, _)| exposed.as_ref() != owner)
            {
                self.registry.add_method_def(&owner, accessor);
                self.registry.clear_owner_lookup_cache_after_method_change();
            }
        }
    }

    fn ensure_external_class_in_scope(&mut self, scope_class: &str, raw_name: &str) {
        let raw = raw_name.trim_scope_prefix();
        if raw.is_empty() {
            return;
        }
        let mut scope = scope_class;
        loop {
            if !scope.is_empty() {
                let candidate = crate::sym::join_scope(scope, raw);
                if candidate != scope_class {
                    self.ensure_external_class(&candidate);
                    if self
                        .registry
                        .class_data_for(&candidate)
                        .is_some_and(ClassData::has_type_substance)
                    {
                        return;
                    }
                }
            }
            match scope.rfind_scope_sep() {
                Some(idx) => scope = &scope[..idx],
                None => break,
            }
        }
        self.ensure_external_class(raw);
    }

    fn is_sorbet_runtime_module(class_name: &str) -> bool {
        matches!(class_name, "T::Sig" | "T::Helpers" | "T::Generic")
    }

    /// Sorbet's runtime modules are library declarations, not user code, so they are never rendered.
    fn synthesize_sorbet_runtime_module(&mut self, class_name: &str) {
        let methods: &[&str] = match class_name {
            "T::Sig" => &["sig"],
            "T::Helpers" => &[
                "abstract!",
                "interface!",
                "final!",
                "sealed!",
                "mixes_in_class_methods",
                "requires_ancestor",
            ],
            "T::Generic" => &["type_member", "type_template"],
            _ => return,
        };
        self.registry.set_is_module(class_name, true);
        for name in methods {
            self.registry.add_method_def_if_missing(
                class_name,
                MethodDef {
                    name: Sym::new(*name),
                    param_infos: Vec::new(),
                    raw_return_type: Type::Untyped,
                    sorbet_modifier_comments: Vec::new(),
                    rbs_annotated: false,
                    origin: MethodOrigin::RbsFile,
                    attr_ivar: None,
                    is_singleton: false,
                    rbs_method_types: Default::default(),
                    extra_overloads: Vec::new(),
                    loc: None,
                },
            );
        }
    }

    pub(in crate::inference) fn ensure_class_available(&mut self, class_name: &str) {
        self.ensure_class_available_with_ancestors(class_name, 0);
    }

    /// An attr reader of a class from another file keeps its ivar writers in the external registry; its deferred value resolves against the declarations loaded here.
    pub(crate) fn resolve_attr_reader_with_external(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        if let Some(ty) =
            self.registry
                .resolve_attr_reader_return_type(class_name, method_name, is_singleton)
        {
            return Some(ty);
        }
        let external = self.external_rbs?;
        if let Some(ty) =
            external.resolve_attr_reader_return_type(class_name, method_name, is_singleton)
        {
            return Some(ty);
        }
        let ivar_ty = external.attr_reader_ivar_type(class_name, method_name, is_singleton)?;
        let mut classes = std::collections::BTreeSet::new();
        external.collect_deferred_receiver_classes(&ivar_ty, &mut classes);
        for class in classes {
            self.ensure_class_available(&class);
        }
        let resolved =
            self.registry
                .resolve_deferred_refs_for_context(class_name, is_singleton, &ivar_ty);
        (resolved != Type::Untyped && !TypeRegistry::type_contains_param_ref_static(&resolved))
            .then_some(resolved)
    }

    pub(crate) fn class_declared_in_any_source(&self, class_name: &str) -> bool {
        self.registry.class_data_for(class_name).is_some()
            || self
                .external_rbs
                .is_some_and(|registry| registry.class_data_for(class_name).is_some())
            || self
                .lazy_rbi_loader
                .is_some_and(|loader| loader.knows_class(class_name))
    }

    pub(in crate::inference) fn ensure_class_available_with_ancestors(
        &mut self,
        class_name: &str,
        depth: usize,
    ) {
        const MAX_DEPTH: usize = 16;
        if depth >= MAX_DEPTH {
            crate::guard_stats::hit(crate::guard_stats::Guard::AncestorLoadDepth);
            return;
        }
        let generation = self.registry.class_generation();
        if self.ancestor_walk_memo_generation == generation
            && self.ancestor_walk_memo.contains(class_name)
        {
            return;
        }
        self.walk_class_ancestors(class_name, depth);
        // A full walk that changed no class only tried loads that cannot succeed later
        // without some class changing first. A suppressed walk skipped external loads.
        if depth == 0
            && !self.suppress_external_merge
            && self.registry.class_generation() == generation
        {
            if self.ancestor_walk_memo_generation != generation {
                self.ancestor_walk_memo.clear();
                self.ancestor_walk_memo_generation = generation;
            }
            self.ancestor_walk_memo.insert(class_name.to_string());
        }
    }

    fn walk_class_ancestors(&mut self, class_name: &str, depth: usize) {
        self.ensure_stdlib_class(class_name);
        self.ensure_external_class(class_name);
        self.ensure_plugin_class_declaration(class_name);
        let mixin_targets: Vec<String> = self
            .registry
            .class_data_for(class_name)
            .map(|data| {
                data.mixins
                    .iter()
                    .map(|mixin| mixin.module_name.as_ref().to_string())
                    .collect()
            })
            .unwrap_or_default();
        for target in mixin_targets {
            self.ensure_class_available_with_ancestors(&target, depth + 1);
        }
        if let Some(parent) = self
            .registry
            .get_superclass(class_name)
            .map(|s| s.to_string())
        {
            self.ensure_class_available_with_ancestors(&parent, depth + 1);
        }
    }
}
