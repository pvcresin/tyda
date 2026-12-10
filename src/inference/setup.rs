//! Construction of the engine, per-file configuration, and feature switches.

use super::*;

fn next_proc_literal_nonce() -> std::num::NonZeroU32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let nonce = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::num::NonZeroU32::new(nonce).unwrap_or(std::num::NonZeroU32::MIN)
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn from_file_analysis_snapshot(
        cached: &FileAnalysisSnapshot,
        lazy_loader: &'a LazyRbsLoader,
    ) -> Self {
        let registry =
            if cached.facts.registry.class_count() == 0 && cached.method_body_summary.is_empty() {
                TypeRegistry::new()
            } else {
                cached.materialize_registry()
            };
        Self::from_materialized_snapshot(
            registry,
            cached.hover_index.clone(),
            DiagnosticReplayMeta {
                file_path: cached.file_path.clone(),
                project_root: cached.project_root.clone(),
                required_stdlib_features: cached.required_stdlib_features.clone(),
                required_stdlib_feature_loads: cached.required_stdlib_feature_loads.clone(),
                method_required_stdlib_feature_loads: cached
                    .method_required_stdlib_feature_loads
                    .clone(),
                rails_mode: cached.rails_mode,
                dsl_activation: cached.dsl_activation.clone(),
                ruby_version: cached.ruby_version,
                rails_version: cached.rails_version,
            },
            lazy_loader,
        )
    }

    pub(in crate::inference) fn from_owned_file_analysis_snapshot(
        cached: FileAnalysisSnapshot,
        lazy_loader: &'a LazyRbsLoader,
    ) -> Self {
        let (registry, hover_index, meta) = cached.into_materialized_registry();
        Self::from_materialized_snapshot(registry, hover_index, meta, lazy_loader)
    }

    fn from_materialized_snapshot(
        mut registry: TypeRegistry,
        hover_index: HoverIndex,
        meta: DiagnosticReplayMeta,
        lazy_loader: &'a LazyRbsLoader,
    ) -> Self {
        let required_stdlib_features = meta.required_stdlib_features;
        let required_stdlib_feature_loads = meta.required_stdlib_feature_loads;
        let method_required_stdlib_feature_loads = meta.method_required_stdlib_feature_loads;
        for feature in &required_stdlib_features {
            lazy_loader.merge_feature_into(feature, &mut registry);
        }
        let stdlib_feature_extensions =
            Self::collect_stdlib_feature_extensions(lazy_loader, &required_stdlib_features);
        Self {
            registry,
            constants: HashMap::new(),
            constant_name_sequences: HashMap::new(),
            lazy_loader: Some(lazy_loader),
            lazy_rbi_loader: None,
            merged_stdlib_classes: FxHashSet::default(),
            required_stdlib_features,
            required_stdlib_feature_loads,
            method_required_stdlib_feature_loads,
            active_source_call: None,
            stdlib_feature_extensions,
            unresolved_constant_reads: 0,
            pending_constant_writes: FxHashMap::default(),
            pending_constant_names: FxHashSet::default(),
            late_ivar_reads: FxHashSet::default(),
            external_rbs: None,
            merged_external_classes: FxHashSet::default(),
            source_class_bodies: None,
            value_used_self_calls: std::cell::RefCell::new(None),
            class_loads: 0,
            ancestor_walk_memo: FxHashSet::default(),
            ancestor_walk_memo_generation: 0,
            ancestry_query_memo: Default::default(),
            file_path: meta.file_path,
            project_root: meta.project_root,
            record_hover_snapshots: true,
            block_pass_chain: BlockPassChain::Open,
            in_discarded_block_walk: false,
            value_walked_blocks: FxHashSet::default(),
            unwalked_receiver_blocks: FxHashSet::default(),
            self_write_summaries: SelfWriteSummaries::default(),
            unbound_block_return: None,
            record_annotated_method_body_hover_snapshots: false,
            analyzing_rbi_declaration: false,
            var_snapshots: hover_index.snapshots,
            first_walk_call_snapshots: hover_index.first_walk_call_snapshots,
            coverage_recorder: None,
            blockless_return_capture: None,
            proc_param_calls: None,
            late_block_forwards: Vec::new(),
            ivar_mutations_by_method: HashMap::new(),
            replaying_method_body: false,
            inferring_macro_template: false,
            macro_define_method_offsets: Vec::new(),
            separate_yield_block_params: HashSet::new(),
            param_dependent_bodies: Vec::new(),
            replay_bodies: None,
            action_guards: HashMap::new(),
            definition_snapshots: hover_index.definition_snapshots,
            pending_constant_definition_snapshots: Vec::new(),
            arg_check_sites: hover_index.arg_check_sites,
            arg_check_site_index: FxHashMap::default(),
            arg_check_site_index_len: 0,
            method_return_sites: hover_index.method_return_sites,
            unresolved_constant_sites: hover_index.unresolved_constant_sites,
            missing_record_key_sites: hover_index.missing_record_key_sites,
            file_deps: crate::dep_graph::FileDeps::default(),
            rails_mode: meta.rails_mode,
            dsl_activation: meta.dsl_activation,
            ruby_version: meta.ruby_version,
            rails_version: meta.rails_version,
            with_options_stack: Vec::new(),
            inline_assertion_comments: Vec::new(),
            self_bind_comments: Vec::new(),
            deferred_method_bodies: Vec::new(),
            suppressed_body_call_sites: BTreeMap::new(),
            replayed_body_facts: HashMap::new(),
            grades_replayed_sites: false,
            replayed_body_sites: HashMap::new(),
            active_method_body: None,
            active_loop_entry_scopes: None,
            module_function_mirrors: Vec::new(),
            refinement_methods: HashMap::new(),
            refinement_modules: HashMap::new(),
            refinement_uses: Vec::new(),
            active_refinements: HashSet::new(),
            class_variables: HashMap::new(),
            global_variables: HashMap::new(),
            singleton_ivars: HashMap::new(),
            context_free_type_cache: HashMap::new(),
            receiver_ref_memo_scratch: FxHashMap::default(),
            receiver_ref_visiting_scratch: FxHashSet::default(),
            class_comment_index: None,
            universal_singleton_tail_preloaded: false,
            collecting_concern_included: false,
            suppress_external_merge: false,
            replay_loads_workspace_classes: false,
            replay_workspace_classes: FxHashSet::default(),
            case_when_narrowing_enabled: false,
            source_base_case_equality_override: false,
            source_case_equality_defs: HashMap::new(),
            source_predicate_effects: HashMap::new(),
            source_predicate_narrowing_enabled: false,
            source_predicate_callers: FxHashSet::default(),
            literal_block_flows: LiteralBlockFlowMemo::default(),
            proc_literals: FxHashMap::default(),
            proc_literal_nonce: next_proc_literal_nonce(),
            pending_proc_call_writes: None,
            in_source_case_equality_guard: false,
            defer_unresolved_body_call_sites: false,
            track_deferred_block_receiver_bodies: false,
            read_settled_ivars: false,
            bare_super_target_returns: FxHashMap::default(),
            replayed_callee_names: FxHashSet::default(),
            suppress_body_call_sites: false,
            receiver_type_override: None,
            local_fact_dispatch_span: None,
            argument_watch: Vec::new(),
            argument_watch_frames: Vec::new(),
            dispatching_typed_receiver_arm: false,
            lexical_parent_stack: Vec::new(),
            lexical_skipped_scopes: Vec::new(),
            current_cref: None,
            singleton_constants: HashMap::new(),
            looking_up_singleton_constants_of: None,
            cvar_owner_override: None,
            global_variable_aliases: HashMap::new(),
            method_body_contexts: HashMap::new(),
            regexp_block_captures: Vec::new(),
            class_instance_ivar_writes: HashMap::new(),
            top_level_scope: Scope::default(),
        }
    }

    pub fn new() -> Self {
        Self {
            registry: TypeRegistry::new(),
            constants: HashMap::new(),
            constant_name_sequences: HashMap::new(),
            lazy_loader: None,
            lazy_rbi_loader: None,
            merged_stdlib_classes: FxHashSet::default(),
            required_stdlib_features: Vec::new(),
            required_stdlib_feature_loads: Vec::new(),
            method_required_stdlib_feature_loads: Vec::new(),
            active_source_call: None,
            stdlib_feature_extensions: FxHashMap::default(),
            unresolved_constant_reads: 0,
            pending_constant_writes: FxHashMap::default(),
            pending_constant_names: FxHashSet::default(),
            late_ivar_reads: FxHashSet::default(),
            external_rbs: None,
            merged_external_classes: FxHashSet::default(),
            source_class_bodies: None,
            value_used_self_calls: std::cell::RefCell::new(None),
            class_loads: 0,
            ancestor_walk_memo: FxHashSet::default(),
            ancestor_walk_memo_generation: 0,
            ancestry_query_memo: Default::default(),
            file_path: None,
            project_root: None,
            record_hover_snapshots: true,
            block_pass_chain: BlockPassChain::Open,
            in_discarded_block_walk: false,
            value_walked_blocks: FxHashSet::default(),
            unwalked_receiver_blocks: FxHashSet::default(),
            self_write_summaries: SelfWriteSummaries::default(),
            unbound_block_return: None,
            record_annotated_method_body_hover_snapshots: false,
            analyzing_rbi_declaration: false,
            var_snapshots: Vec::new(),
            first_walk_call_snapshots: Vec::new(),
            coverage_recorder: None,
            blockless_return_capture: None,
            proc_param_calls: None,
            late_block_forwards: Vec::new(),
            ivar_mutations_by_method: HashMap::new(),
            replaying_method_body: false,
            inferring_macro_template: false,
            macro_define_method_offsets: Vec::new(),
            separate_yield_block_params: HashSet::new(),
            param_dependent_bodies: Vec::new(),
            replay_bodies: None,
            action_guards: HashMap::new(),
            definition_snapshots: Vec::new(),
            pending_constant_definition_snapshots: Vec::new(),
            arg_check_sites: Vec::new(),
            arg_check_site_index: FxHashMap::default(),
            arg_check_site_index_len: 0,
            method_return_sites: Vec::new(),
            unresolved_constant_sites: Vec::new(),
            missing_record_key_sites: Vec::new(),
            file_deps: crate::dep_graph::FileDeps::default(),
            rails_mode: false,
            dsl_activation: DslActivation::default(),
            ruby_version: None,
            rails_version: None,
            with_options_stack: Vec::new(),
            inline_assertion_comments: Vec::new(),
            self_bind_comments: Vec::new(),
            deferred_method_bodies: Vec::new(),
            suppressed_body_call_sites: BTreeMap::new(),
            replayed_body_facts: HashMap::new(),
            grades_replayed_sites: false,
            replayed_body_sites: HashMap::new(),
            active_method_body: None,
            active_loop_entry_scopes: None,
            module_function_mirrors: Vec::new(),
            refinement_methods: HashMap::new(),
            refinement_modules: HashMap::new(),
            refinement_uses: Vec::new(),
            active_refinements: HashSet::new(),
            class_variables: HashMap::new(),
            global_variables: HashMap::new(),
            singleton_ivars: HashMap::new(),
            context_free_type_cache: HashMap::new(),
            receiver_ref_memo_scratch: FxHashMap::default(),
            receiver_ref_visiting_scratch: FxHashSet::default(),
            class_comment_index: None,
            universal_singleton_tail_preloaded: false,
            collecting_concern_included: false,
            suppress_external_merge: false,
            replay_loads_workspace_classes: false,
            replay_workspace_classes: FxHashSet::default(),
            case_when_narrowing_enabled: false,
            source_base_case_equality_override: false,
            source_case_equality_defs: HashMap::new(),
            source_predicate_effects: HashMap::new(),
            source_predicate_narrowing_enabled: false,
            source_predicate_callers: FxHashSet::default(),
            literal_block_flows: LiteralBlockFlowMemo::default(),
            proc_literals: FxHashMap::default(),
            proc_literal_nonce: next_proc_literal_nonce(),
            pending_proc_call_writes: None,
            in_source_case_equality_guard: false,
            defer_unresolved_body_call_sites: false,
            track_deferred_block_receiver_bodies: false,
            read_settled_ivars: false,
            bare_super_target_returns: FxHashMap::default(),
            replayed_callee_names: FxHashSet::default(),
            suppress_body_call_sites: false,
            receiver_type_override: None,
            local_fact_dispatch_span: None,
            argument_watch: Vec::new(),
            argument_watch_frames: Vec::new(),
            dispatching_typed_receiver_arm: false,
            lexical_parent_stack: Vec::new(),
            lexical_skipped_scopes: Vec::new(),
            current_cref: None,
            singleton_constants: HashMap::new(),
            looking_up_singleton_constants_of: None,
            cvar_owner_override: None,
            global_variable_aliases: HashMap::new(),
            method_body_contexts: HashMap::new(),
            regexp_block_captures: Vec::new(),
            class_instance_ivar_writes: HashMap::new(),
            top_level_scope: Scope::default(),
        }
    }

    pub fn set_rails_mode(&mut self, enabled: bool) {
        self.rails_mode = enabled;
        if enabled && self.dsl_activation.auto_detected.is_empty() {
            self.dsl_activation = DslActivation::with_rails_mode(true);
            self.ancestor_walk_memo.clear();
        }
        self.registry
            .set_rails_string_inflections(self.rails_feature_enabled());
        self.registry
            .set_rails_view_helpers(self.rails_feature_enabled());
    }

    pub(in crate::inference) fn is_collecting_concern_included(&self) -> bool {
        self.collecting_concern_included
    }

    pub(crate) fn merge_required_stdlib_features(
        &mut self,
        features: impl IntoIterator<Item = String>,
    ) {
        let features: Vec<String> = features.into_iter().collect();
        for feature in &features {
            if !self.required_stdlib_features.contains(feature) {
                self.required_stdlib_features.push(feature.clone());
            }
        }
        if let Some(loader) = self.lazy_loader {
            for feature in &features {
                loader.merge_feature_into(feature, &mut self.registry);
            }
            self.stdlib_feature_extensions =
                Self::collect_stdlib_feature_extensions(loader, &self.required_stdlib_features);
        }
    }

    fn collect_stdlib_feature_extensions(
        loader: &LazyRbsLoader,
        features: &[String],
    ) -> StdlibFeatureExtensions {
        let mut extensions = StdlibFeatureExtensions::default();
        for feature in features {
            for extension in loader.feature_extensions(feature).iter() {
                extensions
                    .entry(extension.method.clone())
                    .or_default()
                    .push((
                        extension.owner.clone(),
                        extension.is_singleton,
                        feature.clone(),
                    ));
            }
        }
        extensions
    }

    /// A method that a required stdlib feature adds is hidden from calls that run before the require.
    pub(in crate::inference) fn stdlib_feature_method_unloaded(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        if !self.stdlib_feature_extensions.contains_key(method_name) {
            return false;
        }
        self.registry
            .resolve_method_call_owners(class_name, method_name, is_singleton)
            .into_iter()
            .next()
            .is_some_and(|(owner, owner_is_singleton)| {
                self.stdlib_feature_owner_unloaded(&owner, method_name, owner_is_singleton)
            })
    }

    /// A deferred call would later resolve without the call position, so settle it here.
    pub(in crate::inference) fn drop_unloaded_stdlib_feature_refs(
        &self,
        ty: Type,
        method_name: &str,
    ) -> Type {
        match ty {
            Type::ReceiverMethodRef(receiver, name)
                if name.as_str() == method_name
                    && self
                        .type_to_class_name(&receiver)
                        .is_some_and(|class_name| {
                            self.stdlib_feature_method_unloaded(
                                &class_name,
                                method_name,
                                matches!(*receiver, Type::Singleton(_)),
                            )
                        }) =>
            {
                Type::Untyped
            }
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| self.drop_unloaded_stdlib_feature_refs(part, method_name))
                    .collect(),
            ),
            other => other,
        }
    }

    pub(in crate::inference) fn stdlib_feature_owner_unloaded(
        &self,
        owner: &str,
        method_name: &str,
        owner_is_singleton: bool,
    ) -> bool {
        let Some(extensions) = self.stdlib_feature_extensions.get(method_name) else {
            return false;
        };
        let mut providers = extensions
            .iter()
            .filter(|(extension_owner, extension_singleton, _)| {
                extension_owner == owner && *extension_singleton == owner_is_singleton
            })
            .peekable();
        providers.peek().is_some()
            && providers.all(|(_, _, feature)| !self.stdlib_feature_loaded(feature))
            && self
                .registry
                .lookup_method_def(owner, method_name, owner_is_singleton)
                .is_some_and(|method| method.origin.is_rbs_file_source())
    }

    pub(crate) fn set_required_stdlib_feature_loads(&mut self, loads: Vec<(String, usize)>) {
        self.required_stdlib_feature_loads = loads;
    }

    pub(crate) fn set_method_required_stdlib_feature_loads(
        &mut self,
        loads: Vec<(usize, usize, String, usize)>,
    ) {
        self.method_required_stdlib_feature_loads = loads;
    }

    pub(crate) fn stdlib_feature_loaded(&self, feature: &str) -> bool {
        if !self
            .required_stdlib_features
            .iter()
            .any(|loaded| loaded == feature)
        {
            return false;
        }
        match self.active_source_call {
            Some(context) if context.in_method_body => {
                self.required_stdlib_feature_loads
                    .iter()
                    .any(|(loaded, _)| loaded == feature)
                    || self.method_stdlib_feature_loaded_at(feature, context.start_offset)
            }
            Some(context) => self
                .required_stdlib_feature_loads
                .iter()
                .any(|(loaded, offset)| loaded == feature && *offset < context.start_offset),
            None => false,
        }
    }

    pub(crate) fn method_stdlib_feature_loaded_at(
        &self,
        feature: &str,
        call_offset: usize,
    ) -> bool {
        self.method_required_stdlib_feature_loads.iter().any(
            |(body_start, body_end, loaded, load_offset)| {
                loaded == feature
                    && *body_start < call_offset
                    && call_offset < *body_end
                    && *load_offset < call_offset
            },
        )
    }

    pub fn set_record_hover_snapshots(&mut self, enabled: bool) {
        self.record_hover_snapshots = enabled;
    }

    pub(crate) fn set_record_coverage(&mut self, enabled: bool) {
        self.coverage_recorder = enabled.then(crate::coverage::CoverageRecorder::default);
    }

    pub fn set_analyzing_rbi_declaration(&mut self, enabled: bool) {
        self.analyzing_rbi_declaration = enabled;
    }

    pub(crate) fn set_source_class_bodies(&mut self, names: FxHashSet<String>) {
        self.source_class_bodies = Some(names);
    }

    pub fn set_defer_unresolved_body_call_sites(&mut self, enabled: bool) {
        self.defer_unresolved_body_call_sites = enabled;
    }

    pub(crate) fn set_source_base_case_equality_override(&mut self, enabled: bool) {
        self.source_base_case_equality_override = enabled;
    }

    pub(crate) fn record_source_case_equality_overrides(
        &mut self,
        base_class_dispatch: bool,
        numeric_dispatch: bool,
        block_given_override: bool,
    ) {
        self.registry.record_source_case_equality_overrides(
            base_class_dispatch,
            numeric_dispatch,
            block_given_override,
        );
    }

    pub(crate) fn set_track_deferred_block_receiver_bodies(&mut self, enabled: bool) {
        self.track_deferred_block_receiver_bodies = enabled;
    }

    pub fn set_record_annotated_method_body_hover_snapshots(&mut self, enabled: bool) {
        self.record_annotated_method_body_hover_snapshots = enabled;
    }

    pub fn set_dsl_activation(&mut self, activation: DslActivation) {
        self.rails_mode = activation.rails_mode_compat();
        self.dsl_activation = activation;
        self.ancestor_walk_memo.clear();
        self.registry
            .set_rails_string_inflections(self.rails_feature_enabled());
        self.registry
            .set_rails_view_helpers(self.rails_feature_enabled());
    }

    pub fn set_ruby_version(&mut self, version: Option<RubyVersion>) {
        self.ruby_version = version;
    }

    pub fn set_rails_version(&mut self, version: Option<RailsVersion>) {
        self.rails_version = version;
        self.registry.set_rails_version(version);
    }

    pub fn set_file_path(&mut self, path: &str) {
        self.file_path = Some(SharedPath::from(path));
    }

    pub fn set_inline_assertion_comments(&mut self, comments: Vec<InlineAssertionComment>) {
        self.inline_assertion_comments = comments;
    }

    pub fn set_self_bind_comments(&mut self, comments: Vec<SorbetSelfBindComment>) {
        self.self_bind_comments = comments;
    }

    pub fn set_project_root(&mut self, root: PathBuf) {
        self.project_root = Some(root);
    }

    pub fn merge_alias_call_sites(&mut self) {
        self.registry.merge_alias_call_sites();
    }

    pub fn has_self_calls_reaching_subclass_returns(&self) -> bool {
        self.registry.has_self_calls_reaching_subclass_returns()
    }

    pub fn registry(&self) -> &TypeRegistry {
        &self.registry
    }

    pub fn add_type_alias(&mut self, alias_name: &str, ty: Type) {
        self.registry.set_type_alias(alias_name, ty);
    }

    pub fn pre_load_rbs(&mut self, rbs_registry: &TypeRegistry) {
        self.registry.merge_user_rbs_registry(rbs_registry);
    }

    pub fn set_external_rbs(&mut self, rbs_registry: &'a TypeRegistry) {
        self.external_rbs = Some(rbs_registry);
        self.ancestor_walk_memo.clear();
    }

    pub fn set_lazy_loader(&mut self, loader: &'a LazyRbsLoader) {
        self.lazy_loader = Some(loader);
        self.ancestor_walk_memo.clear();
    }

    pub fn set_lazy_rbi_loader(&mut self, loader: &'a LazyRbiLoader) {
        self.lazy_rbi_loader = Some(loader);
        self.ancestor_walk_memo.clear();
        self.registry.set_generated_artifacts_present(true);
    }

    fn effective_ruby_version(&self) -> RubyVersion {
        self.ruby_version.unwrap_or_else(RubyVersion::latest_stable)
    }

    pub(in crate::inference) fn dsl_enabled(&self, library: DslLibrary) -> bool {
        self.dsl_activation.is_enabled(library)
    }

    pub(in crate::inference) fn any_dsl_enabled(&self, libraries: &[DslLibrary]) -> bool {
        libraries
            .iter()
            .copied()
            .any(|library| self.dsl_enabled(library))
    }

    pub(in crate::inference) fn rails_feature_enabled(&self) -> bool {
        self.rails_mode || self.dsl_activation.rails_mode_compat()
    }

    pub(in crate::inference) fn action_controller_helpers_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::ActionControllerHelpers)
    }

    pub(in crate::inference) fn action_mailer_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::ActionMailer)
    }

    pub(in crate::inference) fn active_hash_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::ActiveHash)
    }

    pub(in crate::inference) fn draper_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::Draper)
    }

    pub(in crate::inference) fn current_attributes_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::ActiveSupportCurrentAttributes)
    }

    pub(in crate::inference) fn shrine_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::Shrine)
    }

    pub(in crate::inference) fn devise_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::Devise)
    }

    pub(in crate::inference) fn discard_dsl_enabled(&self) -> bool {
        self.dsl_enabled(DslLibrary::Discard)
    }

    pub(in crate::inference) fn supports_data_define(&self) -> bool {
        true
    }

    pub(in crate::inference) fn supports_numbered_params(&self) -> bool {
        true
    }

    pub(in crate::inference) fn supports_forwarding_syntax(&self) -> bool {
        true
    }

    pub(in crate::inference) fn supports_pattern_matching(&self) -> bool {
        true
    }

    pub(in crate::inference) fn supports_pin_pattern(&self) -> bool {
        true
    }

    pub(in crate::inference) fn supports_anonymous_block_forwarding(&self) -> bool {
        self.effective_ruby_version() >= RubyVersion::new(3, 1, 0)
    }

    pub(in crate::inference) fn supports_anonymous_rest_params(&self) -> bool {
        self.effective_ruby_version() >= RubyVersion::new(3, 2, 0)
    }

    pub(in crate::inference) fn supports_hash_value_omission(&self) -> bool {
        self.effective_ruby_version() >= RubyVersion::new(3, 1, 0)
    }

    pub(in crate::inference) fn supports_it_parameter(&self) -> bool {
        self.effective_ruby_version() >= RubyVersion::new(3, 3, 0)
    }

    fn effective_rails_version(&self) -> RailsVersion {
        self.rails_version
            .unwrap_or_else(RailsVersion::latest_stable)
    }

    pub(in crate::inference) fn rails_at_least(&self, major: u16, minor: u16) -> bool {
        self.effective_rails_version() >= RailsVersion::new(major, minor, 0)
    }
}
