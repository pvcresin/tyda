//! Turning the engine state into a registry or a file analysis snapshot.

use super::*;

impl<'a> InferenceEngine<'a> {
    pub fn build_subclass_index(&mut self) {
        self.registry.build_subclass_index();
    }

    pub fn ensure_subclass_index(&mut self) {
        self.registry.ensure_subclass_index();
    }

    pub fn finalize_pending_scoped_type_refs(&mut self) {
        self.registry.finalize_pending_scoped_type_refs();
    }

    fn ensure_implicit_object_superclass(&mut self) {
        let needs_superclass = self
            .registry
            .class_data_for("Object")
            .is_some_and(|data| data.user_defined && !data.is_module && data.superclass.is_none());
        if needs_superclass {
            self.ensure_class_available("Object");
        }
    }

    pub fn into_registry(mut self) -> TypeRegistry {
        self.ensure_implicit_object_superclass();
        self.registry
    }

    pub fn into_registry_and_deps(mut self) -> (TypeRegistry, crate::dep_graph::FileDeps) {
        self.ensure_implicit_object_superclass();
        (self.registry, self.file_deps)
    }

    fn dedup_hover_snapshots(
        snapshots: Vec<HoverSnapshot>,
    ) -> (Vec<HoverSnapshot>, Vec<HoverSnapshot>) {
        let mut seen: rustc_hash::FxHashMap<(usize, usize), usize> =
            rustc_hash::FxHashMap::with_capacity_and_hasher(snapshots.len(), Default::default());
        let mut out = Vec::with_capacity(snapshots.len());
        let mut first_walk_call_snapshots = Vec::new();
        for snap in snapshots {
            let key = (snap.start, snap.end);
            if let Some(index) = seen.get(&key).copied() {
                if Self::hover_snapshot_upgrades(&out[index], &snap) {
                    let replaced = std::mem::replace(&mut out[index], snap);
                    if matches!(replaced.target, HoverTarget::MethodCall { .. }) {
                        first_walk_call_snapshots.push(replaced);
                    }
                }
            } else {
                seen.insert(key, out.len());
                out.push(snap);
            }
        }
        (out, first_walk_call_snapshots)
    }

