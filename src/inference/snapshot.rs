//! Per-file analysis results that outlive the engine: facts, hover index, and diagnostic sites.

use super::*;

#[derive(Clone)]
pub struct FileFacts {
    pub(crate) registry: TypeRegistry,
}

impl Default for FileFacts {
    fn default() -> Self {
        Self {
            registry: TypeRegistry::new(),
        }
    }
}

impl FileFacts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn registry(&self) -> &TypeRegistry {
        &self.registry
    }

    pub fn add_type_alias(&mut self, alias_name: &str, ty: Type) {
        self.registry.set_type_alias(alias_name, ty);
    }
}

#[derive(Clone, Default)]
pub struct HoverIndex {
    pub(crate) snapshots: Vec<HoverSnapshot>,
    pub(crate) first_walk_call_snapshots: Vec<HoverSnapshot>,
    pub(crate) definition_snapshots: Vec<DefinitionSnapshot>,
    pub(crate) arg_check_sites: Vec<ArgCheckSite>,
    pub(crate) method_return_sites: Vec<MethodReturnSite>,
    pub(crate) unresolved_constant_sites: Vec<UnresolvedConstantSite>,
    pub(crate) missing_record_key_sites: Vec<MissingRecordKeySite>,
}

impl HoverIndex {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnresolvedMethodCall {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) method_name: String,
    pub(crate) unresolved_method: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArgumentTypeMismatch {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) method_name: String,
    pub(crate) param_name: String,
    pub(crate) expected: String,
    pub(crate) actual: String,
    pub(crate) receiver_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MethodReturnSite {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) class_name: String,
    pub(crate) method_name: String,
    pub(crate) is_singleton: bool,
    pub(crate) actual: Type,
    /// Return types declared directly on this Ruby definition, when present.
    /// `None` leaves an external RBS/RBI declaration to be resolved later.
    pub(crate) declared: Option<Vec<Type>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MethodReturnTypeMismatch {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) method_name: String,
    pub(crate) expected: String,
    pub(crate) actual: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MethodCallDiagnosticSites {
    pub(crate) unresolved_methods: Vec<UnresolvedMethodCall>,
    pub(crate) argument_type_mismatches: Vec<ArgumentTypeMismatch>,
    pub(crate) unresolved_constants: Vec<UnresolvedConstant>,
    pub(crate) static_sites: Vec<StaticSiteDiagnostic>,
    pub(crate) return_type_mismatches: Vec<MethodReturnTypeMismatch>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExperimentalDiagnostic {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) code: &'static str,
    pub(crate) severity: &'static str,
    pub(crate) message: String,
    pub(crate) method_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StaticSiteDiagnostic {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) code: &'static str,
    pub(crate) severity: &'static str,
    pub(crate) message: String,
    pub(crate) method_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnresolvedConstant {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
}

pub(super) struct DiagnosticReplayMeta {
    pub(super) file_path: Option<SharedPath>,
    pub(super) project_root: Option<PathBuf>,
    pub(super) required_stdlib_features: Vec<String>,
    pub(super) required_stdlib_feature_loads: Vec<(String, usize)>,
    pub(super) method_required_stdlib_feature_loads: Vec<(usize, usize, String, usize)>,
    pub(super) rails_mode: bool,
    pub(super) dsl_activation: DslActivation,
    pub(super) ruby_version: Option<RubyVersion>,
    pub(super) rails_version: Option<RailsVersion>,
}

#[derive(Clone)]
pub struct FileAnalysisSnapshot {
    pub facts: FileFacts,
    pub method_body_summary: MethodBodySummary,
    pub hover_index: HoverIndex,
    pub param_dependent_bodies: Vec<ParamDependentBody>,
    pub(crate) coverage: Option<crate::coverage::CoverageFile>,
    pub(super) file_path: Option<SharedPath>,
    pub(super) project_root: Option<PathBuf>,
    pub(super) required_stdlib_features: Vec<String>,
    pub(super) required_stdlib_feature_loads: Vec<(String, usize)>,
    pub(super) method_required_stdlib_feature_loads: Vec<(usize, usize, String, usize)>,
    pub(super) rails_mode: bool,
    pub(super) dsl_activation: DslActivation,
    pub(super) ruby_version: Option<RubyVersion>,
    pub(super) rails_version: Option<RailsVersion>,
}

impl FileAnalysisSnapshot {
    pub fn empty() -> Self {
        Self {
            facts: FileFacts::new(),
            method_body_summary: MethodBodySummary::default(),
            param_dependent_bodies: Vec::new(),
            hover_index: HoverIndex::new(),
            coverage: None,
            file_path: None,
            project_root: None,
            required_stdlib_features: Vec::new(),
            required_stdlib_feature_loads: Vec::new(),
            method_required_stdlib_feature_loads: Vec::new(),
            rails_mode: false,
            dsl_activation: DslActivation::default(),
            ruby_version: None,
            rails_version: None,
        }
    }

    pub fn from_registry(registry: TypeRegistry) -> Self {
        Self {
            facts: FileFacts { registry },
            method_body_summary: MethodBodySummary::default(),
            param_dependent_bodies: Vec::new(),
            hover_index: HoverIndex::new(),
            coverage: None,
            file_path: None,
            project_root: None,
            required_stdlib_features: Vec::new(),
            required_stdlib_feature_loads: Vec::new(),
            method_required_stdlib_feature_loads: Vec::new(),
            rails_mode: false,
            dsl_activation: DslActivation::default(),
            ruby_version: None,
            rails_version: None,
        }
    }

    pub fn registry(&self) -> &TypeRegistry {
        &self.facts.registry
    }

    /// Sites + file context for CLI `--diagnostics` judgment. Leaves merge facts
    /// in place so the caller can compact without cloning the registry.
    pub fn split_diagnostic_replay(&mut self) -> Self {
        Self {
            facts: FileFacts::new(),
            method_body_summary: MethodBodySummary::default(),
            param_dependent_bodies: Vec::new(),
            hover_index: std::mem::take(&mut self.hover_index),
            coverage: None,
            file_path: self.file_path.clone(),
            project_root: self.project_root.clone(),
            required_stdlib_features: self.required_stdlib_features.clone(),
            required_stdlib_feature_loads: self.required_stdlib_feature_loads.clone(),
            method_required_stdlib_feature_loads: self.method_required_stdlib_feature_loads.clone(),
            rails_mode: self.rails_mode,
            dsl_activation: self.dsl_activation.clone(),
            ruby_version: self.ruby_version,
            rails_version: self.rails_version,
        }
    }

    pub(super) fn materialize_registry(&self) -> TypeRegistry {
        let mut registry = self.facts.registry.clone();
        if !self.method_body_summary.is_empty() {
            registry.apply_method_body_summary(&self.method_body_summary);
        }
        registry
    }

    pub fn materialized_registry(&self) -> TypeRegistry {
        self.materialize_registry()
    }

    pub(super) fn into_materialized_registry(
        self,
    ) -> (TypeRegistry, HoverIndex, DiagnosticReplayMeta) {
        let mut registry = self.facts.registry;
        if !self.method_body_summary.is_empty() {
            registry.apply_method_body_summary(&self.method_body_summary);
        }
        (
            registry,
            self.hover_index,
            DiagnosticReplayMeta {
                file_path: self.file_path,
                project_root: self.project_root,
                required_stdlib_features: self.required_stdlib_features,
                required_stdlib_feature_loads: self.required_stdlib_feature_loads,
                method_required_stdlib_feature_loads: self.method_required_stdlib_feature_loads,
                rails_mode: self.rails_mode,
                dsl_activation: self.dsl_activation,
                ruby_version: self.ruby_version,
                rails_version: self.rails_version,
            },
        )
    }

    pub fn merge_registry(&mut self, registry: &TypeRegistry) {
        self.facts.registry.merge_rbs_registry(registry);
    }

    pub fn apply_to_registry(&self, registry: &mut TypeRegistry) {
        if self.apply_to_registry_deferred(registry) {
            registry.invalidate_resolve_cache();
        }
    }

    pub(crate) fn apply_to_registry_deferred(&self, registry: &mut TypeRegistry) -> bool {
        registry.merge_rbs_registry_preserving_user_defined(self.registry());
        if !self.method_body_summary.is_empty() {
            registry.apply_method_body_summary_deferred(&self.method_body_summary)
        } else {
            false
        }
    }

    pub fn compact_file_local_facts(&mut self) {
        if let Some(ref file_path) = self.file_path {
            self.facts.registry.finalize_pending_call_site_summaries();
            self.method_body_summary = self.facts.registry.take_method_body_summary(file_path);
            self.facts.registry.retain_file_facts(file_path);
            self.facts.registry.shrink_to_fit_after_compact();
            self.method_body_summary.shrink_to_fit();
        }
    }

    pub fn compact_current_pass_facts(&mut self) {
        let Some(file_path) = self.file_path.clone() else {
            return;
        };
        let keep: HashSet<String> = self
            .facts
            .registry
            .file_contribution_names()
            .iter()
            .cloned()
            .collect();
        if keep.is_empty() {
            return;
        }
        self.facts.registry.finalize_pending_call_site_summaries();
        self.method_body_summary = self
            .facts
            .registry
            .take_method_body_summary(file_path.as_ref());
        self.method_body_summary
            .call_sites_by_class
            .retain(|(class_name, _)| keep.contains(class_name.as_ref()));
        self.method_body_summary
            .ivar_types_by_class
            .retain(|(class_name, _)| keep.contains(class_name.as_ref()));
        self.method_body_summary
            .method_block_meta_by_class
            .retain(|(class_name, _)| keep.contains(class_name.as_ref()));
        self.facts.registry.retain_current_pass_facts();
        self.facts.registry.shrink_to_fit_after_compact();
        self.method_body_summary.shrink_to_fit();
    }

    pub fn deep_breakdown(
        &self,
        seen: &mut rustc_hash::FxHashSet<usize>,
    ) -> crate::registry::RegistryDeepBytes {
        let mut b = self.facts.registry.deep_breakdown(seen);
        self.method_body_summary.accumulate_deep_bytes(&mut b, seen);
        b
    }

    /// Drops the method body facts, except what a blockless call returns: other files resolve
    /// calls to these methods against the skeleton.
    pub fn strip_method_body_summary(&mut self) {
        let summary = std::mem::take(&mut self.method_body_summary);
        self.method_body_summary.method_block_meta_by_class = summary
            .method_block_meta_by_class
            .into_iter()
            .filter_map(|(class_name, class_meta)| {
                let keep = |side: std::collections::HashMap<_, MethodBlockMeta>| {
                    side.into_iter()
                        .filter_map(|(name, meta)| {
                            meta.blockless_return.map(|ty| {
                                (
                                    name,
                                    MethodBlockMeta {
                                        blockless_return: Some(ty),
                                        ..MethodBlockMeta::default()
                                    },
                                )
                            })
                        })
                        .collect::<std::collections::HashMap<_, _>>()
                };
                let class_meta = crate::registry::ClassMethodBlockMeta {
                    instance: keep(class_meta.instance),
                    singleton: keep(class_meta.singleton),
                };
                (!class_meta.instance.is_empty() || !class_meta.singleton.is_empty())
                    .then_some((class_name, class_meta))
            })
            .collect();
    }

    pub fn strip_base_context(&mut self) {
        self.file_path = None;
        self.project_root = None;
        self.rails_mode = false;
        self.dsl_activation = DslActivation::default();
        self.ruby_version = None;
        self.rails_version = None;
    }

    pub fn methods_for_file(&self, file_path: &str) -> Vec<(String, MethodSig)> {
        if self.method_body_summary.is_empty() {
            self.facts.registry.methods_for_file(file_path)
        } else {
            self.materialize_registry().methods_for_file(file_path)
        }
    }

    pub fn hover_at(
        &self,
        source: &str,
        byte_offset: usize,
        lazy_loader: &LazyRbsLoader,
        external_registry: Option<&TypeRegistry>,
    ) -> Option<crate::analysis::HoverResult> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        engine.find_hover_at(source, byte_offset)
    }

    pub fn call_receiver_type_at(
        &self,
        byte_offset: usize,
        lazy_loader: &LazyRbsLoader,
        external_registry: Option<&TypeRegistry>,
    ) -> Option<Type> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        engine.find_call_receiver_type_at(byte_offset)
    }