    /// Blocks are walked once without and once with declared param types, so the
    /// same span can get a snapshot with untyped parts first and a typed one later.
    /// A destructure slot of an untyped value is untyped too.
    fn hover_type_has_untyped_part(ty: &Type) -> bool {
        match ty {
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _) => Self::hover_type_has_untyped_part(subject),
            _ => Self::type_contains_untyped(ty),
        }
    }

    pub(crate) fn hover_snapshot_upgrades(
        current: &HoverSnapshot,
        candidate: &HoverSnapshot,
    ) -> bool {
        let upgrades = |current: &Type, candidate: &Type| {
            Self::hover_type_has_untyped_part(current)
                && !Self::hover_type_has_untyped_part(candidate)
        };
        match (&current.target, &candidate.target) {
            (HoverTarget::Value(current_ty), HoverTarget::Value(candidate_ty)) => {
                upgrades(current_ty, candidate_ty)
            }
            (
                HoverTarget::MethodCall {
                    receiver_type: current_receiver,
                    ..
                },
                HoverTarget::MethodCall {
                    receiver_type: candidate_receiver,
                    ..
                },
            ) => current.name == candidate.name && upgrades(current_receiver, candidate_receiver),
            _ => false,
        }
    }

    pub fn into_file_analysis_snapshot(mut self) -> FileAnalysisSnapshot {
        self.ensure_implicit_object_superclass();
        self.resolve_pending_constant_definition_snapshots();
        let (snapshots, first_walk_call_snapshots) =
            Self::dedup_hover_snapshots(self.var_snapshots);
        FileAnalysisSnapshot {
            facts: FileFacts {
                registry: self.registry,
            },
            method_body_summary: MethodBodySummary::default(),
            param_dependent_bodies: self.param_dependent_bodies,
            hover_index: HoverIndex {
                snapshots,
                first_walk_call_snapshots,
                definition_snapshots: self.definition_snapshots,
                arg_check_sites: self.arg_check_sites,
                method_return_sites: self.method_return_sites,
                unresolved_constant_sites: self.unresolved_constant_sites,
                missing_record_key_sites: self.missing_record_key_sites,
            },
            coverage: self
                .coverage_recorder
                .take()
                .map(|recorder| recorder.finish()),
            file_path: self.file_path,
            project_root: self.project_root,
            required_stdlib_features: self.required_stdlib_features,
            required_stdlib_feature_loads: self.required_stdlib_feature_loads,
            method_required_stdlib_feature_loads: self.method_required_stdlib_feature_loads,
            rails_mode: self.rails_mode,
            dsl_activation: self.dsl_activation,
            ruby_version: self.ruby_version,
            rails_version: self.rails_version,
        }
    }

    pub(crate) fn collect_top_level_hovers_isolated(
        &mut self,
        program: &ruby_prism::ProgramNode<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let facts_registry = self.registry.clone();
        let constants = self.constants.clone();
        let constant_name_sequences = self.constant_name_sequences.clone();
        let merged_stdlib_classes = self.merged_stdlib_classes.clone();
        let merged_external_classes = self.merged_external_classes.clone();
        let file_deps = self.file_deps.clone();
        let mut top_scope = Scope::default();
        for node in program.statements().body().iter() {
            self.collect_top_level_hover(&node, parse_result, &mut top_scope);
        }
        self.registry = facts_registry;
        self.constants = constants;
        self.constant_name_sequences = constant_name_sequences;
        self.merged_stdlib_classes = merged_stdlib_classes;
        self.merged_external_classes = merged_external_classes;
        self.file_deps = file_deps;
    }

    pub(crate) fn infer_node_for_hover_isolated(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let facts_registry = self.registry.clone();
        let constants = self.constants.clone();
        let constant_name_sequences = self.constant_name_sequences.clone();
        let merged_stdlib_classes = self.merged_stdlib_classes.clone();
        let merged_external_classes = self.merged_external_classes.clone();
        let file_deps = self.file_deps.clone();
        let deferred_method_bodies = self.deferred_method_bodies.clone();
        let with_options_stack = self.with_options_stack.clone();
        let _ = self.infer_node_type(class_name, node, parse_result, scope);
        self.registry = facts_registry;
        self.constants = constants;
        self.constant_name_sequences = constant_name_sequences;
        self.merged_stdlib_classes = merged_stdlib_classes;
        self.merged_external_classes = merged_external_classes;
        self.file_deps = file_deps;
        self.deferred_method_bodies = deferred_method_bodies;
        self.with_options_stack = with_options_stack;
    }

    pub fn into_file_analysis_snapshot_and_deps(
        mut self,
    ) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
        self.ensure_implicit_object_superclass();
        self.resolve_pending_constant_definition_snapshots();
        let (snapshots, first_walk_call_snapshots) =
            Self::dedup_hover_snapshots(self.var_snapshots);
        let analysis = FileAnalysisSnapshot {
            facts: FileFacts {
                registry: self.registry,
            },
            method_body_summary: MethodBodySummary::default(),
            param_dependent_bodies: self.param_dependent_bodies,
            hover_index: HoverIndex {
                snapshots,
                first_walk_call_snapshots,
                definition_snapshots: self.definition_snapshots,
                arg_check_sites: self.arg_check_sites,
                method_return_sites: self.method_return_sites,
                unresolved_constant_sites: self.unresolved_constant_sites,
                missing_record_key_sites: self.missing_record_key_sites,
            },
            coverage: self
                .coverage_recorder
                .take()
                .map(|recorder| recorder.finish()),
            file_path: self.file_path,
            project_root: self.project_root,
            required_stdlib_features: self.required_stdlib_features,
            required_stdlib_feature_loads: self.required_stdlib_feature_loads,
            method_required_stdlib_feature_loads: self.method_required_stdlib_feature_loads,
            rails_mode: self.rails_mode,
            dsl_activation: self.dsl_activation,
            ruby_version: self.ruby_version,
            rails_version: self.rails_version,
        };
        (analysis, self.file_deps)
    }
}