    pub(crate) fn unresolved_method_calls(
        &self,
        lazy_loader: &LazyRbsLoader,
        external_registry: Option<&TypeRegistry>,
    ) -> Vec<UnresolvedMethodCall> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        engine.unresolved_method_calls_for_snapshots()
    }

    pub(crate) fn argument_type_mismatches(
        &self,
        lazy_loader: &LazyRbsLoader,
        lazy_rbi_loader: Option<&LazyRbiLoader>,
        external_registry: Option<&TypeRegistry>,
    ) -> Vec<ArgumentTypeMismatch> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        if let Some(rbi) = lazy_rbi_loader {
            engine.set_lazy_rbi_loader(rbi);
        }
        engine.argument_type_mismatches_for_sites()
    }

    pub(crate) fn method_call_diagnostics(
        &self,
        lazy_loader: &LazyRbsLoader,
        lazy_rbi_loader: Option<&LazyRbiLoader>,
        external_registry: Option<&TypeRegistry>,
    ) -> MethodCallDiagnosticSites {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        Self::collect_method_call_diagnostics(&mut engine, lazy_rbi_loader, external_registry)
    }

    pub(crate) fn method_call_diagnostics_into(
        self,
        lazy_loader: &LazyRbsLoader,
        lazy_rbi_loader: Option<&LazyRbiLoader>,
        external_registry: Option<&TypeRegistry>,
    ) -> MethodCallDiagnosticSites {
        let mut engine = InferenceEngine::from_owned_file_analysis_snapshot(self, lazy_loader);
        Self::collect_method_call_diagnostics(&mut engine, lazy_rbi_loader, external_registry)
    }

    fn collect_method_call_diagnostics<'a>(
        engine: &mut InferenceEngine<'a>,
        lazy_rbi_loader: Option<&'a LazyRbiLoader>,
        external_registry: Option<&'a TypeRegistry>,
    ) -> MethodCallDiagnosticSites {
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        if let Some(rbi) = lazy_rbi_loader {
            engine.set_lazy_rbi_loader(rbi);
        }
        let unresolved = engine.unresolved_method_calls_for_snapshots();
        let call_sites = engine.take_coalesced_arg_check_sites();
        let static_sites = engine.static_site_diagnostics_for_sites(&call_sites);
        let mismatches = engine.argument_type_mismatches_for_call_sites(&call_sites);
        let unresolved_constants = engine.unresolved_constant_refs_for_sites();
        let return_mismatches = engine.method_return_type_mismatches_for_sites();
        MethodCallDiagnosticSites {
            unresolved_methods: unresolved,
            argument_type_mismatches: mismatches,
            unresolved_constants,
            static_sites,
            return_type_mismatches: return_mismatches,
        }
    }

    pub(crate) fn experimental_check_diagnostics(
        &self,
        lazy_loader: &LazyRbsLoader,
        lazy_rbi_loader: Option<&LazyRbiLoader>,
        external_registry: Option<&TypeRegistry>,
    ) -> Vec<ExperimentalDiagnostic> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        if let Some(rbi) = lazy_rbi_loader {
            engine.set_lazy_rbi_loader(rbi);
        }
        engine.experimental_checks_for_sites()
    }

    pub fn method_definition_sig_at(
        &self,
        byte_offset: usize,
        lazy_loader: &LazyRbsLoader,
        external_registry: Option<&TypeRegistry>,
    ) -> Option<MethodSig> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        engine.method_definition_sig_at(byte_offset)
    }

    pub(crate) fn definition_lookup_target_at(
        &self,
        byte_offset: usize,
        lazy_loader: &LazyRbsLoader,
        external_registry: Option<&TypeRegistry>,
    ) -> Option<DefinitionLookupTarget> {
        let mut engine = InferenceEngine::from_file_analysis_snapshot(self, lazy_loader);
        if let Some(registry) = external_registry {
            engine.set_external_rbs(registry);
        }
        engine.definition_lookup_target_at(byte_offset)
    }
}
