use crate::prism_compat::LocationExt;
use ruby_prism::{self as prism, Node};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::inference::hover::TypeExplanation;
use crate::inference::{FileAnalysisSnapshot, InferenceEngine};
use crate::project::{DslActivation, ProjectVersions, detect_realtime_dsl_from_source};
use crate::rbs::display::user_facing_type;
use crate::rbs::inline::extract_inline_assertion_comments;
use crate::rbs::stdlib_loader::LazyRbsLoader;
use crate::registry::TypeRegistry;
use crate::registry::{ParamReplayRequest, ParamReplayResult};

pub(crate) struct AnalysisQueryLocation<'a> {
    pub(crate) file_path: &'a str,
    pub(crate) line: usize,
    pub(crate) byte_column: usize,
}

pub(crate) struct TypeExplanationLimits {
    pub(crate) max_depth: usize,
    pub(crate) max_steps: usize,
}
use crate::sorbet::annotations::{
    extract_annotation_comments, extract_sig_source, extract_sorbet_comment_type_aliases,
    sorbet_comment_mode,
};
use crate::sorbet::comments::extract_sorbet_self_bind_comments;
use crate::sorbet::rbi::LazyRbiLoader;
use crate::types::{MethodSig, Type};

/// 64MiB because a deep AST can exhaust the default worker stack (~2MiB); this is just a virtual reservation, so it's RSS-neutral.
pub const ANALYSIS_WORKER_STACK_SIZE: usize = 64 * 1024 * 1024;
const UNUSED_IGNORE_DIAGNOSTIC_CODE: &str = "unused_ignore";
const UNUSED_IGNORE_DIAGNOSTIC_MESSAGE: &str =
    "Diagnostic ignore comment does not match any diagnostic on this line";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DependencyCollection {
    Enabled,
    Disabled,
}

impl DependencyCollection {
    fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HoverSnapshotMode {
    Record,
    Coverage,
    Skip,
}

impl HoverSnapshotMode {
    fn should_record(self) -> bool {
        matches!(self, Self::Record)
    }

    fn should_record_coverage(self) -> bool {
        matches!(self, Self::Coverage)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AnnotatedBodyHoverMode {
    Enabled,
    Disabled,
}

impl AnnotatedBodyHoverMode {
    fn should_record(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QueryAnalysisMode {
    HoverSnapshots,
    FileFactsOnly,
}

impl QueryAnalysisMode {
    fn hover_snapshot_mode(self) -> HoverSnapshotMode {
        match self {
            Self::HoverSnapshots => HoverSnapshotMode::Record,
            Self::FileFactsOnly => HoverSnapshotMode::Skip,
        }
    }

    fn annotated_body_hover_mode(self) -> AnnotatedBodyHoverMode {
        match self {
            Self::HoverSnapshots => AnnotatedBodyHoverMode::Enabled,
            Self::FileFactsOnly => AnnotatedBodyHoverMode::Disabled,
        }
    }

    fn resolution_depth(self) -> ResolutionDepth {
        match self {
            Self::HoverSnapshots => ResolutionDepth::Full,
            Self::FileFactsOnly => ResolutionDepth::ExportedFactsOnly,
        }
    }

    fn should_compact(self) -> bool {
        matches!(self, Self::FileFactsOnly)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExternalRbsLoading {
    Preload,
    OnDemand,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResolutionDepth {
    Full,
    ExportedFactsOnly,
    ExportedFactsOnlyWithBlockReceiverReplay,
}

impl ResolutionDepth {
    fn keeps_only_exported_facts(self) -> bool {
        !matches!(self, Self::Full)
    }

    fn replays_deferred_block_receiver_bodies(self) -> bool {
        matches!(self, Self::ExportedFactsOnlyWithBlockReceiverReplay)
    }
}

pub struct HoverResult {
    pub name: String,
    pub ty: Type,
    pub display_rbs: Option<String>,
    pub type_params: Vec<(String, Type)>,
    pub can_enrich_from_workspace: bool,
    pub unresolved_method: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AnalysisTimings {
    pub parse: Duration,
    pub comments: Duration,
    pub preload: Duration,
    pub definition_collection: Duration,
    pub build_subclass_index: Duration,
    pub finalize_pending_scoped_type_refs: Duration,
    pub resolve_subclass_method_refs: Duration,
    pub merge_alias_call_sites: Duration,
    pub parameter_reference_resolution: Duration,
    pub resolve_method_return_refs: Duration,
    pub backward_propagate: Duration,
    pub sync_module_function_mirrors: Duration,
    pub receiver_reference_preload: Duration,
    pub hover_snapshots: Duration,
    pub deps: Duration,
    pub into_file_analysis_snapshot: Duration,
}

impl AnalysisTimings {
    pub fn total(self) -> Duration {
        self.parse
            + self.comments
            + self.preload
            + self.definition_collection
            + self.build_subclass_index
            + self.finalize_pending_scoped_type_refs
            + self.resolve_subclass_method_refs
            + self.merge_alias_call_sites
            + self.parameter_reference_resolution
            + self.resolve_method_return_refs
            + self.backward_propagate
            + self.sync_module_function_mirrors
            + self.receiver_reference_preload
            + self.hover_snapshots
            + self.deps
            + self.into_file_analysis_snapshot
    }
}

#[derive(Clone, Debug, Default)]
pub struct AnalysisOptions {
    pub rails_mode: bool,
    pub dsl_activation: DslActivation,
    pub project_versions: ProjectVersions,
    pub project_root: Option<PathBuf>,
}

pub fn hover_at(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
    line: usize,
    column: usize,
) -> Option<HoverResult> {
    hover_at_with_options(
        source,
        rbs_registry,
        lazy_loader,
        file_path,
        line,
        column,
        false,
    )
}

pub fn hover_at_with_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
    line: usize,
    column: usize,
    rails_mode: bool,
) -> Option<HoverResult> {
    hover_at_with_analysis_options(
        source,
        rbs_registry,
        lazy_loader,
        file_path,
        line,
        column,
        AnalysisOptions {
            rails_mode,
            dsl_activation: DslActivation::with_rails_mode(rails_mode),
            project_versions: ProjectVersions::default(),
            project_root: None,
        },
    )
}

pub fn hover_at_with_analysis_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
    line: usize,
    column: usize,
    options: AnalysisOptions,
) -> Option<HoverResult> {
    let offset = line_col_to_offset(source.as_bytes(), line, column)?;
    let mut engine =
        build_hover_query_engine(source, rbs_registry, lazy_loader, file_path, &options);
    engine.resolve_pending_constant_definition_snapshots();
    engine.find_hover_at(source, offset)
}

pub(crate) fn explain_type_at_with_analysis_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    location: AnalysisQueryLocation<'_>,
    options: AnalysisOptions,
    limits: TypeExplanationLimits,
) -> Option<TypeExplanation> {
    let offset = line_col_to_offset(source.as_bytes(), location.line, location.byte_column)?;
    let mut engine = build_hover_query_engine(
        source,
        rbs_registry,
        lazy_loader,
        location.file_path,
        &options,
    );
    engine.resolve_pending_constant_definition_snapshots();
    engine.explain_type_at(source, offset, limits.max_depth, limits.max_steps)
}

fn build_hover_query_engine<'a>(
    source: &'a str,
    rbs_registry: Option<&'a TypeRegistry>,
    lazy_loader: &'a LazyRbsLoader,
    file_path: &'a str,
    options: &'a AnalysisOptions,
) -> InferenceEngine<'a> {
    let (engine, _timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader: Some(lazy_loader),
        lazy_rbi_loader: None,
        file_path: Some(file_path),
        options,
        dependency_collection: DependencyCollection::Disabled,
        hover_snapshot_mode: HoverSnapshotMode::Record,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Enabled,
        external_rbs_loading: ExternalRbsLoading::OnDemand,
        resolution_depth: ResolutionDepth::Full,
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    engine
}

fn line_col_to_offset(source: &[u8], target_line: usize, target_col: usize) -> Option<usize> {
    let mut line = 1;
    let mut col = 0;
    for (i, &b) in source.iter().enumerate() {
        if line == target_line && col == target_col {
            return Some(i);
        }
        if b == b'\n' {
            if line == target_line {
                return Some(i);
            }
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    if line == target_line && col == target_col {
        Some(source.len())
    } else {
        None
    }
}

pub fn analyze_source(source: &str) -> TypeRegistry {
    analyze_source_impl(source, None, None, None, None)
}

pub fn analyze_source_with_rbs(source: &str, rbs_registry: &TypeRegistry) -> TypeRegistry {
    analyze_source_impl(source, Some(rbs_registry), None, None, None)
}

pub fn analyze_source_with_lazy_rbs(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
) -> TypeRegistry {
    analyze_source_impl(source, rbs_registry, Some(lazy_loader), None, None)
}

/// RBI declaration source: an empty-body `def` is a declaration, not an implementation, so its return type becomes Untyped.
pub fn analyze_rbi_declaration_source_with_lazy_rbs(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
) -> TypeRegistry {
    let options = AnalysisOptions::default();
    let (engine, _timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader: Some(lazy_loader),
        lazy_rbi_loader: None,
        file_path: None,
        options: &options,
        dependency_collection: DependencyCollection::Disabled,
        hover_snapshot_mode: HoverSnapshotMode::Skip,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
        external_rbs_loading: ExternalRbsLoading::Preload,
        resolution_depth: ResolutionDepth::Full,
        rbi_declaration_source: true,
        replay_bodies: None,
    });
    engine.into_registry()
}

pub fn analyze_source_with_lazy_rbs_rails(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    rails_mode: bool,
) -> TypeRegistry {
    let (registry, _deps) = analyze_source_inner(
        source,
        rbs_registry,
        Some(lazy_loader),
        None,
        None,
        AnalysisOptions {
            rails_mode,
            dsl_activation: DslActivation::with_rails_mode(rails_mode),
            project_versions: ProjectVersions::default(),
            project_root: None,
        },
        DependencyCollection::Disabled,
    );
    registry
}

pub fn analyze_source_with_file_path(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
) -> TypeRegistry {
    analyze_source_with_file_path_rails(source, rbs_registry, lazy_loader, None, file_path, false)
}

pub fn analyze_source_with_file_path_rails(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    rails_mode: bool,
) -> TypeRegistry {
    analyze_source_with_file_path_rails_with_options(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        AnalysisOptions {
            rails_mode,
            dsl_activation: DslActivation::with_rails_mode(rails_mode),
            project_versions: ProjectVersions::default(),
            project_root: None,
        },
    )
}

pub fn analyze_source_with_file_path_rails_with_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
) -> TypeRegistry {
    let (analysis, _, _) = analyze_source_cached_with_deps_lazy(
        source,
        rbs_registry,
        Some(lazy_loader),
        lazy_rbi_loader,
        Some(file_path),
        options,
        false,
    );
    analysis.materialized_registry()
}

pub fn analyze_file_registry_with_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
) -> TypeRegistry {
    analyze_file_registry_timed(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        false,
    )
    .0
}

pub fn analyze_source_with_file_path_rails_timed_lazy(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    lazy_rbs_merge: bool,
) -> (TypeRegistry, AnalysisTimings) {
    let (analysis, _, timings) = analyze_source_cached_with_deps_lazy(
        source,
        rbs_registry,
        Some(lazy_loader),
        lazy_rbi_loader,
        Some(file_path),
        options,
        lazy_rbs_merge,
    );
    (analysis.materialized_registry(), timings)
}

pub fn analyze_file_registry_timed(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    lazy_external_rbs: bool,
) -> (TypeRegistry, AnalysisTimings) {
    let (analysis, _, timings) = analyze_source_cached_with_deps_lazy(
        source,
        rbs_registry,
        Some(lazy_loader),
        lazy_rbi_loader,
        Some(file_path),
        options,
        lazy_external_rbs,
    );
    (analysis.materialized_registry(), timings)
}

pub fn analyze_compact_file_snapshot_timed(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    lazy_rbs_merge: bool,
) -> (FileAnalysisSnapshot, AnalysisTimings) {
    analyze_compact_file_snapshot_timed_with_mode(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        lazy_rbs_merge,
        HoverSnapshotMode::Skip,
    )
}

/// Types the parameter-dependent bodies of one file again with their callers' merged
/// argument types (see `ParamDependentBody`). `rbs_registry` is the first pass's context;
/// `workspace` is the merged registry. With `grades_reference_sites`, a body that records
/// its facts again also grades its reference sites for a coverage report.
#[allow(clippy::too_many_arguments)]
pub fn replay_param_dependent_bodies(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    workspace: &TypeRegistry,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    requests: &[ParamReplayRequest],
    grades_reference_sites: bool,
) -> Vec<ParamReplayResult> {
    // The replay reads RBS but not the workspace's sources, so a workspace class answers
    // there with less than the merged registry knows (`is_a?` on it cannot narrow). Such a
    // parameter keeps its reference and resolves as in the first pass.
    let shadowed = |class_name: &str| workspace.is_user_defined_class(class_name);
    let requests: Vec<ParamReplayRequest> = requests
        .iter()
        .filter_map(|request| {
            let mut settled = false;
            let mut keep = |ty: &Type, unsettled: Type| {
                if matches!(ty, Type::ParamRef(_) | Type::KeywordParamRef(_))
                    || type_mentions_class(ty, &shadowed)
                {
                    unsettled
                } else {
                    settled = true;
                    ty.clone()
                }
            };
            let positional = request
                .positional
                .iter()
                .enumerate()
                .map(|(index, ty)| keep(ty, Type::ParamRef(index)))
                .collect();
            let keywords = request
                .keywords
                .iter()
                .map(|(name, ty)| {
                    (
                        name.clone(),
                        keep(ty, Type::KeywordParamRef(crate::types::Sym::new(name))),
                    )
                })
                .collect();
            (settled || request.reads_other_files).then(|| ParamReplayRequest {
                body: request.body.clone(),
                positional,
                keywords,
                reads_other_files: request.reads_other_files,
                records_block_value_facts: request.records_block_value_facts,
            })
        })
        .collect();
    if requests.is_empty() {
        return Vec::new();
    }
    // A call on a method reference needs the other files' classes, so that replay also reads
    // them from the merged registry.
    let (on_references, on_params): (Vec<_>, Vec<_>) = requests
        .into_iter()
        .partition(|request| request.reads_other_files);
    let parse_result = prism::parse(source.as_bytes());
    let replay = |context: Option<&TypeRegistry>, requests: &[ParamReplayRequest], loads: bool| {
        if requests.is_empty() {
            return Vec::new();
        }
        let offsets: HashSet<usize> = requests
            .iter()
            .map(|request| request.body.def_offset)
            .collect();
        let (mut engine, _timings) = build_engine_from_parse(
            AnalysisRequest {
                source,
                rbs_registry: context,
                lazy_loader: Some(lazy_loader),
                lazy_rbi_loader,
                file_path: Some(file_path),
                options: &options,
                dependency_collection: DependencyCollection::Disabled,
                hover_snapshot_mode: HoverSnapshotMode::Skip,
                annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
                external_rbs_loading: ExternalRbsLoading::OnDemand,
                resolution_depth: ResolutionDepth::ExportedFactsOnly,
                rbi_declaration_source: false,
                replay_bodies: Some(ReplayBodies {
                    offsets: &offsets,
                    workspace,
                    grades_sites: grades_reference_sites,
                }),
            },
            &parse_result,
        );
        if loads {
            engine.load_workspace_classes_in_replay();
        }
        let root = parse_result.node();
        let Some(program) = root.as_program_node() else {
            return Vec::new();
        };
        engine.replay_param_dependent_bodies(&program, &parse_result, requests)
    };
    let mut results = replay(rbs_registry, &on_params, false);
    results.extend(replay(rbs_registry, &on_references, true));
    results
}

fn type_mentions_class(ty: &Type, matches: &impl Fn(&str) -> bool) -> bool {
    match ty {
        Type::Class(name) | Type::Singleton(name) => matches(name.as_str()),
        Type::Generic { base, args } => {
            matches(base.as_str()) || args.iter().any(|arg| type_mentions_class(arg, matches))
        }
        Type::Array(Some(inner)) => type_mentions_class(inner, matches),
        Type::Hash(key, value) => {
            key.as_deref()
                .is_some_and(|key| type_mentions_class(key, matches))
                || value
                    .as_deref()
                    .is_some_and(|value| type_mentions_class(value, matches))
        }
        Type::Union(parts) | Type::Tuple(parts) | Type::Intersection(parts) => {
            parts.iter().any(|part| type_mentions_class(part, matches))
        }
        Type::Record(fields) => fields
            .iter()
            .any(|field| type_mentions_class(&field.value, matches)),
        _ => false,
    }
}

/// Compact scan variant that records the inference sites used by the opt-in
/// CLI coverage report. The regular compact path intentionally keeps snapshots
/// disabled because they are not needed to render RBS.
pub fn analyze_compact_file_snapshot_with_coverage_timed(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    lazy_rbs_merge: bool,
) -> (FileAnalysisSnapshot, AnalysisTimings) {
    analyze_compact_file_snapshot_timed_with_mode(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        lazy_rbs_merge,
        HoverSnapshotMode::Coverage,
    )
}

#[allow(clippy::too_many_arguments)]
fn analyze_compact_file_snapshot_timed_with_mode(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    lazy_rbs_merge: bool,
    hover_snapshot_mode: HoverSnapshotMode,
) -> (FileAnalysisSnapshot, AnalysisTimings) {
    let (engine, timings) = build_compact_scan_engine(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        &options,
        lazy_rbs_merge,
        hover_snapshot_mode,
    );
    (
        compact_file_snapshot(engine.into_file_analysis_snapshot()),
        timings,
    )
}

/// Target scan for CLI `--diagnostics` after the definitions-only skeleton exists.
/// Records hover / arg-check / unresolved-constant sites so judgment does not
/// Full-reanalyze. Keeps file context (dsl activation, path) for the replay engine.
pub fn analyze_cli_diagnostic_target_snapshot_timed(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
    lazy_rbs_merge: bool,
) -> (FileAnalysisSnapshot, AnalysisTimings) {
    let (engine, timings) = build_compact_scan_engine(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        &options,
        lazy_rbs_merge,
        HoverSnapshotMode::Record,
    );
    let mut snapshot = engine.into_file_analysis_snapshot();
    // Keep loc-less synthetic DSL (e.g. Draper `method_missing`) and drop
    // workspace classes pulled in via OnDemand.
    snapshot.compact_current_pass_facts();
    (snapshot, timings)
}

#[allow(clippy::too_many_arguments)]
fn build_compact_scan_engine<'a>(
    source: &'a str,
    rbs_registry: Option<&'a TypeRegistry>,
    lazy_loader: &'a LazyRbsLoader,
    lazy_rbi_loader: Option<&'a LazyRbiLoader>,
    file_path: &'a str,
    options: &'a AnalysisOptions,
    lazy_rbs_merge: bool,
    hover_snapshot_mode: HoverSnapshotMode,
) -> (InferenceEngine<'a>, AnalysisTimings) {
    build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader: Some(lazy_loader),
        lazy_rbi_loader,
        file_path: Some(file_path),
        options,
        dependency_collection: DependencyCollection::Disabled,
        hover_snapshot_mode,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
        external_rbs_loading: if lazy_rbs_merge {
            ExternalRbsLoading::OnDemand
        } else {
            ExternalRbsLoading::Preload
        },
        resolution_depth: ResolutionDepth::ExportedFactsOnlyWithBlockReceiverReplay,
        rbi_declaration_source: false,
        replay_bodies: None,
    })
}

pub fn analyze_definitions_only_snapshot_timed(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, AnalysisTimings) {
    let (engine, timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader: Some(lazy_loader),
        lazy_rbi_loader,
        file_path: Some(file_path),
        options: &options,
        dependency_collection: DependencyCollection::Disabled,
        hover_snapshot_mode: HoverSnapshotMode::Skip,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
        // Merging per-file external closures for context files would delay real RBI loading across the whole workspace.
        external_rbs_loading: ExternalRbsLoading::OnDemand,
        // Only the definition skeleton is needed, so local method-ref / backward / receiver-preload are skipped.
        resolution_depth: ResolutionDepth::ExportedFactsOnly,
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    let mut snapshot = compact_file_snapshot(engine.into_file_analysis_snapshot());
    snapshot.strip_method_body_summary();
    (snapshot, timings)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlaygroundResult {
    pub rbs: String,
    pub diagnostics: Vec<crate::diagnostics::TypeDiagnostic>,
    pub hovers: Vec<PlaygroundHover>,
    pub code_lens: Vec<PlaygroundCodeLens>,
    pub ruby_syntax_error: bool,
    pub rbs_syntax_error: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlaygroundHover {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub name: String,
    pub display: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlaygroundCodeLens {
    pub line: u32,
    pub signature: String,
}

pub fn playground_analyze(
    source: &str,
    user_rbs_text: &str,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
) -> PlaygroundResult {
    let ruby_syntax_error = prism::parse(source.as_bytes()).errors().next().is_some();

    let mut rbs_registry = TypeRegistry::new();
    let (user_rbs, rbs_syntax_error) = if user_rbs_text.trim().is_empty() {
        (None, false)
    } else if crate::rbs::import::rbs_parses(user_rbs_text) {
        crate::rbs::import::load_rbs_string(user_rbs_text, &mut rbs_registry);
        (Some(&rbs_registry), false)
    } else {
        (None, true)
    };

    let options = AnalysisOptions::default();
    let (snapshot, _, _timings) = analyze_source_for_display(
        source,
        user_rbs,
        Some(lazy_loader),
        None,
        Some(file_path),
        options,
    );

    playground_result_from_snapshot(
        source,
        user_rbs,
        lazy_loader,
        file_path,
        &snapshot,
        ruby_syntax_error,
        rbs_syntax_error,
    )
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlaygroundCompletion {
    pub items: Vec<crate::completion::CompletionEntry>,
    /// Range a chosen item replaces: 0-based lines and UTF-16 columns.
    pub start_line: u32,
    pub start_column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// `line` and `column` are 0-based; `column` counts UTF-16 code units.
pub fn playground_complete(
    source: &str,
    user_rbs_text: &str,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
    line: usize,
    column: usize,
) -> Option<PlaygroundCompletion> {
    let offset = crate::text_position::utf16_position_to_byte_offset(source, line, column)?;
    let request = crate::completion::CompletionRequest::at(source, offset)?;

    let mut rbs_registry = TypeRegistry::new();
    let user_rbs = (!user_rbs_text.trim().is_empty()
        && crate::rbs::import::rbs_parses(user_rbs_text))
    .then(|| {
        crate::rbs::import::load_rbs_string(user_rbs_text, &mut rbs_registry);
        &rbs_registry
    });

    let analysis = analyze_file_for_query(
        &request.source,
        user_rbs,
        Some(lazy_loader),
        None,
        Some(file_path),
        AnalysisOptions::default(),
        request.analysis_mode(),
    );
    let items = request.resolve(&analysis, lazy_loader, user_rbs, false)?;
    let (start_line, start_column) =
        crate::text_position::byte_offset_to_utf16_position(source, request.replace_range.start);
    let (end_line, end_column) =
        crate::text_position::byte_offset_to_utf16_position(source, request.replace_range.end);
    Some(PlaygroundCompletion {
        items,
        start_line,
        start_column,
        end_line,
        end_column,
    })
}

fn playground_result_from_snapshot(
    source: &str,
    user_rbs: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
    snapshot: &FileAnalysisSnapshot,
    ruby_syntax_error: bool,
    rbs_syntax_error: bool,
) -> PlaygroundResult {
    let projection =
        playground_display_projection(source, user_rbs, lazy_loader, file_path, snapshot);
    let mut diagnostics = crate::diagnostics::method_call_diagnostics(
        snapshot,
        source,
        file_path,
        lazy_loader,
        None,
        user_rbs,
    );
    diagnostics =
        apply_diagnostic_suppressions(diagnostics, source, file_path, &projection.suppressor);
    PlaygroundResult {
        rbs: projection.rbs,
        diagnostics,
        hovers: projection.hovers,
        code_lens: projection.code_lens,
        ruby_syntax_error,
        rbs_syntax_error,
    }
}

struct PlaygroundDisplayProjection {
    rbs: String,
    hovers: Vec<PlaygroundHover>,
    code_lens: Vec<PlaygroundCodeLens>,
    suppressor: SyntaxErrorSuppressor,
}

pub(crate) fn code_lens_method_sig(
    owner: &str,
    source_sig: &MethodSig,
    rbs_registry: Option<&TypeRegistry>,
) -> MethodSig {
    let Some(external_sig) = rbs_registry
        .and_then(|registry| {
            registry.lookup_method_sig_with_hint(owner, &source_sig.name, source_sig.is_singleton)
        })
        .filter(MethodSig::is_external_rbs_source)
    else {
        return source_sig.clone();
    };

    let mut resolved = external_sig;
    resolved.is_singleton = source_sig.is_singleton;
    resolved.rbs_annotated = source_sig.rbs_annotated;
    resolved.origin = source_sig.origin;
    resolved.loc = source_sig.loc;
    resolved.is_private = source_sig.is_private;
    resolved
}

fn playground_display_projection(
    source: &str,
    user_rbs: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    file_path: &str,
    snapshot: &FileAnalysisSnapshot,
) -> PlaygroundDisplayProjection {
    let rbs = crate::rbs::render::render_rbs_for_file(snapshot.registry(), file_path);
    let methods: Vec<(String, MethodSig)> = snapshot
        .methods_for_file(file_path)
        .into_iter()
        .map(|(class_name, sig)| {
            let sig = code_lens_method_sig(&class_name, &sig, user_rbs);
            (class_name, sig)
        })
        .collect();
    let method_def_lines: Vec<u32> = methods
        .iter()
        .filter_map(|(_class, sig)| sig.loc.map(|loc| loc.line))
        .collect();
    let suppressor = SyntaxErrorSuppressor::new(source, &method_def_lines);

    let code_lens = methods
        .iter()
        .filter_map(|(_class, sig)| {
            // Hide codelens for already-annotated methods, same as the LSP (it disappears once `#:` is inserted).
            if sig.origin.is_rbs_inline() || sig.origin.is_sig() {
                return None;
            }
            let loc = sig.loc?;
            if suppressor.suppresses_def_line(loc.line) {
                return None;
            }
            Some(PlaygroundCodeLens {
                line: loc.line,
                signature: crate::rbs::display::format_method_sig_for_lens_with_names(sig, false),
            })
        })
        .collect();

    let spans: Vec<(usize, usize, String)> = snapshot
        .hover_index
        .snapshots
        .iter()
        .map(|snap| (snap.start, snap.end, snap.name.clone()))
        .collect();
    let mut hovers = Vec::new();
    for (start, end, name) in spans {
        if start >= end {
            continue;
        }
        let (line, column) = offset_to_line_col(source, start);
        if suppressor.suppresses_line(line) {
            continue;
        }
        let Some(result) = snapshot.hover_at(source, start, lazy_loader, user_rbs) else {
            continue;
        };
        let display = format_hover_body(&result);
        if display.is_empty() {
            continue;
        }
        let (end_line, end_column) = offset_to_line_col(source, end);
        hovers.push(PlaygroundHover {
            line,
            column,
            end_line,
            end_column,
            name,
            display,
        });
    }

    PlaygroundDisplayProjection {
        rbs,
        hovers,
        code_lens,
        suppressor,
    }
}

/// Shared by LSP / playground: strips the leading `name: ` from `display_rbs` and returns just the body.
pub fn format_hover_body(hover_result: &HoverResult) -> String {
    let ty_str = user_facing_type(&hover_result.ty).to_string();
    let body = hover_result
        .display_rbs
        .as_ref()
        .map(|display_rbs| {
            display_rbs
                .strip_prefix(&format!("{}: ", hover_result.name))
                .unwrap_or(display_rbs)
                .to_string()
        })
        .unwrap_or(ty_str);
    let mut lines = vec![format!("[Tyda] {}", truncate_hover_body(&body))];
    if hover_result.display_rbs.is_none()
        && let Some(ref method) = hover_result.unresolved_method
    {
        lines.push(format!("# unresolved: {method}"));
    }
    lines.join("\n")
}

const HOVER_BODY_MAX_CHARS: usize = 512;

fn truncate_hover_body(body: &str) -> String {
    if body.chars().count() <= HOVER_BODY_MAX_CHARS {
        return body.to_string();
    }

    let truncated: String = body
        .chars()
        .take(HOVER_BODY_MAX_CHARS.saturating_sub(1))
        .collect();
    let end = truncated
        .rfind("\n    | ")
        .or_else(|| truncated.rfind(" | "))
        .or_else(|| truncated.rfind(", "))
        .unwrap_or(truncated.len());
    let prefix = truncated[..end].trim_end();
    format!("{prefix}…")
}

/// Suppresses broken syntax regions and one-line diagnostic comments (shared by CLI / LSP / playground).
pub struct SyntaxErrorSuppressor {
    method_def_lines: Vec<u32>,
    broken_def_lines: std::collections::HashSet<u32>,
    diagnostic_comment_suppressions: HashMap<u32, DiagnosticCommentSuppression>,
}

#[derive(Debug, Clone)]
struct DiagnosticCommentSuppression {
    start_offset: usize,
    end_offset: usize,
    rule: DiagnosticCommentRule,
}

#[derive(Debug, Clone)]
enum DiagnosticCommentRule {
    All,
    Codes(Vec<String>),
}

impl SyntaxErrorSuppressor {
    pub fn new(source: &str, method_def_lines: &[u32]) -> Self {
        let mut sorted: Vec<u32> = method_def_lines.to_vec();
        sorted.sort_unstable();
        sorted.dedup();

        let mut broken = std::collections::HashSet::new();
        let mut diagnostic_comment_suppressions = HashMap::new();
        let parsed = prism::parse(source.as_bytes());
        for error in parsed.errors() {
            // An unclosed `def` / EOF means the input is mid-edit and the partial AST is still valid — avoids codelens flicker.
            if Self::is_incremental_structural_error(error.message()) {
                continue;
            }
            let offset = error.location().start_offset();
            let (line, _) = offset_to_line_col(source, offset);
            if let Some(&def) = sorted.iter().rev().find(|&&d| d <= line) {
                broken.insert(def);
            }
        }
        for comment in parsed.comments() {
            let Some(suppression) = parse_diagnostic_suppression(comment.text()) else {
                continue;
            };
            let start_offset = comment.location().start_offset();
            let line_start = source[..start_offset]
                .rfind('\n')
                .map_or(0, |newline| newline + 1);
            if source[line_start..start_offset].trim().is_empty() {
                continue;
            }
            let line = offset_to_line_col(source, start_offset).0;
            diagnostic_comment_suppressions.insert(
                line,
                DiagnosticCommentSuppression {
                    start_offset,
                    end_offset: comment.location().end_offset(),
                    rule: suppression,
                },
            );
        }

        Self {
            method_def_lines: sorted,
            broken_def_lines: broken,
            diagnostic_comment_suppressions,
        }
    }

    /// Structural errors that don't break the value, e.g. an unclosed `def` / EOF.
    fn is_incremental_structural_error(message: &[u8]) -> bool {
        const EXPECTED_END: &[u8] = b"expected an `end`";
        const UNEXPECTED_EOF: &[u8] = b"unexpected end-of-input";
        message
            .windows(EXPECTED_END.len())
            .any(|window| window == EXPECTED_END)
            || message
                .windows(UNEXPECTED_EOF.len())
                .any(|window| window == UNEXPECTED_EOF)
    }

    pub fn is_active(&self) -> bool {
        !self.broken_def_lines.is_empty()
    }

    pub fn suppresses_def_line(&self, def_line: u32) -> bool {
        self.broken_def_lines.contains(&def_line)
    }

    pub fn suppresses_line(&self, line: u32) -> bool {
        match self.method_def_lines.iter().rev().find(|&&d| d <= line) {
            Some(&def) => self.broken_def_lines.contains(&def),
            None => false,
        }
    }

    pub fn suppresses_diagnostic(&self, line: u32, code: &str) -> bool {
        let Some(suppression) = self.diagnostic_comment_suppressions.get(&line) else {
            return false;
        };
        match &suppression.rule {
            DiagnosticCommentRule::All => true,
            DiagnosticCommentRule::Codes(codes) => {
                let normalized = normalize_diagnostic_code(code);
                codes.iter().any(|candidate| candidate == &normalized)
            }
        }
    }

    pub fn diagnostic_comment_lines(&self) -> Vec<u32> {
        let mut lines: Vec<u32> = self
            .diagnostic_comment_suppressions
            .keys()
            .copied()
            .collect();
        lines.sort_unstable();
        lines
    }

    pub fn diagnostic_comment_range(&self, line: u32) -> Option<(usize, usize)> {
        let suppression = self.diagnostic_comment_suppressions.get(&line)?;
        Some((suppression.start_offset, suppression.end_offset))
    }
}

fn parse_diagnostic_suppression(text: &[u8]) -> Option<DiagnosticCommentRule> {
    let text = std::str::from_utf8(text).ok()?.trim_end();
    let rest = text.strip_prefix("# tyda: ignore")?.trim();
    if rest.is_empty() {
        return Some(DiagnosticCommentRule::All);
    }

    let codes = rest.strip_prefix('[')?.strip_suffix(']')?;
    let raw_codes: Vec<&str> = codes.split(',').map(str::trim).collect();
    if raw_codes.is_empty() || raw_codes.iter().any(|code| code.is_empty()) {
        return None;
    }
    let codes = raw_codes
        .into_iter()
        .map(normalize_diagnostic_code)
        .collect();
    Some(DiagnosticCommentRule::Codes(codes))
}

fn normalize_diagnostic_code(code: &str) -> String {
    let code = code.strip_prefix("tyda.").unwrap_or(code);
    let mut normalized = String::with_capacity(code.len());
    for ch in code.chars() {
        if ch.is_ascii_uppercase() {
            normalized.push('_');
            normalized.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '-' | '.') {
            normalized.push('_');
        } else {
            normalized.push(ch);
        }
    }
    normalized
}

fn apply_diagnostic_suppressions(
    mut diagnostics: Vec<crate::diagnostics::TypeDiagnostic>,
    source: &str,
    file_path: &str,
    suppressor: &SyntaxErrorSuppressor,
) -> Vec<crate::diagnostics::TypeDiagnostic> {
    let unused = unused_ignore_diagnostics(&diagnostics, source, file_path, suppressor);
    diagnostics.retain(|diag| {
        !suppressor.suppresses_line(diag.line)
            && !suppressor.suppresses_diagnostic(diag.line, diag.code)
    });
    diagnostics.extend(unused);
    diagnostics
}

fn unused_ignore_diagnostics(
    diagnostics: &[crate::diagnostics::TypeDiagnostic],
    source: &str,
    file_path: &str,
    suppressor: &SyntaxErrorSuppressor,
) -> Vec<crate::diagnostics::TypeDiagnostic> {
    suppressor
        .diagnostic_comment_lines()
        .into_iter()
        .filter_map(|line| {
            if suppressor.suppresses_line(line)
                || diagnostics.iter().any(|diag| {
                    diag.line == line && suppressor.suppresses_diagnostic(line, diag.code)
                })
            {
                return None;
            }
            let (byte_start, byte_end) = suppressor.diagnostic_comment_range(line)?;
            let (line, column) = offset_to_line_col(source, byte_start);
            let (end_line, end_column) = offset_to_line_col(source, byte_end);
            Some(crate::diagnostics::TypeDiagnostic {
                path: file_path.to_string(),
                line,
                column,
                end_line,
                end_column,
                byte_start,
                byte_end,
                severity: "warning",
                code: UNUSED_IGNORE_DIAGNOSTIC_CODE,
                message: UNUSED_IGNORE_DIAGNOSTIC_MESSAGE.to_string(),
                method_name: String::new(),
                unresolved_method: String::new(),
                expected_type: None,
                actual_type: None,
                param_name: None,
            })
        })
        .collect()
}

fn offset_to_line_col(source: &str, offset: usize) -> (u32, u32) {
    let mut line = 1u32;
    let mut column = 0u32;
    for (idx, ch) in source.char_indices() {
        if idx >= offset {
            return (line, column);
        }
        if ch == '\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    (line, column)
}

pub fn analyze_source_with_deps(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
) -> (TypeRegistry, crate::dep_graph::FileDeps) {
    analyze_source_inner(
        source,
        rbs_registry,
        lazy_loader,
        None,
        file_path,
        AnalysisOptions::default(),
        DependencyCollection::Enabled,
    )
}

pub fn analyze_source_with_deps_rails(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
    rails_mode: bool,
) -> (TypeRegistry, crate::dep_graph::FileDeps) {
    analyze_source_with_deps_rails_with_options(
        source,
        rbs_registry,
        lazy_loader,
        file_path,
        AnalysisOptions {
            rails_mode,
            dsl_activation: DslActivation::with_rails_mode(rails_mode),
            project_versions: ProjectVersions::default(),
            project_root: None,
        },
    )
}

pub fn analyze_source_with_deps_rails_with_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (TypeRegistry, crate::dep_graph::FileDeps) {
    analyze_source_inner(
        source,
        rbs_registry,
        lazy_loader,
        None,
        file_path,
        options,
        DependencyCollection::Enabled,
    )
}

pub fn analyze_source_cached_with_deps_rails_with_options(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_cached_file_with_deps(source, rbs_registry, lazy_loader, file_path, options)
}

pub fn analyze_source_cached_with_deps_rails_with_options_and_rbi(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_cached_file_with_deps_and_rbi(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
    )
}

pub fn analyze_source_facts_with_deps_lazy(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_file_facts_with_deps(source, rbs_registry, lazy_loader, file_path, options)
}

pub fn analyze_source_facts_with_deps_lazy_and_rbi(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_file_facts_with_deps_and_rbi(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
    )
}

pub fn analyze_file_facts_with_deps(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_file_facts_with_deps_and_rbi(
        source,
        rbs_registry,
        lazy_loader,
        None,
        file_path,
        options,
    )
}

pub fn analyze_file_facts_with_deps_and_rbi(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_file_facts_with_deps_and_rbi_with_options_ref(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        &options,
    )
}

pub(crate) fn analyze_file_facts_with_deps_and_rbi_with_options_ref(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: &AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    let (engine, _timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        dependency_collection: DependencyCollection::Enabled,
        hover_snapshot_mode: HoverSnapshotMode::Skip,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
        external_rbs_loading: ExternalRbsLoading::OnDemand,
        // Workspace scan collects file-local facts only; deep local resolution is reintroduced by a later merge.
        resolution_depth: ResolutionDepth::ExportedFactsOnly,
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    let (analysis, deps) = engine.into_file_analysis_snapshot_and_deps();
    (compact_file_snapshot(analysis), deps)
}

/// CLI `--diagnostics` judgment from sites recorded against the workspace skeleton.
/// A fresh engine is still required — reusing a Full-resolution replay engine would
/// short-circuit lazy load (`method_call_diagnostics` contract).
pub fn cli_diagnostics_from_snapshot(
    snapshot: &crate::inference::FileAnalysisSnapshot,
    source: &str,
    file_path: &str,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    workspace_registry: Option<&TypeRegistry>,
) -> Vec<crate::diagnostics::TypeDiagnostic> {
    let diagnostics = crate::diagnostics::method_call_diagnostics(
        snapshot,
        source,
        file_path,
        lazy_loader,
        lazy_rbi_loader,
        workspace_registry,
    );

    suppress_diagnostics_in_broken_methods(
        diagnostics,
        snapshot,
        source,
        file_path,
        workspace_registry,
    )
}

/// Same as `cli_diagnostics_from_snapshot`, but moves the snapshot into the
/// fresh engine so CLI batch judgment does not clone the registry.
pub fn cli_diagnostics_from_snapshot_owned(
    snapshot: crate::inference::FileAnalysisSnapshot,
    source: &str,
    file_path: &str,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    workspace_registry: Option<&TypeRegistry>,
) -> Vec<crate::diagnostics::TypeDiagnostic> {
    let method_def_lines = diagnostic_method_def_lines(&snapshot, file_path, workspace_registry);
    let diagnostics = crate::diagnostics::method_call_diagnostics_owned(
        snapshot,
        source,
        file_path,
        lazy_loader,
        lazy_rbi_loader,
        workspace_registry,
    );
    let suppressor = SyntaxErrorSuppressor::new(source, &method_def_lines);
    apply_diagnostic_suppressions(diagnostics, source, file_path, &suppressor)
}

fn diagnostic_method_def_lines(
    snapshot: &crate::inference::FileAnalysisSnapshot,
    file_path: &str,
    workspace_registry: Option<&TypeRegistry>,
) -> Vec<u32> {
    // Loc lines live on the file registry; do not materialize method-body summary.
    if snapshot.registry().class_count() == 0 {
        workspace_registry
            .map(|registry| registry.methods_for_file(file_path))
            .unwrap_or_default()
    } else {
        snapshot.registry().methods_for_file(file_path)
    }
    .iter()
    .filter_map(|(_class, sig)| sig.loc.map(|loc| loc.line))
    .collect()
}

fn suppress_diagnostics_in_broken_methods(
    diagnostics: Vec<crate::diagnostics::TypeDiagnostic>,
    snapshot: &crate::inference::FileAnalysisSnapshot,
    source: &str,
    file_path: &str,
    workspace_registry: Option<&TypeRegistry>,
) -> Vec<crate::diagnostics::TypeDiagnostic> {
    let method_def_lines = diagnostic_method_def_lines(snapshot, file_path, workspace_registry);
    let suppressor = SyntaxErrorSuppressor::new(source, &method_def_lines);
    apply_diagnostic_suppressions(diagnostics, source, file_path, &suppressor)
}

/// CLI `--diagnostics` single-file replay (tests / fallback): workspace-visible
/// collection with hover sites, without annotated-body registry clone or Full
/// post-passes.
pub fn cli_diagnostics_for_source(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: &LazyRbsLoader,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: &str,
    options: AnalysisOptions,
) -> Vec<crate::diagnostics::TypeDiagnostic> {
    let snapshot = {
        let (engine, _timings) = build_engine_with_timings(AnalysisRequest {
            source,
            rbs_registry,
            lazy_loader: Some(lazy_loader),
            lazy_rbi_loader,
            file_path: Some(file_path),
            options: &options,
            dependency_collection: DependencyCollection::Disabled,
            hover_snapshot_mode: HoverSnapshotMode::Record,
            annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
            external_rbs_loading: ExternalRbsLoading::OnDemand,
            resolution_depth: ResolutionDepth::ExportedFactsOnly,
            rbi_declaration_source: false,
            replay_bodies: None,
        });
        let mut snapshot = engine.into_file_analysis_snapshot();
        snapshot.compact_current_pass_facts();
        snapshot
    };
    cli_diagnostics_from_snapshot(
        &snapshot,
        source,
        file_path,
        lazy_loader,
        lazy_rbi_loader,
        rbs_registry,
    )
}

pub fn analyze_source_cached_with_deps_lazy(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
    lazy_rbs_merge: bool,
) -> (
    FileAnalysisSnapshot,
    crate::dep_graph::FileDeps,
    AnalysisTimings,
) {
    let (engine, timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options: &options,
        dependency_collection: DependencyCollection::Enabled,
        hover_snapshot_mode: HoverSnapshotMode::Record,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Enabled,
        external_rbs_loading: if lazy_rbs_merge {
            ExternalRbsLoading::OnDemand
        } else {
            ExternalRbsLoading::Preload
        },
        resolution_depth: ResolutionDepth::Full,
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    let into_file_analysis_snapshot_started = Instant::now();
    let (analysis, deps) = engine.into_file_analysis_snapshot_and_deps();
    let mut timings = timings;
    timings.into_file_analysis_snapshot = into_file_analysis_snapshot_started.elapsed();
    (analysis, deps, timings)
}

/// Full-resolution analysis shared by interactive displays and scenario tests.
pub fn analyze_source_for_display(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (
    FileAnalysisSnapshot,
    crate::dep_graph::FileDeps,
    AnalysisTimings,
) {
    analyze_source_cached_with_deps_lazy(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        true,
    )
}

pub fn analyze_cached_file_with_deps(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    analyze_cached_file_with_deps_and_rbi(
        source,
        rbs_registry,
        lazy_loader,
        None,
        file_path,
        options,
    )
}

pub fn analyze_cached_file_with_deps_and_rbi(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
) -> (FileAnalysisSnapshot, crate::dep_graph::FileDeps) {
    let (analysis, deps, _timings) = analyze_source_cached_with_deps_lazy(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        false,
    );
    (analysis, deps)
}

pub(crate) fn analyze_file_for_query(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
    mode: QueryAnalysisMode,
) -> FileAnalysisSnapshot {
    let (engine, _timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options: &options,
        dependency_collection: DependencyCollection::Disabled,
        hover_snapshot_mode: mode.hover_snapshot_mode(),
        annotated_body_hover_mode: mode.annotated_body_hover_mode(),
        external_rbs_loading: ExternalRbsLoading::OnDemand,
        resolution_depth: mode.resolution_depth(),
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    let analysis = engine.into_file_analysis_snapshot();
    if mode.should_compact() {
        compact_file_snapshot(analysis)
    } else {
        analysis
    }
}

fn analyze_source_inner(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
    dependency_collection: DependencyCollection,
) -> (TypeRegistry, crate::dep_graph::FileDeps) {
    let (engine, _timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options: &options,
        dependency_collection,
        hover_snapshot_mode: HoverSnapshotMode::Skip,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
        external_rbs_loading: ExternalRbsLoading::Preload,
        resolution_depth: ResolutionDepth::Full,
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    engine.into_registry_and_deps()
}

fn analyze_source_inner_with_timings(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
    options: AnalysisOptions,
    dependency_collection: DependencyCollection,
) -> ((TypeRegistry, crate::dep_graph::FileDeps), AnalysisTimings) {
    let (engine, timings) = build_engine_with_timings(AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options: &options,
        dependency_collection,
        hover_snapshot_mode: HoverSnapshotMode::Skip,
        annotated_body_hover_mode: AnnotatedBodyHoverMode::Disabled,
        external_rbs_loading: ExternalRbsLoading::Preload,
        resolution_depth: ResolutionDepth::Full,
        rbi_declaration_source: false,
        replay_bodies: None,
    });
    (engine.into_registry_and_deps(), timings)
}

struct AnalysisRequest<'a> {
    source: &'a str,
    rbs_registry: Option<&'a TypeRegistry>,
    lazy_loader: Option<&'a LazyRbsLoader>,
    lazy_rbi_loader: Option<&'a LazyRbiLoader>,
    file_path: Option<&'a str>,
    options: &'a AnalysisOptions,
    dependency_collection: DependencyCollection,
    hover_snapshot_mode: HoverSnapshotMode,
    annotated_body_hover_mode: AnnotatedBodyHoverMode,
    external_rbs_loading: ExternalRbsLoading,
    resolution_depth: ResolutionDepth,
    /// RBI declaration source: makes an empty-body `def`'s return value Untyped.
    rbi_declaration_source: bool,
    /// A CLI replay types only these method bodies; the others take their first pass
    /// return from the merged registry.
    replay_bodies: Option<ReplayBodies<'a>>,
}

#[derive(Clone, Copy)]
struct ReplayBodies<'a> {
    offsets: &'a HashSet<usize>,
    workspace: &'a TypeRegistry,
    grades_sites: bool,
}

fn compact_file_snapshot(mut analysis: FileAnalysisSnapshot) -> FileAnalysisSnapshot {
    analysis.compact_file_local_facts();
    analysis.strip_base_context();
    analysis
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SourceCaseEqualityOverrides {
    pub base_class_dispatch: bool,
    pub numeric_dispatch: bool,
    pub block_given_override: bool,
}

#[derive(Clone, Copy)]
enum CaseEqualityOwner {
    Other,
    BaseClass,
    Numeric,
}

struct CaseEqualityOverrideScan {
    namespace_stack: Vec<CaseEqualityOwner>,
    global_block_given_owner_stack: Vec<bool>,
    overrides: SourceCaseEqualityOverrides,
}

impl CaseEqualityOverrideScan {
    fn record_alias(&mut self, name: &Node<'_>) {
        let name = match name {
            Node::SymbolNode { .. } => String::from_utf8_lossy(
                name.as_symbol_node()
                    .expect("must be SymbolNode")
                    .unescaped(),
            )
            .into_owned(),
            Node::StringNode { .. } => String::from_utf8_lossy(
                name.as_string_node()
                    .expect("must be StringNode")
                    .unescaped(),
            )
            .into_owned(),
            _ => return,
        };
        let owner = self
            .namespace_stack
            .last()
            .copied()
            .unwrap_or(CaseEqualityOwner::Other);
        match (owner, name.as_str()) {
            (CaseEqualityOwner::BaseClass, "===") => {
                self.overrides.base_class_dispatch = true;
            }
            (CaseEqualityOwner::Numeric, "===" | "==") => {
                self.overrides.numeric_dispatch = true;
            }
            _ => {}
        }
    }

    fn push_namespace(&mut self, path: &[u8]) {
        let top_level = self.namespace_stack.is_empty();
        self.global_block_given_owner_stack.push(
            [b"::Object".as_slice(), b"::Kernel", b"::BasicObject"].contains(&path)
                || (top_level && [b"Object".as_slice(), b"Kernel", b"BasicObject"].contains(&path)),
        );
        let owner = if path == b"::Class"
            || path == b"::Module"
            || (top_level && (path == b"Class" || path == b"Module"))
        {
            CaseEqualityOwner::BaseClass
        } else if [
            b"::Integer".as_slice(),
            b"::Float",
            b"::Numeric",
            b"::Rational",
            b"::Complex",
            b"::Object",
            b"::Kernel",
            b"::BasicObject",
        ]
        .contains(&path)
            || (top_level
                && [
                    b"Integer".as_slice(),
                    b"Float",
                    b"Numeric",
                    b"Rational",
                    b"Complex",
                    b"Object",
                    b"Kernel",
                    b"BasicObject",
                ]
                .contains(&path))
        {
            CaseEqualityOwner::Numeric
        } else {
            CaseEqualityOwner::Other
        };
        self.namespace_stack.push(owner);
    }
}

impl<'pr> prism::Visit<'pr> for CaseEqualityOverrideScan {
    fn visit_class_node(&mut self, node: &prism::ClassNode<'pr>) {
        let path = node.constant_path().location().as_slice();
        self.push_namespace(path);
        if let Some(body) = node.body() {
            prism::Visit::visit(self, &body);
        }
        self.namespace_stack.pop();
        self.global_block_given_owner_stack.pop();
    }

    fn visit_module_node(&mut self, node: &prism::ModuleNode<'pr>) {
        let path = node.constant_path().location().as_slice();
        self.push_namespace(path);
        if let Some(body) = node.body() {
            prism::Visit::visit(self, &body);
        }
        self.namespace_stack.pop();
        self.global_block_given_owner_stack.pop();
    }

    fn visit_def_node(&mut self, node: &prism::DefNode<'pr>) {
        if node.receiver().is_some() {
            return;
        }
        if node.name().as_slice() == b"block_given?" {
            if self.namespace_stack.is_empty()
                || self.global_block_given_owner_stack.last() == Some(&true)
            {
                self.overrides.block_given_override = true;
            }
            return;
        }
        let owner = self
            .namespace_stack
            .last()
            .copied()
            .unwrap_or(CaseEqualityOwner::Other);
        match (owner, node.name().as_slice()) {
            (CaseEqualityOwner::BaseClass, b"===") => {
                self.overrides.base_class_dispatch = true;
            }
            (CaseEqualityOwner::Numeric, b"===" | b"==") => {
                self.overrides.numeric_dispatch = true;
            }
            _ => {}
        }
    }

    fn visit_alias_method_node(&mut self, node: &prism::AliasMethodNode<'pr>) {
        let new_name = node.new_name();
        self.record_alias(&new_name);
        prism::visit_alias_method_node(self, node);
    }

    fn visit_call_node(&mut self, node: &prism::CallNode<'pr>) {
        if node.name().as_slice() == b"alias_method"
            && node
                .receiver()
                .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }))
            && let Some(arguments) = node.arguments()
            && let Some(new_name) = arguments.arguments().first()
        {
            self.record_alias(&new_name);
        }
        prism::visit_call_node(self, node);
    }

    fn visit_singleton_class_node(&mut self, _node: &prism::SingletonClassNode<'pr>) {}
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct SourceOverrideCandidates {
    equality: bool,
    block_given: bool,
}

impl SourceOverrideCandidates {
    fn is_empty(self) -> bool {
        !self.equality && !self.block_given
    }
}

/// Equality overrides only change dispatch when they reopen one of these classes.
fn source_reopens_equality_dispatch_class(source: &str) -> bool {
    const CLASSES: [&str; 10] = [
        "Class",
        "Module",
        "Integer",
        "Float",
        "Numeric",
        "Rational",
        "Complex",
        "Object",
        "Kernel",
        "BasicObject",
    ];
    ["class", "module"].iter().any(|keyword| {
        source.match_indices(keyword).any(|(start, _)| {
            let rest = source[start + keyword.len()..].trim_start();
            let rest = rest.strip_prefix("::").unwrap_or(rest);
            CLASSES.iter().any(|class| {
                rest.strip_prefix(class).is_some_and(|after| {
                    !after
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                })
            })
        })
    })
}

fn source_override_candidates(source: &str) -> SourceOverrideCandidates {
    let has_equality_operator = source.contains("==");
    let has_block_given = source.contains("block_given?");
    if !has_block_given
        && !(has_equality_operator && (source.contains("def") || source.contains("alias")))
    {
        return SourceOverrideCandidates::default();
    }

    let mut candidates = SourceOverrideCandidates {
        equality: source.contains("alias") && has_equality_operator,
        block_given: false,
    };
    let bytes = source.as_bytes();
    let mut offset = 0;
    while let Some(relative) = source[offset..].find("def") {
        let start = offset + relative;
        let before_is_identifier =
            start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let mut cursor = start + 3;
        let has_keyword_boundary = cursor == bytes.len()
            || !(bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_');
        if before_is_identifier || !has_keyword_boundary {
            offset = cursor;
            continue;
        }
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        let method = &bytes[cursor..];
        if method.starts_with(b"===")
            || (method.starts_with(b"==") && method.get(2).is_none_or(|byte| *byte != b'='))
        {
            candidates.equality = true;
        }
        candidates.block_given |= method.starts_with(b"block_given?");
        offset = cursor;
        if candidates.equality && candidates.block_given {
            break;
        }
    }
    candidates
}

fn source_case_equality_overrides_in_root(root: &Node<'_>) -> SourceCaseEqualityOverrides {
    let mut scan = CaseEqualityOverrideScan {
        namespace_stack: Vec::new(),
        global_block_given_owner_stack: Vec::new(),
        overrides: SourceCaseEqualityOverrides::default(),
    };
    prism::Visit::visit(&mut scan, root);
    scan.overrides
}

/// Class and module names declared under another one (`Core::Ctx` from
/// `module Core; class Ctx`). A top-level name needs no entry: a file analyzed alone keeps it
/// as written, which is already the full name.
pub fn source_nested_namespaces(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    scan_declaration_lines(source, |line| {
        if let DeclarationLine::Declared(name) = line
            && name.contains("::")
        {
            names.push(name.to_string());
        }
    });
    names
}

/// The classes and modules whose `class` / `module` bodies a source has.
fn source_class_bodies(source: &str) -> rustc_hash::FxHashSet<String> {
    let mut names = rustc_hash::FxHashSet::default();
    scan_declaration_lines(source, |line| {
        if let DeclarationLine::Declared(name) = line {
            names.insert(name.to_string());
        }
    });
    names
}

/// A line as `scan_declaration_lines` reads it.
enum DeclarationLine<'l> {
    /// A `class` / `module` line, with the full name it declares.
    Declared(&'l str),
    /// A line of a class or module body, trimmed, with the class or module it is written in
    /// (`None` in `class << obj`). Lines of method bodies and of blocks, Hashes, Arrays, and
    /// argument lists that span lines are not body lines.
    Body(Option<&'l str>, &'l str),
    /// A line of a method body, trimmed, with the method's name. A `def` line is the first
    /// line of its body.
    MethodBody(&'l str, &'l str),
}

/// A declaration `scan_declaration_lines` has seen open and not yet closed.
enum OpenDeclaration {
    /// A class or module; `None` for `class << obj`, whose body declares nothing visible.
    Namespace(Option<String>),
    /// A method body, or (`block`) a block, Hash, Array, or argument list that later lines
    /// continue, with the name of the method it is written in.
    Code { method: Option<String>, block: bool },
}

/// Follows the declaration lines of a source and their indentation instead of parsing, since
/// the preload reads every file: a declaration's parent is the nearest less-indented one
/// above it, and an `end` closes the declaration at its indentation.
fn scan_declaration_lines(source: &str, mut visit: impl FnMut(DeclarationLine<'_>)) {
    let mut open: Vec<(usize, OpenDeclaration)> = Vec::new();
    let mut heredoc_end: Option<String> = None;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some(terminator) = &heredoc_end {
            if trimmed.trim_end() == terminator {
                heredoc_end = None;
            }
            continue;
        }
        let Some(&first) = trimmed.as_bytes().first() else {
            continue;
        };
        if first == b'#' {
            continue;
        }
        heredoc_end = heredoc_terminator(line);
        let indent = line.len() - trimmed.len();
        // `end` closes the innermost declaration at its indentation, and any deeper one whose
        // `end` the scan missed.
        if first == b'e'
            && (trimmed == "end"
                || trimmed.starts_with("end ")
                || trimmed.starts_with("end;")
                || trimmed.starts_with("end."))
        {
            while open
                .last()
                .is_some_and(|(open_indent, _)| *open_indent > indent)
            {
                open.pop();
            }
            if open
                .last()
                .is_some_and(|(open_indent, _)| *open_indent == indent)
            {
                open.pop();
            }
            continue;
        }
        // `})`, `]`, or `end)` closes code open at its indentation or deeper, but no
        // declaration. A bracket indented under its opening line's arguments closes the
        // innermost block.
        let bracket = matches!(first, b'}' | b')' | b']');
        if bracket
            || (first == b'e'
                && trimmed.starts_with("end")
                && !trimmed[3..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        {
            let depth = open.len();
            while open.last().is_some_and(|(open_indent, open)| {
                *open_indent >= indent && matches!(open, OpenDeclaration::Code { .. })
            }) {
                open.pop();
            }
            if bracket
                && open.len() == depth
                && matches!(
                    open.last(),
                    Some((_, OpenDeclaration::Code { block: true, .. }))
                )
            {
                open.pop();
            }
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("class ")
            .or_else(|| trimmed.strip_prefix("module "))
        {
            // A declaration still open at the same indentation is the parent: its `end` has
            // not come yet (`class Account` directly above `class Call`, as some generated
            // code writes). Code open there has ended.
            while open.last().is_some_and(|(open_indent, open)| {
                *open_indent > indent
                    || (*open_indent == indent && matches!(open, OpenDeclaration::Code { .. }))
            }) {
                open.pop();
            }
            let rest = rest.trim_start();
            if rest.starts_with("<<") {
                open.push((indent, OpenDeclaration::Namespace(None)));
                continue;
            }
            let written: &str = rest
                .split(|c: char| c.is_whitespace() || c == ';' || c == '<' || c == '(')
                .next()
                .unwrap_or_default();
            if written.is_empty()
                || !written
                    .trim_start_matches("::")
                    .starts_with(|c: char| c.is_ascii_uppercase())
            {
                continue;
            }
            let outer = open.iter().rev().find_map(|(_, open)| match open {
                OpenDeclaration::Namespace(name) => Some(name.as_deref()),
                OpenDeclaration::Code { .. } => None,
            });
            let outer = match outer {
                Some(Some(outer)) => Some(outer),
                Some(None) => {
                    open.push((indent, OpenDeclaration::Namespace(None)));
                    continue;
                }
                None => None,
            };
            let name = match (written.strip_prefix("::"), outer) {
                (Some(absolute), _) => absolute.to_string(),
                (None, Some(outer)) => crate::sym::join_scope(outer, written),
                (None, None) => written.to_string(),
            };
            visit(DeclarationLine::Declared(&name));
            // `module Bundler; end` is closed on its own line.
            let closed = rest.trim_end().ends_with(" end") || rest.trim_end().ends_with(";end");
            if !closed {
                open.push((indent, OpenDeclaration::Namespace(Some(name))));
            }
            continue;
        }
        let def = strip_visibility_prefix(trimmed).strip_prefix("def ");
        let enclosing = match open.last() {
            Some((_, OpenDeclaration::Namespace(owner))) => {
                visit(DeclarationLine::Body(owner.as_deref(), trimmed));
                None
            }
            Some((_, OpenDeclaration::Code { method, .. })) => method.as_deref(),
            None => continue,
        };
        let method = match def {
            Some(def) => {
                let def = def.trim_start();
                method_name_prefix(def.strip_prefix("self.").unwrap_or(def), true)
            }
            None => enclosing,
        };
        if let Some(method) = method {
            visit(DeclarationLine::MethodBody(method, trimmed));
        }
        let opens_code = match def {
            Some(def) => def_has_end_line(def),
            None => line_opens_code(trimmed),
        };
        if opens_code {
            let method = method.map(str::to_string);
            let block = def.is_none();
            open.push((indent, OpenDeclaration::Code { method, block }));
        } else if matches!(
            open.last(),
            Some((_, OpenDeclaration::Code { block: true, .. }))
        ) && closes_open_bracket(trimmed)
        {
            // The last line of an argument list (`  'timeout')`).
            open.pop();
        }
    }
}

/// Whether a line closes more brackets than it opens, outside String literals.
fn closes_open_bracket(line: &str) -> bool {
    let mut depth = 0isize;
    let mut quote = None;
    for byte in line.bytes() {
        match (quote, byte) {
            (Some(open), _) if byte == open => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'#') => break,
            (None, b'(' | b'[' | b'{') => depth += 1,
            (None, b')' | b']' | b'}') => depth -= 1,
            _ => {}
        }
    }
    depth < 0
}

/// Whether a line ends by opening a block, Hash, Array, or argument list that the next lines
/// continue (`scope :recent, lambda {`, `included do |base|`).
fn line_opens_code(line: &str) -> bool {
    let line = line.trim_end();
    if line.ends_with(['{', '[', '(']) || line == "do" || line.ends_with(" do") {
        return true;
    }
    // Block parameters: `do |record|`, `{ |record|`.
    line.ends_with('|')
        && line[..line.len() - 1].rfind('|').is_some_and(|start| {
            let before = line[..start].trim_end();
            before.ends_with(" do") || before.ends_with('{')
        })
}

/// `private def name` defines `name` as `def name` does.
fn strip_visibility_prefix(line: &str) -> &str {
    ["private ", "protected ", "public "]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .map_or(line, str::trim_start)
}

/// Whether the rest of a `def` line opens a body that a later `end` line closes: not an
/// endless `def name = value` nor a one-line `def name; end`.
fn def_has_end_line(def: &str) -> bool {
    let def = def.trim_end();
    if def.ends_with(" end") || def.ends_with(";end") {
        return false;
    }
    let name_end = def
        .find(|c: char| c.is_whitespace() || c == '(')
        .unwrap_or(def.len());
    let mut rest = &def[name_end..];
    if rest.starts_with('(') {
        let mut depth = 0usize;
        let close = rest.char_indices().find_map(|(index, c)| {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
            None
        });
        let Some(close) = close else {
            return true;
        };
        rest = &rest[close + 1..];
    }
    let rest = rest.trim_start();
    !(rest == "=" || rest.starts_with("= "))
}

/// Reader names each class body may define over a column accessor by a class-body call with
/// literal names (`serialize :settings`, `mount_uploader :avatar`). Only what the model's own
/// file also applies counts, so that a read from another file ends as a read there does:
/// - A `def` or `alias` does not count; a read in the model's file keeps the column for most
///   of them, and a waiting read loses the call's arguments and block parameters.
/// - Calls known to only read the attributes they name (`validates :name`, callbacks, `scope`)
///   do not count.
/// - A macro Tyda does not know counts only when a method of its name in the same file calls
///   one that defines methods; the model's file does not see a macro from another file.
///
/// A name here that defines nothing only makes another file wait for the merged definition.
/// Writers and predicates are left out: an assignment's value is its right-hand side whatever
/// the writer does, and a read of a column predicate takes the generated one in the model's
/// file too.
#[derive(Debug, Default)]
pub struct AccessorOverrides {
    /// Names by class.
    pub names: Vec<(String, Vec<String>)>,
}

impl AccessorOverrides {
    pub fn of(source: &str) -> Self {
        let mut scan = AccessorOverrideScan::default();
        scan_declaration_lines(source, |line| scan.read(&line));
        scan.finish()
    }

    fn extend(&mut self, other: Self) {
        self.names.extend(other.names);
    }
}

#[derive(Default)]
struct AccessorOverrideScan {
    names: Vec<(String, Vec<String>)>,
    /// Names passed to a macro Tyda does not know, as (macro, class, names).
    macro_names: Vec<(String, String, Vec<String>)>,
    /// Methods whose body calls one that defines methods (`define_method`, `attr_reader`).
    defining_methods: Vec<String>,
    /// The call whose literal names continue on the next line (`attr_accessor :a,\n :b`),
    /// with the macro Tyda does not know it calls.
    continued: Option<Option<String>>,
    /// A `delegate` call whose options may continue on the next lines.
    delegate: Option<PendingDelegate>,
}

/// The names and argument text of a `delegate` call, read in full before naming the methods
/// it defines.
struct PendingDelegate {
    owner: String,
    names: Vec<String>,
    arguments: String,
}

impl PendingDelegate {
    /// The methods the call defines: the names, with the `prefix:` option applied
    /// (`prefix: true` takes the `to:` target). A prefix or target that is not a literal
    /// name leaves no name known.
    fn defined_names(mut self) -> Vec<String> {
        // A `:key => value` option is not a name.
        let arguments = &self.arguments;
        self.names.retain(|name| {
            ![format!(":{name} =>"), format!(":{name}=>")]
                .iter()
                .any(|key| arguments.contains(key.as_str()))
        });
        let prefix = match keyword_option(&self.arguments, "prefix") {
            None | Some("false" | "nil") => return self.names,
            Some("true") => keyword_option(&self.arguments, "to").and_then(literal_name),
            Some(value) => literal_name(value),
        };
        let Some(prefix) = prefix else {
            return Vec::new();
        };
        self.names
            .into_iter()
            .map(|name| format!("{prefix}_{name}"))
            .collect()
    }
}

/// The value text of a keyword option (`key: value` or `:key => value`) in call arguments.
fn keyword_option<'t>(arguments: &'t str, key: &str) -> Option<&'t str> {
    let mut rest = arguments;
    while let Some(at) = rest.find(key) {
        let before = rest[..at].chars().next_back();
        let after = &rest[at + key.len()..];
        rest = after;
        let value = if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            None
        } else if let Some(value) = after.strip_prefix(':') {
            (before != Some(':')).then_some(value)
        } else if before == Some(':') {
            after.trim_start().strip_prefix("=>")
        } else {
            None
        };
        if let Some(value) = value {
            let value = value.trim_start();
            let end = value.find([',', ')']).unwrap_or(value.len());
            return Some(value[..end].trim_end());
        }
    }
    None
}

/// The method name a literal Symbol or String option value names.
fn literal_name(value: &str) -> Option<&str> {
    let name = match value.strip_prefix(':') {
        Some(symbol) => symbol,
        None => value
            .strip_prefix(['"', '\''])
            .and_then(|quoted| quoted.strip_suffix(['"', '\'']))?,
    };
    (method_name_prefix(name, false) == Some(name)).then_some(name)
}

impl AccessorOverrideScan {
    /// The names by class, with those of macros this file defines with a method definer.
    fn finish(mut self) -> AccessorOverrides {
        if let Some(delegate) = self.delegate.take() {
            let owner = delegate.owner.clone();
            self.add_names(&owner, delegate.defined_names());
        }
        let defining = self.defining_methods;
        let mut names = self.names;
        names.extend(
            self.macro_names
                .into_iter()
                .filter(|(callee, _, _)| defining.contains(callee))
                .map(|(_, class, names)| (class, names)),
        );
        AccessorOverrides { names }
    }

    fn read(&mut self, line: &DeclarationLine<'_>) {
        if let Some(mut delegate) = self.delegate.take() {
            if let DeclarationLine::Body(Some(owner), text) = *line
                && owner == delegate.owner
            {
                literal_name_args(text.trim_start(), &mut delegate.names);
                delegate.arguments.push(' ');
                delegate.arguments.push_str(text);
                if text.trim_end().ends_with(',') {
                    self.delegate = Some(delegate);
                } else {
                    let owner = delegate.owner.clone();
                    self.add_names(&owner, delegate.defined_names());
                }
                return;
            }
            let owner = delegate.owner.clone();
            self.add_names(&owner, delegate.defined_names());
        }
        let (owner, line) = match *line {
            DeclarationLine::Body(Some(owner), line) => (owner, line),
            DeclarationLine::MethodBody(method, line) => {
                self.continued = None;
                if self.defining_methods.last().map(String::as_str) != Some(method)
                    && calls_method_definer(line)
                {
                    self.defining_methods.push(method.to_string());
                }
                return;
            }
            _ => {
                self.continued = None;
                return;
            }
        };
        if let Some(arguments) = delegate_arguments(line) {
            self.continued = None;
            let mut names = Vec::new();
            literal_name_args(arguments, &mut names);
            let delegate = PendingDelegate {
                owner: owner.to_string(),
                names,
                arguments: arguments.to_string(),
            };
            if line.trim_end().ends_with(',') {
                self.delegate = Some(delegate);
            } else {
                self.add_names(owner, delegate.defined_names());
            }
            return;
        }
        let mut names = Vec::new();
        let (continues, unknown) = match self.continued.take() {
            Some(unknown) if line.starts_with([':', '"', '\'']) => {
                (literal_name_args(line, &mut names), unknown)
            }
            _ => match accessor_names_of_body_line(line, &mut names) {
                Some((continues, unknown)) => (continues, unknown.map(str::to_string)),
                None => (false, None),
            },
        };
        match &unknown {
            Some(callee) => {
                names.retain(|name| !name.ends_with(['=', '?']));
                if !names.is_empty() {
                    self.macro_names
                        .push((callee.clone(), owner.to_string(), names));
                }
            }
            None => self.add_names(owner, names),
        }
        if continues {
            self.continued = Some(unknown);
        }
    }

    fn add_names(&mut self, owner: &str, mut names: Vec<String>) {
        names.retain(|name| !name.ends_with(['=', '?']));
        if names.is_empty() {
            return;
        }
        match self.names.last_mut() {
            Some((class, class_names)) if class == owner => class_names.extend(names),
            _ => self.names.push((owner.to_string(), names)),
        }
    }
}

/// The argument text of an ActiveSupport `delegate` call line.
fn delegate_arguments(line: &str) -> Option<&str> {
    let args = strip_visibility_prefix(line).strip_prefix("delegate")?;
    let args = args.strip_prefix('(').or_else(|| args.strip_prefix(' '))?;
    Some(args.trim_start())
}

/// Whether a method body line calls one that defines methods, as a Ruby call
/// (`define_method`, `attr_reader`) or a library macro (`serialize`).
fn calls_method_definer(line: &str) -> bool {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| word.len() >= 4 && crate::inference::defines_methods(word))
}

/// The accessor names one class-body line may define. Returns, for a line that may define
/// any, whether its literal names continue on the next line and the macro Tyda does not know
/// it calls.
fn accessor_names_of_body_line<'l>(
    line: &'l str,
    names: &mut Vec<String>,
) -> Option<(bool, Option<&'l str>)> {
    let line = strip_visibility_prefix(line);
    let callee = identifier_prefix(line)?;
    let args = &line[callee.len()..];
    let args = match args.strip_prefix('(') {
        Some(args) => args,
        None if args.starts_with(' ') => args,
        None => return None,
    };
    if matches!(callee, "def" | "alias" | "alias_method") || RUBY_KEYWORDS.contains(&callee) {
        return None;
    }
    let unknown = match crate::inference::class_body_accessor_call(callee) {
        crate::inference::AccessorCall::Keeps => return None,
        crate::inference::AccessorCall::Defines => None,
        crate::inference::AccessorCall::Unknown => Some(callee),
    };
    let args = args.trim_start();
    // `enum status: { ... }` names the attribute with a keyword whose value lists more.
    if let Some(key) = identifier_prefix(args)
        && let Some(value) = args[key.len()..].strip_prefix(':')
    {
        if value.trim_start().starts_with(['{', '[']) {
            names.push(key.to_string());
        }
        return Some((false, unknown));
    }
    let continues = literal_name_args(args, names);
    match callee {
        // `alias_attribute :new, :old` defines only the new name.
        "alias_attribute" => names.truncate(1),
        // `store_accessor :store, :key` defines the keys and keeps the store's accessor.
        "store_accessor" if !names.is_empty() => {
            names.remove(0);
        }
        _ => {}
    }
    Some((continues, unknown))
}

/// Collects the leading literal Symbol and String arguments (`:a, "b"`). Returns whether the
/// list ends the line with a comma.
fn literal_name_args(args: &str, names: &mut Vec<String>) -> bool {
    let mut rest = args;
    loop {
        let name = if let Some(symbol) = rest.strip_prefix(':') {
            let Some(name) = method_name_prefix(symbol, false) else {
                return false;
            };
            rest = &symbol[name.len()..];
            name
        } else if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            let quoted = &rest[1..];
            let Some(end) = quoted.find(quote) else {
                return false;
            };
            rest = &quoted[end + 1..];
            &quoted[..end]
        } else {
            return false;
        };
        // A String may hold anything (`where("name = ?")`); only a method name counts.
        if method_name_prefix(name, true) == Some(name) {
            names.push(name.to_string());
        }
        let Some(after_comma) = rest.trim_start().strip_prefix(',') else {
            return false;
        };
        rest = after_comma.trim_start();
        if rest.is_empty() {
            return true;
        }
    }
}

/// A lowercase identifier at the start of `text`.
fn identifier_prefix(text: &str) -> Option<&str> {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    let name = &text[..end];
    name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        .then_some(name)
}

/// A method name at the start of `text`, with its `?` / `!` suffix, and with a writer's `=`
/// when `writer` allows it (`name=(value)`, not `name = value`).
fn method_name_prefix(text: &str, writer: bool) -> Option<&str> {
    let name = identifier_prefix(text)?;
    let rest = &text[name.len()..];
    let suffix = match rest.as_bytes() {
        [b'?' | b'!', ..] => 1,
        [b'=', next, ..] if writer && !matches!(next, b'=' | b'~' | b'>' | b' ') => 1,
        [b'='] if writer => 1,
        _ => 0,
    };
    Some(&text[..name.len() + suffix])
}

/// Keywords that start a line like a call with arguments (`when :done`, `return :x`).
const RUBY_KEYWORDS: &[&str] = &[
    "and", "break", "case", "defined", "do", "else", "elsif", "ensure", "for", "if", "in", "next",
    "not", "or", "redo", "rescue", "retry", "return", "super", "then", "undef", "unless", "until",
    "when", "while", "yield",
];

/// The terminator of a heredoc that starts on this line (`<<~'END'`, `<<-SQL`, `<<EOS`).
fn heredoc_terminator(line: &str) -> Option<String> {
    let start = line.find("<<")?;
    let rest = line[start + 2..].trim_start_matches(['~', '-']);
    let rest = rest.trim_start_matches(['\'', '"']);
    if !rest.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    Some(name)
}

/// What one source file declares that another file's analysis may read before the merge.
#[derive(Debug, Default)]
pub struct SourceDeclarations {
    pub namespaces: Vec<String>,
    pub literal_hash_methods: Vec<(String, Vec<String>)>,
    pub accessor_overrides: AccessorOverrides,
}

impl SourceDeclarations {
    pub fn of(source: &str) -> Self {
        let mut namespaces = Vec::new();
        let mut accessor_overrides = AccessorOverrideScan::default();
        scan_declaration_lines(source, |line| {
            if let DeclarationLine::Declared(name) = line
                && name.contains("::")
            {
                namespaces.push(name.to_string());
            }
            accessor_overrides.read(&line);
        });
        Self {
            namespaces,
            literal_hash_methods: source_literal_hash_methods(source),
            accessor_overrides: accessor_overrides.finish(),
        }
    }

    pub fn extend(&mut self, other: Self) {
        self.namespaces.extend(other.namespaces);
        self.literal_hash_methods.extend(other.literal_hash_methods);
        self.accessor_overrides.extend(other.accessor_overrides);
    }
}

/// Class methods whose body is a literal Hash, as `Owner.method` with the Hash keys
/// (`def self.sources = { push: 1 }`). An enum in another file can read its values from them.
pub fn source_literal_hash_methods(source: &str) -> Vec<(String, Vec<String>)> {
    if !may_define_literal_hash_method(source) {
        return Vec::new();
    }
    let parse_result = prism::parse(source.as_bytes());
    let mut methods = Vec::new();
    if let Some(program) = parse_result.node().as_program_node() {
        collect_literal_hash_methods(&program.statements().as_node(), None, &mut methods);
    }
    methods
}

/// A `def self.` line followed by a line that opens a Hash, or one that opens it itself.
fn may_define_literal_hash_method(source: &str) -> bool {
    if !source.contains("def self.") {
        return false;
    }
    let mut after_def = false;
    for line in source.lines() {
        let line = line.trim();
        if after_def && !line.is_empty() {
            if line.starts_with('{') {
                return true;
            }
            after_def = false;
        }
        if let Some(rest) = line.strip_prefix("def self.") {
            if rest.contains("= {") {
                return true;
            }
            after_def = !rest.contains('=');
        }
    }
    false
}

fn collect_literal_hash_methods(
    node: &Node<'_>,
    outer: Option<&str>,
    methods: &mut Vec<(String, Vec<String>)>,
) {
    let mut declare = |constant_path: Node<'_>, body: Option<Node<'_>>| {
        let written = String::from_utf8_lossy(constant_path.location().as_slice());
        let name = match (written.strip_prefix("::"), outer) {
            (Some(absolute), _) => absolute.to_string(),
            (None, Some(outer)) => crate::sym::join_scope(outer, &written),
            (None, None) => written.into_owned(),
        };
        if let Some(body) = body {
            collect_literal_hash_methods(&body, Some(&name), methods);
        }
    };
    match node {
        Node::StatementsNode { .. } => {
            let statements = node.as_statements_node().expect("must be StatementsNode");
            for statement in statements.body().iter() {
                collect_literal_hash_methods(&statement, outer, methods);
            }
        }
        Node::ClassNode { .. } => {
            let class = node.as_class_node().expect("must be ClassNode");
            declare(class.constant_path(), class.body());
        }
        Node::ModuleNode { .. } => {
            let module = node.as_module_node().expect("must be ModuleNode");
            declare(module.constant_path(), module.body());
        }
        Node::DefNode { .. } => {
            let def = node.as_def_node().expect("must be DefNode");
            let (Some(owner), Some(Node::SelfNode { .. }), None) =
                (outer, def.receiver(), def.parameters())
            else {
                return;
            };
            let body = match def.body() {
                Some(Node::StatementsNode { .. }) => {
                    let statements = def.body().and_then(|body| body.as_statements_node());
                    let mut body = statements.into_iter().flat_map(|s| s.body().iter());
                    match (body.next(), body.next()) {
                        (Some(only), None) => only,
                        _ => return,
                    }
                }
                Some(other) => other,
                None => return,
            };
            let Some(hash) = body.as_hash_node() else {
                return;
            };
            let mut keys = Vec::new();
            for element in hash.elements().iter() {
                let Some(key) = element.as_assoc_node().map(|assoc| assoc.key()) else {
                    return;
                };
                let key = match &key {
                    Node::SymbolNode { .. } => key.as_symbol_node().map(|s| s.unescaped().to_vec()),
                    Node::StringNode { .. } => key.as_string_node().map(|s| s.unescaped().to_vec()),
                    _ => None,
                };
                let Some(key) = key else {
                    return;
                };
                keys.push(String::from_utf8_lossy(&key).into_owned());
            }
            let method = String::from_utf8_lossy(def.name().as_slice());
            methods.push((format!("{owner}.{method}"), keys));
        }
        _ => {}
    }
}

pub fn source_case_equality_overrides(source: &str) -> SourceCaseEqualityOverrides {
    let mut candidates = source_override_candidates(source);
    if candidates.equality {
        candidates.equality = source_reopens_equality_dispatch_class(source);
    }
    if candidates.is_empty() {
        return SourceCaseEqualityOverrides::default();
    }
    let parse_result = prism::parse(source.as_bytes());
    let root = parse_result.node();
    source_case_equality_overrides_in_root(&root)
}

// Conditional and deferred bodies are excluded because their require may never run.
type RequiredStdlibFeatureLoad = (String, usize);
type MethodRequiredStdlibFeatureLoad = (usize, usize, String, usize);

#[derive(Default)]
struct RequiredStdlibFeatureCollector {
    loads: Vec<RequiredStdlibFeatureLoad>,
    class_body_loads: Vec<RequiredStdlibFeatureLoad>,
    method_loads: Vec<MethodRequiredStdlibFeatureLoad>,
    method_body: bool,
    class_body_depth: usize,
}

impl<'pr> prism::Visit<'pr> for RequiredStdlibFeatureCollector {
    fn visit_call_node(&mut self, node: &prism::CallNode<'pr>) {
        if node.name().as_slice() == b"require"
            && node.receiver().is_none()
            && node.block().is_none()
            && let Some(arguments) = node.arguments()
        {
            let mut arguments = arguments.arguments().iter();
            if let Some(Node::StringNode { .. }) = arguments.next()
                && arguments.next().is_none()
                && let Some(string) = node
                    .arguments()
                    .and_then(|arguments| arguments.arguments().iter().next())
                    .and_then(|argument| argument.as_string_node())
            {
                let feature = String::from_utf8_lossy(string.unescaped());
                let feature = feature.strip_suffix(".rb").unwrap_or(&feature);
                if !feature.is_empty() {
                    let load = (feature.to_string(), node.location().start_offset());
                    if self.class_body_depth == 0 {
                        self.loads.push(load);
                    } else {
                        self.class_body_loads.push(load);
                    }
                }
            }
        }
        if let Some(receiver) = node.receiver() {
            self.visit(&receiver);
        }
        if let Some(arguments) = node.arguments() {
            self.visit_arguments_node(&arguments);
        }
    }

    fn visit_class_node(&mut self, node: &prism::ClassNode<'pr>) {
        self.visit(&node.constant_path());
        if let Some(superclass) = node.superclass() {
            self.visit(&superclass);
        }
        self.class_body_depth += 1;
        if let Some(body) = node.body() {
            self.visit(&body);
        }
        self.class_body_depth -= 1;
    }

    fn visit_module_node(&mut self, node: &prism::ModuleNode<'pr>) {
        self.visit(&node.constant_path());
        self.class_body_depth += 1;
        if let Some(body) = node.body() {
            self.visit(&body);
        }
        self.class_body_depth -= 1;
    }

    fn visit_singleton_class_node(&mut self, node: &prism::SingletonClassNode<'pr>) {
        self.visit(&node.expression());
        self.class_body_depth += 1;
        if let Some(body) = node.body() {
            self.visit(&body);
        }
        self.class_body_depth -= 1;
    }

    fn visit_def_node(&mut self, node: &prism::DefNode<'pr>) {
        let Some(body) = node.body() else {
            return;
        };
        let mut collector = Self {
            method_body: true,
            ..Self::default()
        };
        prism::Visit::visit(&mut collector, &body);
        self.method_loads
            .extend(collector.loads.into_iter().map(|(feature, offset)| {
                (
                    node.location().start_offset(),
                    node.location().end_offset(),
                    feature,
                    offset,
                )
            }));
    }

    fn visit_block_node(&mut self, _node: &prism::BlockNode<'pr>) {}

    fn visit_lambda_node(&mut self, _node: &prism::LambdaNode<'pr>) {}

    fn visit_if_node(&mut self, node: &prism::IfNode<'pr>) {
        prism::Visit::visit(self, &node.predicate());
    }

    fn visit_unless_node(&mut self, node: &prism::UnlessNode<'pr>) {
        prism::Visit::visit(self, &node.predicate());
    }

    fn visit_case_node(&mut self, node: &prism::CaseNode<'pr>) {
        if let Some(predicate) = node.predicate() {
            prism::Visit::visit(self, &predicate);
        }
        if let Some(when) = node.conditions().iter().next()
            && let Some(when) = when.as_when_node()
            && let Some(condition) = when.conditions().iter().next()
        {
            prism::Visit::visit(self, &condition);
        }
    }

    fn visit_case_match_node(&mut self, node: &prism::CaseMatchNode<'pr>) {
        if let Some(predicate) = node.predicate() {
            prism::Visit::visit(self, &predicate);
        }
    }

    fn visit_while_node(&mut self, node: &prism::WhileNode<'pr>) {
        prism::Visit::visit(self, &node.predicate());
    }

    fn visit_until_node(&mut self, node: &prism::UntilNode<'pr>) {
        prism::Visit::visit(self, &node.predicate());
    }

    fn visit_for_node(&mut self, node: &prism::ForNode<'pr>) {
        prism::Visit::visit(self, &node.collection());
    }

    fn visit_and_node(&mut self, node: &prism::AndNode<'pr>) {
        prism::Visit::visit(self, &node.left());
    }

    fn visit_or_node(&mut self, node: &prism::OrNode<'pr>) {
        prism::Visit::visit(self, &node.left());
    }

    fn visit_rescue_node(&mut self, _node: &prism::RescueNode<'pr>) {}

    fn visit_rescue_modifier_node(&mut self, _node: &prism::RescueModifierNode<'pr>) {}

    fn visit_begin_node(&mut self, node: &prism::BeginNode<'pr>) {
        if self.method_body || node.rescue_clause().is_some() || node.ensure_clause().is_some() {
            return;
        }
        if let Some(statements) = node.statements() {
            self.visit_statements_node(&statements);
        }
    }
}

// Conditional and deferred bodies are excluded because their require may never run.
fn collect_required_stdlib_feature_loads(
    node: &Node<'_>,
) -> (
    Vec<RequiredStdlibFeatureLoad>,
    Vec<RequiredStdlibFeatureLoad>,
    Vec<MethodRequiredStdlibFeatureLoad>,
) {
    let mut collector = RequiredStdlibFeatureCollector::default();
    prism::Visit::visit(&mut collector, node);
    collector.loads.sort_unstable_by_key(|(_, offset)| *offset);
    collector
        .class_body_loads
        .sort_unstable_by_key(|(_, offset)| *offset);
    collector
        .method_loads
        .sort_unstable_by_key(|(_, _, _, offset)| *offset);
    (
        collector.loads,
        collector.class_body_loads,
        collector.method_loads,
    )
}

fn source_defines_require_override(root: &Node<'_>) -> (bool, bool, bool) {
    struct RequireOverrideVisitor {
        scope_depth: usize,
        class_body_depth: usize,
        singleton_class_depth: usize,
        scope_stack: Vec<(bool, bool, bool, Option<usize>)>,
        global_require_owner_scope: Option<usize>,
        found: bool,
        found_any: bool,
        found_class_body_singleton_override: bool,
    }

    impl RequireOverrideVisitor {
        fn is_global_require_owner(node: &Node<'_>) -> bool {
            let path = if let Some(class_node) = node.as_class_node() {
                class_node.constant_path().location().as_slice()
            } else if let Some(module_node) = node.as_module_node() {
                module_node.constant_path().location().as_slice()
            } else {
                return false;
            };
            matches!(
                path.strip_prefix(b"::").unwrap_or(path),
                b"Kernel" | b"Object"
            )
        }

        fn alias_may_define_require(node: &Node<'_>) -> bool {
            if let Some(alias) = node.as_alias_method_node() {
                let new_name = alias.new_name();
                return match &new_name {
                    Node::SymbolNode { .. } => new_name
                        .as_symbol_node()
                        .is_some_and(|name| name.unescaped() == b"require"),
                    Node::StringNode { .. } => new_name
                        .as_string_node()
                        .is_some_and(|name| name.unescaped() == b"require"),
                    _ => true,
                };
            }
            let Some(call) = node.as_call_node() else {
                return false;
            };
            if call.name().as_slice() != b"alias_method"
                || call
                    .receiver()
                    .is_some_and(|receiver| !matches!(receiver, Node::SelfNode { .. }))
            {
                return false;
            }
            let Some(new_name) = call
                .arguments()
                .and_then(|arguments| arguments.arguments().iter().next())
            else {
                return true;
            };
            match &new_name {
                Node::SymbolNode { .. } => new_name
                    .as_symbol_node()
                    .is_some_and(|name| name.unescaped() == b"require"),
                Node::StringNode { .. } => new_name
                    .as_string_node()
                    .is_some_and(|name| name.unescaped() == b"require"),
                _ => true,
            }
        }

        fn method_name_may_be_require(node: &Node<'_>) -> bool {
            match node {
                Node::SymbolNode { .. } => node
                    .as_symbol_node()
                    .is_some_and(|name| name.unescaped() == b"require"),
                Node::StringNode { .. } => node
                    .as_string_node()
                    .is_some_and(|name| name.unescaped() == b"require"),
                _ => true,
            }
        }

        fn literal_method_name(node: &Node<'_>) -> Option<Vec<u8>> {
            match node {
                Node::SymbolNode { .. } => {
                    node.as_symbol_node().map(|name| name.unescaped().to_vec())
                }
                Node::StringNode { .. } => {
                    node.as_string_node().map(|name| name.unescaped().to_vec())
                }
                _ => None,
            }
        }

        fn method_table_mutator(method_name: &[u8]) -> bool {
            matches!(
                method_name,
                b"alias_method"
                    | b"define_method"
                    | b"define_singleton_method"
                    | b"remove_method"
                    | b"undef_method"
            )
        }

        fn evaluator(method_name: &[u8]) -> bool {
            matches!(
                method_name,
                b"eval" | b"class_eval" | b"module_eval" | b"instance_eval"
            )
        }

        fn call_may_change_require(call: &prism::CallNode<'_>) -> bool {
            let arguments = call
                .arguments()
                .map(|arguments| arguments.arguments().iter());
            match call.name().as_slice() {
                b"alias_method"
                | b"define_method"
                | b"define_singleton_method"
                | b"remove_method"
                | b"undef_method" => arguments
                    .and_then(|mut arguments| arguments.next())
                    .is_none_or(|name| Self::method_name_may_be_require(&name)),
                b"send" | b"__send__" | b"public_send" => {
                    let Some(mut arguments) = arguments else {
                        return true;
                    };
                    let Some(selector) = arguments.next() else {
                        return true;
                    };
                    let Some(selector) = Self::literal_method_name(&selector) else {
                        return true;
                    };
                    if Self::method_table_mutator(&selector) {
                        arguments
                            .next()
                            .is_none_or(|name| Self::method_name_may_be_require(&name))
                    } else {
                        Self::evaluator(&selector)
                    }
                }
                name if Self::evaluator(name) => true,
                _ => false,
            }
        }

        fn call_may_change_class_body_require(call: &prism::CallNode<'_>) -> bool {
            let method_name = call.name().as_slice();
            Self::call_may_change_require(call)
                && (method_name == b"define_singleton_method"
                    || Self::evaluator(method_name)
                    || matches!(method_name, b"send" | b"__send__" | b"public_send"))
        }

        fn undef_may_remove_require(node: &Node<'_>) -> bool {
            node.as_undef_node().is_some_and(|undef| {
                undef
                    .names()
                    .iter()
                    .any(|name| Self::method_name_may_be_require(&name))
            })
        }

        fn receiver_may_target_global_require_owner(call: &prism::CallNode<'_>) -> bool {
            call.receiver()
                .is_some_and(|receiver| !matches!(receiver, Node::SelfNode { .. }))
        }
    }

    impl<'pr> ruby_prism::Visit<'pr> for RequireOverrideVisitor {
        fn visit_branch_node_enter(&mut self, node: Node<'pr>) {
            if let Some(definition) = node.as_def_node()
                && definition.name().as_slice() == b"require"
            {
                self.found_any = true;
                if self.class_body_depth > 0
                    && (definition.receiver().is_some() || self.singleton_class_depth > 0)
                {
                    self.found_class_body_singleton_override = true;
                }
                if self.scope_depth == 0
                    || (definition.receiver().is_none()
                        && self.global_require_owner_scope == Some(self.scope_depth))
                {
                    self.found = true;
                }
            }
            if Self::alias_may_define_require(&node) {
                self.found_any = true;
                if self.class_body_depth > 0 && self.singleton_class_depth > 0 {
                    self.found_class_body_singleton_override = true;
                }
                if self.scope_depth == 0
                    || self.global_require_owner_scope == Some(self.scope_depth)
                {
                    self.found = true;
                }
            }

            if let Some(call) = node.as_call_node() {
                let changes_require = Self::call_may_change_require(&call);
                let changes_method_lookup =
                    matches!(call.name().as_slice(), b"include" | b"prepend");
                if changes_require || changes_method_lookup {
                    self.found_any = true;
                    if self.class_body_depth > 0 && Self::call_may_change_class_body_require(&call)
                    {
                        self.found_class_body_singleton_override = true;
                    }
                    if self.scope_depth == 0
                        || self.global_require_owner_scope == Some(self.scope_depth)
                        || Self::receiver_may_target_global_require_owner(&call)
                    {
                        self.found = true;
                    }
                }
            }

            if Self::undef_may_remove_require(&node) {
                self.found_any = true;
                if self.class_body_depth > 0 && self.singleton_class_depth > 0 {
                    self.found_class_body_singleton_override = true;
                }
                if self.scope_depth == 0
                    || self.global_require_owner_scope == Some(self.scope_depth)
                {
                    self.found = true;
                }
            }

            let is_global_require_owner =
                self.scope_depth == 0 && Self::is_global_require_owner(&node);
            let root_singleton_class = self.scope_depth == 0
                && node
                    .as_singleton_class_node()
                    .is_some_and(|singleton_class| {
                        singleton_class.expression().as_self_node().is_some()
                    });
            let opens_scope = (node.as_def_node().is_some()
                || node.as_class_node().is_some()
                || node.as_module_node().is_some()
                || node.as_singleton_class_node().is_some())
                && !root_singleton_class;
            let opens_class_body = (node.as_class_node().is_some()
                || node.as_module_node().is_some()
                || node.as_singleton_class_node().is_some())
                && !root_singleton_class;
            let opens_singleton_class =
                node.as_singleton_class_node().is_some() && !root_singleton_class;
            self.scope_stack.push((
                opens_scope,
                opens_class_body,
                opens_singleton_class,
                self.global_require_owner_scope,
            ));
            self.scope_depth += usize::from(opens_scope);
            self.class_body_depth += usize::from(opens_class_body);
            self.singleton_class_depth += usize::from(opens_singleton_class);
            if is_global_require_owner {
                self.global_require_owner_scope = Some(self.scope_depth);
            }
        }

        fn visit_branch_node_leave(&mut self) {
            if let Some((
                opens_scope,
                opens_class_body,
                opens_singleton_class,
                previous_global_require_owner_scope,
            )) = self.scope_stack.pop()
            {
                if opens_scope {
                    self.scope_depth -= 1;
                }
                self.class_body_depth -= usize::from(opens_class_body);
                self.singleton_class_depth -= usize::from(opens_singleton_class);
                self.global_require_owner_scope = previous_global_require_owner_scope;
            }
        }
    }

    let mut visitor = RequireOverrideVisitor {
        scope_depth: 0,
        class_body_depth: 0,
        singleton_class_depth: 0,
        scope_stack: Vec::new(),
        global_require_owner_scope: None,
        found: false,
        found_any: false,
        found_class_body_singleton_override: false,
    };
    ruby_prism::Visit::visit(&mut visitor, root);
    (
        visitor.found,
        visitor.found_any,
        visitor.found_class_body_singleton_override,
    )
}

fn source_may_define_require_override(source: &str) -> bool {
    if [
        "alias",
        "define_method",
        "define_singleton_method",
        "undef_method",
        "remove_method",
        "prepend",
        "include",
        "undef ",
    ]
    .iter()
    .any(|marker| source.contains(marker))
        || [
            "send",
            "__send__",
            "public_send",
            "eval",
            "class_eval",
            "module_eval",
            "instance_eval",
        ]
        .iter()
        .any(|method| contains_exact_method_name(source, method))
    {
        return true;
    }
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let line = line.trim_start();
        if line.starts_with('#') {
            continue;
        }
        let Some(definition) = line.find("def") else {
            continue;
        };
        let after_def = line[definition + "def".len()..].trim();
        if contains_exact_require_name(after_def)
            || after_def.is_empty()
            || after_def.starts_with('#')
            || after_def == "self"
            || after_def.starts_with('(')
            || after_def.ends_with('.')
            || after_def.ends_with("::")
            || after_def.ends_with('\\')
            || lines
                .clone()
                .find(|line| {
                    let line = line.trim_start();
                    !line.is_empty() && !line.starts_with('#')
                })
                .is_some_and(|line| {
                    let line = line.trim_start();
                    line.starts_with('.') || line.starts_with("::")
                })
        {
            return true;
        }
    }
    false
}

fn contains_exact_require_name(source: &str) -> bool {
    contains_exact_method_name(source, "require")
}

fn contains_exact_method_name(source: &str, method: &str) -> bool {
    source.match_indices(method).any(|(start, _)| {
        let end = start + method.len();
        let before_is_identifier =
            start > 0 && is_ruby_identifier_byte(source.as_bytes()[start - 1]);
        let after_is_method_suffix = source.as_bytes().get(end).is_some_and(|byte| {
            is_ruby_identifier_byte(*byte) || matches!(*byte, b'?' | b'!' | b'=')
        });
        !before_is_identifier && !after_is_method_suffix
    })
}

#[cfg(test)]
fn statically_required_stdlib_features(root: &Node<'_>, source: &str) -> BTreeSet<String> {
    statically_required_stdlib_feature_loads(root, source)
        .0
        .into_iter()
        .map(|(feature, _)| feature)
        .collect()
}

fn statically_required_stdlib_feature_loads(
    root: &Node<'_>,
    source: &str,
) -> (
    Vec<RequiredStdlibFeatureLoad>,
    Vec<MethodRequiredStdlibFeatureLoad>,
) {
    let (mut file_loads, mut class_body_loads, mut method_loads) =
        collect_required_stdlib_feature_loads(root);
    if file_loads.is_empty() && class_body_loads.is_empty() && method_loads.is_empty() {
        return (file_loads, method_loads);
    }
    let (global_override, any_override, class_body_singleton_override) =
        if source_may_define_require_override(source) {
            source_defines_require_override(root)
        } else {
            (false, false, false)
        };
    if global_override {
        file_loads.clear();
        class_body_loads.clear();
    } else if class_body_singleton_override {
        class_body_loads.clear();
    }
    if global_override || any_override {
        method_loads.clear();
    }
    file_loads.extend(class_body_loads);
    file_loads.sort_unstable_by_key(|(_, offset)| *offset);
    (file_loads, method_loads)
}

fn is_ruby_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

fn build_engine_with_timings<'a>(
    request: AnalysisRequest<'a>,
) -> (InferenceEngine<'a>, AnalysisTimings) {
    let parse_started = Instant::now();
    let parse_result = prism::parse(request.source.as_bytes());
    let parse_time = parse_started.elapsed();
    let (engine, mut timings) = build_engine_from_parse(request, &parse_result);
    timings.parse = parse_time;
    (engine, timings)
}

fn build_engine_from_parse<'a>(
    request: AnalysisRequest<'a>,
    parse_result: &prism::ParseResult<'_>,
) -> (InferenceEngine<'a>, AnalysisTimings) {
    let AnalysisRequest {
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        options,
        dependency_collection,
        hover_snapshot_mode,
        annotated_body_hover_mode,
        external_rbs_loading,
        resolution_depth,
        rbi_declaration_source,
        replay_bodies,
    } = request;
    let mut timings = AnalysisTimings::default();

    // Deeply pathological nesting is bounded-degraded via the fuel budget, while legitimately large files keep full accuracy.
    crate::inference::set_infer_node_fuel_budget(source.len());

    let root = parse_result.node();

    let mut engine = InferenceEngine::new();
    if !source_override_candidates(source).is_empty() {
        let overrides = source_case_equality_overrides_in_root(&root);
        engine.record_source_case_equality_overrides(
            overrides.base_class_dispatch,
            overrides.numeric_dispatch,
            overrides.block_given_override,
        );
        engine.set_source_base_case_equality_override(
            resolution_depth.keeps_only_exported_facts() && overrides.base_class_dispatch,
        );
    }
    engine.set_record_hover_snapshots(hover_snapshot_mode.should_record());
    engine.set_record_coverage(hover_snapshot_mode.should_record_coverage());
    engine.set_record_annotated_method_body_hover_snapshots(
        annotated_body_hover_mode.should_record(),
    );
    engine.set_analyzing_rbi_declaration(rbi_declaration_source);
    if let Some(replay) = replay_bodies {
        engine.limit_bodies_to_replay(
            replay.offsets.clone(),
            replay.workspace,
            replay.grades_sites,
        );
    }
    engine.set_defer_unresolved_body_call_sites(!resolution_depth.keeps_only_exported_facts());
    engine.set_track_deferred_block_receiver_bodies(
        resolution_depth.replays_deferred_block_receiver_bodies(),
    );
    let mut effective_dsl_activation = options.dsl_activation.clone();
    detect_realtime_dsl_from_source(source, &mut effective_dsl_activation);
    engine.set_dsl_activation(effective_dsl_activation);
    engine.set_rails_mode(options.rails_mode);
    engine.set_ruby_version(options.project_versions.ruby);
    engine.set_rails_version(options.project_versions.rails);
    if let Some(ref root) = options.project_root {
        engine.set_project_root(root.clone());
    }

    if let Some(fp) = file_path {
        engine.set_file_path(fp);
    }

    if let Some(rbs_reg) = rbs_registry {
        let preload_started = Instant::now();
        match external_rbs_loading {
            ExternalRbsLoading::Preload => engine.pre_load_rbs(rbs_reg),
            ExternalRbsLoading::OnDemand => engine.set_external_rbs(rbs_reg),
        }
        if rbs_reg.has_source_accessor_overrides() {
            engine.set_source_class_bodies(source_class_bodies(source));
        }
        timings.preload = preload_started.elapsed();
    }

    if let Some(loader) = lazy_loader {
        engine.set_lazy_loader(loader);
        if source.contains("require") {
            let feature_load_started = Instant::now();
            let (feature_loads, method_feature_loads) =
                statically_required_stdlib_feature_loads(&root, source);
            engine.set_required_stdlib_feature_loads(feature_loads.clone());
            engine.set_method_required_stdlib_feature_loads(method_feature_loads.clone());
            let features = feature_loads
                .iter()
                .map(|(feature, _)| feature.clone())
                .chain(
                    method_feature_loads
                        .iter()
                        .map(|(_, _, feature, _)| feature.clone()),
                )
                .collect::<BTreeSet<_>>();
            engine.merge_required_stdlib_features(features);
            timings.preload += feature_load_started.elapsed();
        }
    }

    if let Some(loader) = lazy_rbi_loader {
        engine.set_lazy_rbi_loader(loader);
    }

    if source.contains("with_index") || source.contains("with_object") {
        engine.collect_separate_yield_block_params(&root);
    }

    let sorbet_mode = sorbet_comment_mode(options.project_root.as_deref(), file_path);
    if sorbet_mode {
        let type_aliases =
            extract_sorbet_comment_type_aliases(source, engine.registry().type_aliases());
        for (alias_name, ty) in type_aliases {
            engine.add_type_alias(&alias_name, ty);
        }
        engine.set_self_bind_comments(extract_sorbet_self_bind_comments(parse_result));
    }
    let comments_started = Instant::now();
    let comments = extract_annotation_comments(parse_result, sorbet_mode);
    timings.comments = comments_started.elapsed();
    // Common subset of rbs-inline / Sorbet — narrowing still works even in projects without `sorbet/config`.
    engine.set_inline_assertion_comments(extract_inline_assertion_comments(parse_result));

    if let Node::ProgramNode { .. } = &root {
        let program = root.as_program_node().expect("root must be ProgramNode");
        let statements = program.statements();

        let mut pending_sig: Option<String> = None;
        let top_level_collection_started = Instant::now();
        for node in statements.body().iter() {
            if let Some(sig_source) = extract_sig_source(&node) {
                pending_sig = Some(sig_source);
                continue;
            }
            engine.collect_top_level_definitions_and_calls(
                &node,
                parse_result,
                &comments,
                pending_sig.take(),
            );
        }
        engine.refresh_program_methods_after_collection(&program, parse_result);
        timings.definition_collection = top_level_collection_started.elapsed();

        if !resolution_depth.keeps_only_exported_facts() {
            engine.load_abstract_method_overriders();

            let build_subclass_index_started = Instant::now();
            engine.build_subclass_index();
            timings.build_subclass_index = build_subclass_index_started.elapsed();

            let finalize_pending_scoped_type_refs_started = Instant::now();
            engine.finalize_pending_scoped_type_refs();
            timings.finalize_pending_scoped_type_refs =
                finalize_pending_scoped_type_refs_started.elapsed();

            let resolve_subclass_method_refs_started = Instant::now();
            engine.resolve_subclass_method_refs();
            timings.resolve_subclass_method_refs = resolve_subclass_method_refs_started.elapsed();
        }

        if !resolution_depth.keeps_only_exported_facts() {
            let merge_alias_call_sites_started = Instant::now();
            engine.merge_alias_call_sites();
            timings.merge_alias_call_sites = merge_alias_call_sites_started.elapsed();
        }

        if engine.needs_parameter_reference_resolution() {
            let parameter_reference_resolution_started = Instant::now();
            engine.resolve_parameter_references_from_calls();
            timings.parameter_reference_resolution =
                parameter_reference_resolution_started.elapsed();
        }
        if !resolution_depth.keeps_only_exported_facts()
            && engine.has_self_calls_reaching_subclass_returns()
        {
            // Subclass methods that took their parameters from a parent's self calls now return
            // types the parent's calls can read.
            let resolve_subclass_method_refs_started = Instant::now();
            engine.resolve_subclass_method_refs();
            timings.resolve_subclass_method_refs += resolve_subclass_method_refs_started.elapsed();
        }

        if resolution_depth.replays_deferred_block_receiver_bodies() {
            let backward_propagate_started = Instant::now();
            engine.replay_deferred_block_receiver_bodies(&program, parse_result);
            timings.backward_propagate = backward_propagate_started.elapsed();

            let receiver_reference_preload_started = Instant::now();
            let receiver_references_preloaded = engine.preload_callsite_receiver_reference_types();
            timings.receiver_reference_preload = receiver_reference_preload_started.elapsed();

            if receiver_references_preloaded {
                let parameter_reference_resolution_started = Instant::now();
                engine.resolve_parameter_references_from_calls();
                timings.parameter_reference_resolution +=
                    parameter_reference_resolution_started.elapsed();
            }
        }

        if !resolution_depth.keeps_only_exported_facts() {
            let resolve_method_return_refs_started = Instant::now();
            engine.resolve_method_return_refs();
            timings.resolve_method_return_refs = resolve_method_return_refs_started.elapsed();

            let backward_propagate_started = Instant::now();
            engine.backward_propagate(&program, parse_result);
            timings.backward_propagate = backward_propagate_started.elapsed();

            let receiver_reference_preload_started = Instant::now();
            let receiver_references_preloaded = engine.preload_callsite_receiver_reference_types();
            timings.receiver_reference_preload += receiver_reference_preload_started.elapsed();

            if receiver_references_preloaded {
                let parameter_reference_resolution_started = Instant::now();
                engine.resolve_parameter_references_from_calls();
                timings.parameter_reference_resolution +=
                    parameter_reference_resolution_started.elapsed();
            }

            let sync_module_function_mirrors_started = Instant::now();
            engine.sync_module_function_mirrors();
            timings.sync_module_function_mirrors = sync_module_function_mirrors_started.elapsed();

            let receiver_reference_preload_started = Instant::now();
            engine.preload_receiver_reference_types();
            timings.receiver_reference_preload = receiver_reference_preload_started.elapsed();

            // The classes loaded for the passes above dropped the index that says which
            // classes mix a module in.
            engine.ensure_subclass_index();
            engine.settle_abstract_self_call_returns();
            engine.apply_void_when_unknown_returns();
        }

        if hover_snapshot_mode.should_record() {
            let hover_snapshots_started = Instant::now();
            engine.collect_top_level_hovers_isolated(&program, parse_result);
            timings.hover_snapshots = hover_snapshots_started.elapsed();
        }
    }

    if dependency_collection.is_enabled() {
        let deps_started = Instant::now();
        engine.finalize_deps();
        timings.deps = deps_started.elapsed();
    }
    (engine, timings)
}

fn analyze_source_impl(
    source: &str,
    rbs_registry: Option<&TypeRegistry>,
    lazy_loader: Option<&LazyRbsLoader>,
    lazy_rbi_loader: Option<&LazyRbiLoader>,
    file_path: Option<&str>,
) -> TypeRegistry {
    let ((registry, _deps), _timings) = analyze_source_inner_with_timings(
        source,
        rbs_registry,
        lazy_loader,
        lazy_rbi_loader,
        file_path,
        AnalysisOptions::default(),
        DependencyCollection::Disabled,
    );
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dep_graph::FileDeps;
    use crate::rbs::stdlib_loader::LazyRbsLoader;
    use crate::registry::TypeRegistry;
    use crate::scenario::{ScenarioConfig, parse_scenario_file};
    use rayon::prelude::*;
    use ruby_prism as prism;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use walkdir::WalkDir;

    #[test]
    fn hover_body_truncates_only_the_display_text() {
        let body = (0..160)
            .map(|i| format!("Type{i}"))
            .collect::<Vec<_>>()
            .join(" | ");
        let hover = HoverResult {
            name: "value".to_string(),
            ty: Type::LiteralString("kept".to_string()),
            display_rbs: Some(format!("value: {body}")),
            type_params: Vec::new(),
            can_enrich_from_workspace: false,
            unresolved_method: None,
        };

        let rendered = format_hover_body(&hover);
        let displayed_body = rendered.strip_prefix("[Tyda] ").unwrap();

        assert!(displayed_body.ends_with('…'));
        assert!(displayed_body.chars().count() <= HOVER_BODY_MAX_CHARS);
        assert_eq!(hover.ty, Type::LiteralString("kept".to_string()));
    }

    fn analyze_with_dependency_collection(
        source: &str,
        dependency_collection: DependencyCollection,
    ) -> FileDeps {
        let ((_registry, deps), _timings) = analyze_source_inner_with_timings(
            source,
            None,
            None,
            None,
            None,
            AnalysisOptions::default(),
            dependency_collection,
        );
        deps
    }

    #[test]
    fn literal_top_level_requires_load_only_matching_stdlib_features() {
        let source = concat!(
            "require \"shellwords\"\n",
            "consume([require(\"date\")])\n",
            "require(feature)\n",
            "def load_later\n",
            "  require \"date\"\n",
            "end\n",
            "if enabled?\n",
            "  require \"yaml\"\n",
            "end\n",
            "module LoadAtFileTime\n",
            "  require \"set\"\n",
            "end\n",
        );
        let parse_result = prism::parse(source.as_bytes());
        let features = statically_required_stdlib_features(&parse_result.node(), source);

        assert_eq!(
            features,
            BTreeSet::from([
                "date".to_string(),
                "set".to_string(),
                "shellwords".to_string()
            ])
        );
    }

    #[test]
    fn literal_requires_in_eager_conditions_are_collected_but_short_circuit_rhs_is_not() {
        let source = concat!(
            "if require \"shellwords\"\n",
            "end\n",
            "require(\"date\") && enabled?\n",
            "enabled? || require(\"yaml\")\n",
            "case require(\"set\")\n",
            "when true\n",
            "end\n",
            "case true\n",
            "when require(\"pp\")\n",
            "when require(\"yaml\")\n",
            "end\n",
        );
        let parse_result = prism::parse(source.as_bytes());
        assert_eq!(
            statically_required_stdlib_features(&parse_result.node(), source),
            BTreeSet::from([
                "date".to_string(),
                "pp".to_string(),
                "set".to_string(),
                "shellwords".to_string()
            ])
        );
    }

    #[test]
    fn literal_requires_are_not_assumed_when_top_level_require_is_redefined() {
        assert!(!source_may_define_require_override(
            "def require_feature = true\n"
        ));
        assert!(!source_may_define_require_override("def require? = true\n"));

        let source = "def require(feature) = false\nrequire \"shellwords\"\n";
        let parse_result = prism::parse(source.as_bytes());
        assert!(statically_required_stdlib_features(&parse_result.node(), source).is_empty());

        for source in [
            "module Kernel\n  def require(feature) = false\nend\nrequire \"shellwords\"\n",
            "class Object\n  def require(feature) = false\nend\nrequire \"shellwords\"\n",
        ] {
            let parse_result = prism::parse(source.as_bytes());
            assert!(
                statically_required_stdlib_features(&parse_result.node(), source).is_empty(),
                "global require owners must prevent static feature loading: {source}"
            );
        }

        let source =
            "class LocalLoader\n  def require(feature) = false\nend\nrequire \"shellwords\"\n";
        let parse_result = prism::parse(source.as_bytes());
        assert_eq!(
            statically_required_stdlib_features(&parse_result.node(), source),
            BTreeSet::from(["shellwords".to_string()])
        );

        let source = "def\n  require(feature) = false\nrequire \"shellwords\"\n";
        let parse_result = prism::parse(source.as_bytes());
        assert!(statically_required_stdlib_features(&parse_result.node(), source).is_empty());

        let source = "def Object\n  .require(feature) = false\nrequire \"shellwords\"\n";
        let parse_result = prism::parse(source.as_bytes());
        assert!(statically_required_stdlib_features(&parse_result.node(), source).is_empty());

        assert!(source_may_define_require_override(
            "def\n  require(feature) = false\n"
        ));
        assert!(source_may_define_require_override(
            "def Kernel\n  .require(feature)\n"
        ));
    }

    #[test]
    fn literal_requires_are_not_assumed_when_require_is_aliased() {
        for source in [
            "def fake_require(feature) = false\nalias require fake_require\nrequire \"shellwords\"\n",
            "def fake_require(feature) = false\nalias_method :require, :fake_require\nrequire \"shellwords\"\n",
        ] {
            let parse_result = prism::parse(source.as_bytes());
            assert!(
                statically_required_stdlib_features(&parse_result.node(), source).is_empty(),
                "an aliased require must not load a feature statically: {source}"
            );
        }
    }

    #[test]
    fn shellwords_string_extensions_follow_literal_require() {
        let vendor_rbs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs");
        let loader =
            LazyRbsLoader::from_rbs_roots(vec![vendor_rbs.join("core"), vendor_rbs.join("stdlib")]);
        let source = r#"
require "shellwords"

def shellwords_escape = "tool name".shellescape
def shellwords_split = "tool name".shellsplit
def shellwords_module_escape = Shellwords.shellescape("tool name")
def shellwords_module_split = Shellwords.shellsplit("tool name")
"#;
        let loaded = analyze_source_with_lazy_rbs(source, None, &loader);
        assert_eq!(
            loaded.lookup_method_return_type("Object", "shellwords_escape"),
            Some(Type::String)
        );
        assert_eq!(
            loaded.lookup_method_return_type("Object", "shellwords_split"),
            Some(Type::Array(Some(Box::new(Type::String))))
        );
        assert_eq!(
            loaded.lookup_method_return_type("Object", "shellwords_module_escape"),
            Some(Type::String)
        );
        assert_eq!(
            loaded.lookup_method_return_type("Object", "shellwords_module_split"),
            Some(Type::Array(Some(Box::new(Type::String))))
        );
    }

    #[test]
    fn shellwords_plugin_works_without_an_rbs_stdlib_root() {
        let core_rbs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
        let loader = LazyRbsLoader::new(core_rbs);
        let source = r#"
require "shellwords"

def shellwords_escape = "tool name".shellescape
def shellwords_split = "tool name".shellsplit
"#;
        let loaded = analyze_source_with_lazy_rbs(source, None, &loader);
        assert_eq!(
            loaded.lookup_method_return_type("Object", "shellwords_escape"),
            Some(Type::String)
        );
        assert_eq!(
            loaded.lookup_method_return_type("Object", "shellwords_split"),
            Some(Type::Array(Some(Box::new(Type::String))))
        );
    }

    #[test]
    fn cli_diagnostic_replay_retains_required_stdlib_features() {
        let vendor_rbs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs");
        let loader =
            LazyRbsLoader::from_rbs_roots(vec![vendor_rbs.join("core"), vendor_rbs.join("stdlib")]);
        let source = concat!(
            "require \"shellwords\"\n",
            "class ShellwordsProbe\n",
            "  def self.escape = \"tool name\".shellescape\n",
            "  def self.split = \"tool name\".shellsplit\n",
            "end\n",
        );
        let (snapshot, _) = analyze_cli_diagnostic_target_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "shellwords.rb",
            AnalysisOptions::default(),
            true,
        );
        assert_eq!(
            snapshot
                .registry()
                .lookup_method_return_type("String", "shellescape"),
            None,
            "compacted snapshots should not retain external feature shapes"
        );

        let diagnostics =
            cli_diagnostics_from_snapshot(&snapshot, source, "shellwords.rb", &loader, None, None);
        assert!(
            diagnostics.is_empty(),
            "unexpected diagnostics: {diagnostics:?}"
        );

        let diagnostics = cli_diagnostics_from_snapshot_owned(
            snapshot,
            source,
            "shellwords.rb",
            &loader,
            None,
            None,
        );
        assert!(
            diagnostics.is_empty(),
            "unexpected diagnostics: {diagnostics:?}"
        );
    }

    #[test]
    fn method_local_literal_require_collection_skips_conditional_and_deferred_calls() {
        let source = r#"
def local_before
  require "shellwords"
  "tool name".shellescape
end

def local_conditional(flag)
  require "shellwords" if flag
end

def local_block
  proc { require "shellwords" }
end

def local_rescue
  begin
    require "shellwords"
  rescue LoadError
  end
end

def local_dynamic(feature)
  require feature
end
"#;
        let parse_result = prism::parse(source.as_bytes());
        let root = parse_result.node();
        let (file_loads, method_loads) = statically_required_stdlib_feature_loads(&root, source);

        assert!(file_loads.is_empty());
        assert_eq!(
            method_loads
                .iter()
                .map(|(_, _, feature, offset)| (feature.as_str(), *offset))
                .collect::<Vec<_>>(),
            vec![("shellwords", source.find("require \"shellwords\"").unwrap())]
        );
    }

    #[test]
    fn method_local_feature_loads_are_suppressed_when_require_is_overridden() {
        let source = r#"
class FakeLoader
  def require(feature) = false

  def escape
    require "shellwords"
    "tool name".shellescape
  end
end
"#;
        let parse_result = prism::parse(source.as_bytes());
        let root = parse_result.node();
        let (_, method_loads) = statically_required_stdlib_feature_loads(&root, source);
        assert!(method_loads.is_empty());
    }

    #[test]
    fn method_local_feature_loads_are_suppressed_after_dynamic_override_or_undef() {
        let source = r#"
class DynamicLoader
  define_method(:require) { |feature| false }

  def escape
    require "shellwords"
    "tool name".shellescape
  end
end

class UndefinedLoader
  undef_method :require

  def escape
    require "shellwords"
    "tool name".shellescape
  end
end
"#;
        let parse_result = prism::parse(source.as_bytes());
        let root = parse_result.node();
        let (_, method_loads) = statically_required_stdlib_feature_loads(&root, source);
        assert!(method_loads.is_empty());
    }

    #[test]
    fn file_feature_loads_skip_overrides_and_unreachable_requires() {
        let cases = [
            (
                "object_prepend",
                r#"
module FakeRequire
  def require(feature) = false
end
Object.prepend(FakeRequire)
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "kernel_define_method",
                r#"
Kernel.define_method(:require) { |feature| false }
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "kernel_send_define_method",
                r#"
Kernel.send(:define_method, :require) { |feature| false }
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "dynamic_send_selector",
                r#"
selector = ENV["PATCH_METHOD"]
Kernel.send(selector, :require) { |feature| false }
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "eval_define_require",
                r#"
eval(%q{def require(feature); false; end})
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "eval_dynamic_code",
                r#"
script = ENV["PATCH_SCRIPT"]
eval(script)
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "aliased_kernel_define_method",
                r#"
class RequirePatcher
  target = Kernel
  target.define_method(:require) { |feature| false }
end
require "shellwords"
"tool name".shellescape
"#,
            ),
            (
                "rescued_unreachable_require",
                r#"
begin
  raise "stop"
  require "shellwords"
rescue RuntimeError
end
"tool name".shellescape
"#,
            ),
            (
                "kernel_undef_method",
                r#"
module Kernel
  undef_method :require
end
begin
  require "shellwords"
rescue NoMethodError
end
"tool name".shellescape
"#,
            ),
            (
                "kernel_undef_keyword",
                r#"
module Kernel
  undef require
end
begin
  require "shellwords"
rescue NoMethodError
end
"tool name".shellescape
"#,
            ),
            (
                "class_body_singleton_require_override",
                r#"
class ClassBodyRequire
  def self.require(feature) = false
  require "shellwords"
  "tool name".shellescape
end
"#,
            ),
            (
                "class_body_dynamic_singleton_require_override",
                r#"
class DynamicClassBodyRequire
  define_singleton_method(:require) { |feature| false }
  require "shellwords"
  "tool name".shellescape
end
"#,
            ),
        ];
        for (case_name, source) in cases {
            let parse_result = prism::parse(source.as_bytes());
            let root = parse_result.node();
            let (file_loads, _) = statically_required_stdlib_feature_loads(&root, source);
            assert!(
                file_loads.is_empty(),
                "unsafe or unreachable require was collected for {case_name}: {file_loads:?}"
            );
        }
    }

    #[test]
    fn hover_definition_lookup_does_not_change_semantic_facts() {
        let source = r#"
module Outer
  module Inner
    VALUE = 1
  end
end

ALIAS = Outer::Inner

def read = ALIAS::VALUE
"#;
        let loader =
            LazyRbsLoader::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core"));
        let analyze = |hover_snapshot_mode| {
            let options = AnalysisOptions::default();
            let (engine, _) = build_engine_with_timings(AnalysisRequest {
                source,
                rbs_registry: None,
                lazy_loader: Some(&loader),
                lazy_rbi_loader: None,
                file_path: Some("scenario.rb"),
                options: &options,
                dependency_collection: DependencyCollection::Disabled,
                hover_snapshot_mode,
                annotated_body_hover_mode: if hover_snapshot_mode.should_record() {
                    AnnotatedBodyHoverMode::Enabled
                } else {
                    AnnotatedBodyHoverMode::Disabled
                },
                external_rbs_loading: ExternalRbsLoading::OnDemand,
                resolution_depth: ResolutionDepth::Full,
                rbi_declaration_source: false,
                replay_bodies: None,
            });
            engine.into_file_analysis_snapshot().materialized_registry()
        };
        let skip = analyze(HoverSnapshotMode::Skip);
        let record = analyze(HoverSnapshotMode::Record);
        assert_eq!(
            skip.class_data_for("Object")
                .and_then(|data| data.superclass.clone()),
            record
                .class_data_for("Object")
                .and_then(|data| data.superclass.clone())
        );
    }

    #[test]
    fn timings_capture_parse_and_definition_collection() {
        let ((_registry, _deps), timings) = analyze_source_inner_with_timings(
            "class Foo; def bar; 1; end; end",
            None,
            None,
            None,
            None,
            AnalysisOptions::default(),
            DependencyCollection::Disabled,
        );

        assert!(timings.parse > Duration::ZERO);
        assert!(timings.definition_collection > Duration::ZERO);
    }

    #[test]
    fn with_deps_collects_referenced_symbols() {
        let deps = analyze_with_dependency_collection(
            r#"
class Child
  #: -> Parent
  def foo
    nil
  end
end
"#,
            DependencyCollection::Enabled,
        );

        assert!(deps.referenced_symbols.contains("Parent"));
    }

    #[test]
    fn source_local_dsl_detection_collects_concern_class_methods() {
        let registry = analyze_source(
            r#"
module Searchable
  extend ActiveSupport::Concern

  class_methods do
    def search
      "live"
    end
  end
end
"#,
        );

        assert!(
            registry
                .lookup_method_def("Searchable", "search", true)
                .is_some(),
            "source-local ActiveSupport::Concern detection should collect class_methods definitions"
        );
    }

    #[test]
    fn without_deps_skips_dependency_collection() {
        let deps = analyze_with_dependency_collection(
            r#"
class Child
  #: -> Parent
  def foo
    nil
  end
end
"#,
            DependencyCollection::Disabled,
        );

        assert!(deps.referenced_symbols.is_empty());
    }

    #[test]
    fn query_analysis_mode_records_only_required_hover_snapshots() {
        let source = r#"
class Box
  def value
    1
  end
end

box = Box.new
box.value
"#;

        let hover_analysis = analyze_file_for_query(
            source,
            None,
            None,
            None,
            Some("query.rb"),
            AnalysisOptions::default(),
            QueryAnalysisMode::HoverSnapshots,
        );
        assert!(!hover_analysis.hover_index.snapshots.is_empty());

        let facts_analysis = analyze_file_for_query(
            source,
            None,
            None,
            None,
            Some("query.rb"),
            AnalysisOptions::default(),
            QueryAnalysisMode::FileFactsOnly,
        );
        assert!(facts_analysis.hover_index.snapshots.is_empty());
        assert!(facts_analysis.registry().class_data_for("Box").is_some());
    }

    #[test]
    fn compact_case_class_dispatch_narrows_method_branch_receivers() {
        let source = r#"
class Group
  def group_name = "group"
end

class User
  def email = "user"
end

class ParticipableService
  def participant_as_hash(participant)
    case participant
    when User
      { email: participant.email }
    when Group
      { name: participant.group_name }
    end
  end
end
"#;
        let loader = playground_loader();
        let snapshot = analyze_cli_diagnostic_target_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "case_when_compact.rb",
            AnalysisOptions::default(),
            false,
        )
        .0;

        let rendered =
            crate::rbs::render::render_rbs_for_file(snapshot.registry(), "case_when_compact.rb");
        assert!(
            rendered.contains(
                "def participant_as_hash: (untyped participant) -> ({ email: \"user\" } | { name: \"group\" })?"
            ),
            "compact case analysis should infer the class-specific branch receivers:\n{rendered}"
        );
    }

    #[test]
    fn source_case_equality_preflight_detects_relevant_instance_overrides() {
        assert_eq!(
            source_case_equality_overrides(
                "module Wrapper\n  class ::Module\n    def ===(value) = true\n  end\nend"
            ),
            SourceCaseEqualityOverrides {
                base_class_dispatch: true,
                numeric_dispatch: false,
                block_given_override: false,
            }
        );
        assert_eq!(
            source_case_equality_overrides(
                "class Integer\n  def ===(value) = true\n  def ==(value) = true\nend"
            ),
            SourceCaseEqualityOverrides {
                base_class_dispatch: false,
                numeric_dispatch: true,
                block_given_override: false,
            }
        );
        assert_eq!(
            source_case_equality_overrides(
                "class Module\n  def match_any?(_value) = true\n  alias_method :===, :match_any?\nend"
            ),
            SourceCaseEqualityOverrides {
                base_class_dispatch: true,
                numeric_dispatch: false,
                block_given_override: false,
            }
        );
        assert_eq!(
            source_case_equality_overrides(
                "class Module\n  def match_any?(_value) = true\n  alias :===, :match_any?\nend"
            ),
            SourceCaseEqualityOverrides {
                base_class_dispatch: true,
                numeric_dispatch: false,
                block_given_override: false,
            }
        );
        assert_eq!(
            source_case_equality_overrides("class Widget\n  def ===(value) = true\nend"),
            SourceCaseEqualityOverrides::default()
        );
        assert_eq!(
            source_case_equality_overrides(
                "class BlockGivenOverride\n  def block_given? = true\nend"
            ),
            SourceCaseEqualityOverrides::default()
        );
    }

    #[test]
    fn compact_scan_records_block_given_override_without_equality_override() {
        let source = r#"
class Object
  def block_given? = true
end

class Sample
  def run
    yield :value if block_given?
  end
end
"#;
        let loader = playground_loader();
        let snapshot = analyze_compact_file_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "block_given_override.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;

        assert!(snapshot.registry().has_source_block_given_override());
    }

    #[test]
    fn compact_source_overrides_are_visible_across_files() {
        let override_source = r#"
class Array
  def self.new(size) = :custom
  def clear = :custom
end

class CustomDateConversion
  def to_date = :custom
end
"#;
        let target_source = r#"
class OverrideCalls
  def custom_array_new = Array.new(1)

  def clear_array_override
    values = [1]
    values.clear
    values[0]
  end

  def unresolved_to_date(value) = value.to_date
end
"#;
        let loader = playground_loader();
        let override_snapshot = analyze_compact_file_snapshot_timed(
            override_source,
            None,
            &loader,
            None,
            "source_overrides.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;
        let target_snapshot = analyze_cli_diagnostic_target_snapshot_timed(
            target_source,
            Some(override_snapshot.registry()),
            &loader,
            None,
            "override_calls.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;
        let rendered = crate::rbs::render::render_rbs_for_file(
            target_snapshot.registry(),
            "override_calls.rb",
        );

        assert!(
            rendered.contains("def custom_array_new: -> :custom"),
            "{rendered}"
        );
        assert!(
            rendered.contains("def clear_array_override: -> 1"),
            "{rendered}"
        );
        assert!(
            rendered.contains("def unresolved_to_date: (untyped value) -> untyped"),
            "{rendered}"
        );
    }

    #[test]
    fn compact_case_class_dispatch_does_not_seed_through_later_base_equality_overrides() {
        for override_source in [
            "module Module\n  def ===(_value) = true\nend",
            "class Class\n  def ===(_value) = true\nend",
        ] {
            let source = format!(
                r#"
class User
  def email = "user"
end

class Service
  def participant_email(value)
    case value
    when User
      value.email
    else
      :other
    end
  end
end

{override_source}
"#
            );
            let loader = playground_loader();
            let snapshot = analyze_cli_diagnostic_target_snapshot_timed(
                &source,
                None,
                &loader,
                None,
                "case_when_override.rb",
                AnalysisOptions::default(),
                false,
            )
            .0;

            let rendered = crate::rbs::render::render_rbs_for_file(
                snapshot.registry(),
                "case_when_override.rb",
            );
            assert!(
                rendered.contains("def participant_email: (untyped value) -> untyped\n"),
                "a later base equality override must keep the branch receiver unknown:\n{rendered}"
            );
        }
    }

    #[test]
    fn compact_case_class_dispatch_sees_base_equality_overrides_from_external_registry() {
        let override_source = "class Module\n  def ===(_value) = true\nend";
        let target_source = r#"
class User
  def email = "user"
end

class Service
  def participant_email(value)
    case value
    when User
      value.email
    else
      :other
    end
  end
end
"#;
        let loader = playground_loader();
        let mut external_registry = TypeRegistry::new();
        assert!(loader.merge_class_into("Module", &mut external_registry));
        assert!(
            external_registry
                .get_methods("Module")
                .iter()
                .any(|method| method.name.as_str() == "===" && method.origin.is_rbs_file_source()),
            "the fixture must preload the standard RBS Module#==="
        );
        let override_snapshot = analyze_definitions_only_snapshot_timed(
            override_source,
            Some(&external_registry),
            &loader,
            None,
            "case_when_external_override.rb",
            AnalysisOptions::default(),
        )
        .0;
        let mut builder = crate::workspace_state::BatchProjectionBuilder::new(external_registry);
        builder.apply_chunk([(
            "case_when_external_override.rb".to_owned(),
            override_snapshot,
        )]);
        let external_registry = builder.finish(None, None);
        assert!(external_registry.has_source_base_case_equality_override());
        assert!(
            external_registry
                .get_methods("Module")
                .iter()
                .any(|method| method.name.as_str() == "===" && method.origin.is_rbs_file_source()),
            "the RBS Module#=== slot should remain after snapshot merge"
        );
        assert!(
            !external_registry
                .get_methods("Module")
                .iter()
                .any(|method| method.name.as_str() == "===" && !method.origin.is_rbs_file_source()),
            "the source override should be hidden by the same-owner RBS slot"
        );

        // The CLI scans candidate sources and records their metadata on the base registry
        // before it starts the regular compact target pass.
        let mut preflight_registry = TypeRegistry::new();
        assert!(loader.merge_class_into("Module", &mut preflight_registry));
        let mut preflight_overrides = SourceCaseEqualityOverrides::default();
        for source in [override_source, target_source] {
            let scanned = source_case_equality_overrides(source);
            preflight_overrides.base_class_dispatch |= scanned.base_class_dispatch;
            preflight_overrides.numeric_dispatch |= scanned.numeric_dispatch;
        }
        preflight_registry.record_source_case_equality_overrides(
            preflight_overrides.base_class_dispatch,
            preflight_overrides.numeric_dispatch,
            preflight_overrides.block_given_override,
        );
        assert!(preflight_registry.has_source_base_case_equality_override());

        let preflight_snapshot = analyze_compact_file_snapshot_timed(
            target_source,
            Some(&preflight_registry),
            &loader,
            None,
            "case_when_target.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;
        let builder_snapshot = analyze_compact_file_snapshot_timed(
            target_source,
            Some(&external_registry),
            &loader,
            None,
            "case_when_target.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;

        let preflight_rendered = crate::rbs::render::render_rbs_for_file(
            preflight_snapshot.registry(),
            "case_when_target.rb",
        );
        let builder_rendered = crate::rbs::render::render_rbs_for_file(
            builder_snapshot.registry(),
            "case_when_target.rb",
        );
        assert!(
            preflight_rendered.contains("def participant_email: (untyped value) -> untyped\n"),
            "CLI source preflight must prevent class narrowing:\n{preflight_rendered}"
        );
        assert_eq!(builder_rendered, preflight_rendered);
    }

    #[test]
    fn compact_numeric_case_cache_sees_hidden_external_equality_override() {
        let override_source = "class Integer\n  def ==(_value) = true\nend";
        let loader = playground_loader();
        let mut external_registry = TypeRegistry::new();
        assert!(loader.merge_class_into("Integer", &mut external_registry));
        assert!(
            external_registry
                .get_methods("Integer")
                .iter()
                .any(|method| method.name.as_str() == "==" && method.origin.is_rbs_file_source()),
            "the fixture must preload the standard RBS Integer#== slot"
        );

        let override_snapshot = analyze_definitions_only_snapshot_timed(
            override_source,
            Some(&external_registry),
            &loader,
            None,
            "case_when_integer_override.rb",
            AnalysisOptions::default(),
        )
        .0;
        let mut builder = crate::workspace_state::BatchProjectionBuilder::new(external_registry);
        builder.apply_chunk([(
            "case_when_integer_override.rb".to_owned(),
            override_snapshot,
        )]);
        let external_registry = builder.finish(None, None);

        assert!(external_registry.has_source_numeric_case_equality_override());
        assert!(
            external_registry
                .get_methods("Integer")
                .iter()
                .any(|method| method.name.as_str() == "==" && method.origin.is_rbs_file_source()),
            "the standard RBS Integer#== slot should remain after snapshot merge"
        );
        assert!(
            !external_registry
                .get_methods("Integer")
                .iter()
                .any(|method| method.name.as_str() == "==" && !method.origin.is_rbs_file_source()),
            "the source Integer#== override should be hidden by the same-owner RBS slot"
        );
    }

    #[test]
    fn compact_scan_preserves_receiver_block_inference() {
        let source = r#"
class Sample
  def foo = [1, 2]

  def bar
    foo.map { |item| item }
  end
end

class DeferredCollectionReceiver
  def indexed_headers(default = nil)
    headers.map { |header| [header, 0] }
  end

  def headers
    ["id".to_s]
  end
end
"#;
        let loader = playground_loader();
        let snapshot = analyze_compact_file_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "sample.rb",
            AnalysisOptions::default(),
            false,
        )
        .0;

        assert_eq!(
            snapshot
                .registry()
                .lookup_method_return_type("Sample", "bar"),
            Some(Type::Array(Some(Box::new(Type::Union(vec![
                Type::LiteralInteger(1),
                Type::LiteralInteger(2),
            ]))))),
            "compact scans must keep the existing receiver block resolution"
        );

        assert_eq!(
            snapshot
                .registry()
                .lookup_method_return_type("DeferredCollectionReceiver", "indexed_headers"),
            Some(Type::Array(Some(Box::new(Type::Tuple(vec![
                Type::String,
                Type::LiteralInteger(0),
            ]))))),
            "compact scans must replay a block body after its source receiver resolves"
        );
    }

    #[test]
    fn compact_scan_preloads_receiver_types_from_stored_lambda_callsites() {
        let source = r#"
class DirectoryBody < Struct.new(:files)
  def each
    files.call("entry")
  end
end

class CompactDirectory
  def filesize_format(size)
    size.to_f
  end

  def stat(path)
    File.stat(path)
  rescue
    nil
  end

  def list_directory(path)
    DirectoryBody.new(->(basename) do
      stat_path = File.join(path, basename)
      entry_stat = stat(stat_path)
      next unless entry_stat
      filesize_format(entry_stat.size)
    end)
  end
end
"#;
        let loader = playground_loader();
        let snapshot = analyze_compact_file_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "directory.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;

        let mut registry = TypeRegistry::new();
        snapshot.apply_to_registry(&mut registry);
        registry.apply_cli_resolution();
        let signature = registry
            .lookup_method_sig_exact("CompactDirectory", "filesize_format", false)
            .expect("filesize formatter signature");

        assert_eq!(signature.params[0].param_type.to_string(), "Integer");
    }

    #[test]
    fn file_facts_only_keeps_class_variable_only_classes() {
        let source = r#"
class Source
  @@value = "stored"
end
"#;

        let facts_analysis = analyze_file_for_query(
            source,
            None,
            None,
            None,
            Some("query.rb"),
            AnalysisOptions::default(),
            QueryAnalysisMode::FileFactsOnly,
        );

        assert_eq!(
            facts_analysis
                .registry()
                .lookup_class_variable_type("Source", "@@value"),
            Some(Type::LiteralString("stored".to_string()))
        );
    }

    #[test]
    fn nested_namespaces_follow_the_declaration_nesting() {
        let source = concat!(
            "module Core\n",
            "  class Ctx\n",
            "    class << self\n",
            "      class Hidden; end\n",
            "    end\n",
            "    def build = 1\n",
            "  end\n",
            "  module Deep::Inner; end\n",
            "  class ::Top::Abs; end\n",
            "end\n",
            "class Plain; end\n",
        );
        assert_eq!(
            super::source_nested_namespaces(source),
            ["Core::Ctx", "Core::Deep::Inner", "Top::Abs"]
        );
        assert!(super::source_nested_namespaces("class Plain < Base\nend\n").is_empty());
        let closed = concat!(
            "module Bundler; end\n",
            "if defined?(X)\n",
            "  module Gem\n",
            "  end\n",
            "end\n",
            "module Outer\n",
            "  class A\n",
            "  end\n",
            "  if cond\n",
            "    class B; end\n",
            "  end\n",
            "  CODE = <<~'End'\n",
            "    module Kernel\n",
            "    end\n",
            "  End\n",
            "  # s.description = <<-EOF\n",
            "  class C < Err; end\n",
            "end\n",
        );
        assert_eq!(
            super::source_nested_namespaces(closed),
            ["Outer::A", "Outer::B", "Outer::C"]
        );
        let same_indent = concat!(
            "module Tw
",
            "  class Account
",
            "  class Call
",
            "    class Inst
",
            "    end
",
            "  end
",
            "  end
",
            "  class Next
",
            "  end
",
            "end
",
        );
        assert_eq!(
            super::source_nested_namespaces(same_indent),
            [
                "Tw::Account",
                "Tw::Account::Call",
                "Tw::Account::Call::Inst",
                "Tw::Next"
            ]
        );
    }

    fn resolved_accessor_overrides(sources: &[&str]) -> Vec<String> {
        let mut overrides = super::AccessorOverrides::default();
        for source in sources {
            overrides.extend(super::AccessorOverrides::of(source));
        }
        overrides
            .names
            .into_iter()
            .flat_map(|(class, names)| names.into_iter().map(move |name| format!("{class}#{name}")))
            .collect()
    }

    #[test]
    fn accessor_overrides_reads_defining_calls_but_not_defs() {
        let source = r#"
class User < ApplicationRecord
  validates :email, presence: true
  before_save :normalize_name
  scope :named, ->(name) { where(name: name) }
  serialize :settings, type: Hash
  enum status: { active: 0 }
  attr_accessor :token,
                "remember"
  has_many :posts

  def nickname = name
  def avatar=(value); end
  private def secret
    where("email = ?", email)
  end

  def self.build(email)
    new(email: email)
  end

  scope :recent, lambda {
    order(:created_at)
  }
  scope :hanging, lambda { |name|
                    where(name: name)
                  }
  serialize :after_hanging
  safe_attributes(
    'name',
    'title')
  serialize :after_arguments
  alias enabled after_arguments
  alias_method :disabled, :after_arguments
  alias_attribute :login, :email
  store_accessor :preferences, :theme
  def enabled? = true
end
"#;
        assert_eq!(
            resolved_accessor_overrides(&[source]),
            [
                "User#settings",
                "User#status",
                "User#token",
                "User#remember",
                "User#posts",
                "User#after_hanging",
                "User#after_arguments",
                "User#login",
                "User#theme",
            ]
        );
    }

    #[test]
    fn accessor_overrides_name_the_methods_a_delegate_defines() {
        let source = r#"
class Namespace < ApplicationRecord
  delegate :name, :path, to: :owner, allow_nil: true, prefix: true
  delegate :title, to: :route, prefix: :main
  delegate :email, to: :user, prefix: false
  delegate :plan,
           :limit,
           to: :settings,
           prefix: "billing"
  delegate :color, to: :theme
  delegate :size, to: :@box, prefix: true
  delegate :kind, to: :owner, prefix: method_prefix
  delegate(:state,
    :prefix => :ci, to: :pipeline)
  delegate :stage, :prefix => :ci, :to => :pipeline
  serialize :settings
end
"#;
        assert_eq!(
            resolved_accessor_overrides(&[source]),
            [
                "Namespace#owner_name",
                "Namespace#owner_path",
                "Namespace#main_title",
                "Namespace#email",
                "Namespace#billing_plan",
                "Namespace#billing_limit",
                "Namespace#color",
                "Namespace#ci_state",
                "Namespace#ci_stage",
                "Namespace#settings",
            ]
        );
    }

    #[test]
    fn accessor_overrides_counts_an_unknown_macro_only_when_its_file_defines_methods_with_it() {
        let macros = r#"
class TranslatedRecord < ApplicationRecord
  def self.translates(*names)
    names.each { |name| define_method(name) { read_translation(name) } }
  end

  def self.safe_attributes(*names)
    @safe_attributes ||= []
    @safe_attributes << names
  end
end
"#;
        let model = r#"
class Article < TranslatedRecord
  safe_attributes "title", "body"
  translates :title,
             :summary
end
"#;
        assert!(resolved_accessor_overrides(&[model]).is_empty());
        assert!(resolved_accessor_overrides(&[model, macros]).is_empty());
        let one_file = format!("{macros}{model}");
        assert_eq!(
            resolved_accessor_overrides(&[&one_file]),
            ["Article#title", "Article#summary"]
        );
    }

    #[test]
    fn source_literal_hash_methods_reads_class_methods_returning_a_hash() {
        let source = concat!(
            "module Enums\n",
            "  module Ci\n",
            "    def self.sources\n",
            "      { push: 1, \"web\" => 2 }\n",
            "    end\n",
            "    def self.computed = sources.except(:push)\n",
            "    def self.with_arg(x) = { a: x }\n",
            "    def instance_hash = { b: 1 }\n",
            "  end\n",
            "end\n",
        );
        assert_eq!(
            super::source_literal_hash_methods(source),
            [(
                "Enums::Ci.sources".to_string(),
                vec!["push".to_string(), "web".to_string()]
            )]
        );
        assert!(super::source_literal_hash_methods("def self.x = 1\n").is_empty());
    }

    #[test]
    fn definitions_only_merges_skeleton_without_call_sites() {
        let source = r#"
FOO = 1

module M
  def helper = 1
end

class Base
  def shared = 2
end

class A < Base
  include M
  attr_accessor :x, :y

  def call
    B.new.hello
  end
end
"#;
        let loader = playground_loader();
        let (snapshot, _timings) = analyze_definitions_only_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "context.rb",
            AnalysisOptions::default(),
        );

        // The definition skeleton is still kept.
        assert!(
            snapshot
                .registry()
                .lookup_method_def("A", "x", false)
                .is_some(),
            "attr_accessor should define the reader"
        );
        assert!(
            snapshot
                .registry()
                .lookup_method_def("A", "y=", false)
                .is_some(),
            "attr_accessor should define the writer"
        );
        let a = snapshot.registry().class_data_for("A").expect("A defined");
        assert_eq!(a.superclass.as_deref(), Some("Base"), "superclass recorded");
        assert!(
            a.mixins.iter().any(|m| m.module_name.as_ref() == "M"),
            "mixin recorded"
        );
        assert!(
            snapshot
                .registry()
                .class_data_for("Base")
                .and_then(|d| d.methods.iter().find(|m| m.name == "shared"))
                .is_some(),
            "cross-class method definition recorded"
        );
        assert!(
            snapshot
                .registry()
                .lookup_constant_type("Object", "FOO")
                .is_some(),
            "constant recorded"
        );

        // Call-site data is not carried over (this is a skeleton scan for contexts that don't emit diagnostics).
        assert!(
            snapshot.method_body_summary.is_empty(),
            "definitions-only must not carry method-body call sites"
        );
    }

    #[test]
    fn diagnostic_replay_split_keeps_sites_without_cloning_facts() {
        let source = r#"
class A
  def call(x)
    x.to_s
  end
end
"#;
        let loader = playground_loader();
        let mut snapshot = analyze_cli_diagnostic_target_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "target.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;
        assert!(
            snapshot.registry().class_count() > 0,
            "target scan should keep current-pass facts"
        );
        assert!(
            !snapshot.hover_index.arg_check_sites.is_empty()
                || !snapshot.hover_index.snapshots.is_empty(),
            "target scan should record diagnostic sites"
        );

        let replay = snapshot.split_diagnostic_replay();
        assert_eq!(
            replay.registry().class_count(),
            0,
            "replay must not retain a registry clone"
        );
        assert!(
            !replay.hover_index.arg_check_sites.is_empty()
                || !replay.hover_index.snapshots.is_empty(),
            "replay keeps recorded sites"
        );
        assert!(
            snapshot.registry().class_count() > 0,
            "merge snapshot keeps file facts"
        );
        assert!(
            snapshot.hover_index.arg_check_sites.is_empty()
                && snapshot.hover_index.snapshots.is_empty(),
            "sites move to the replay, not a second copy"
        );
    }

    #[test]
    fn subclass_method_resolution_template_method() {
        let source = r#"
class Base
  def run
    name
  end
end

class Child < Base
  def name
    "world"
  end
end
"#;
        let registry = analyze_source_impl(source, None, None, None, None);
        let base_run = registry
            .class_data_for("Base")
            .and_then(|d| d.methods.iter().find(|m| m.name == "run"))
            .map(|m| m.raw_return_type.clone());
        assert_eq!(
            base_run,
            Some(Type::LiteralString("world".to_string())),
            "Base.run raw_return_type should be resolved via subclass"
        );
    }

    #[test]
    fn compact_cli_resolution_keeps_module_function_singleton_precision() {
        let source = concat!(
            "# frozen_string_literal: true\n",
            "\n",
            "module Authn\n",
            "  module ScopedUserExtractor\n",
            "    SCOPED_USER_REGEX = /\\Auser:(\\d+)\\z/\n",
            "\n",
            "    module_function\n",
            "\n",
            "    def extract_user_id_from_scopes(scopes)\n",
            "      matches = scopes.grep(SCOPED_USER_REGEX)\n",
            "      return unless matches.length == 1\n",
            "\n",
            "      Integer(matches[0])\n",
            "    end\n",
            "  end\n",
            "end\n",
        );
        let loader =
            LazyRbsLoader::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core"));
        let compact = analyze_compact_file_snapshot_timed(
            source,
            None,
            &loader,
            None,
            "authn/scoped_user_extractor.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;

        let mut registry = TypeRegistry::new();
        compact.apply_to_registry(&mut registry);
        registry.apply_cli_resolution();

        let instance = registry
            .lookup_method_sig_exact(
                "Authn::ScopedUserExtractor",
                "extract_user_id_from_scopes",
                false,
            )
            .expect("instance module_function helper");
        let singleton = registry
            .lookup_method_sig_exact(
                "Authn::ScopedUserExtractor",
                "extract_user_id_from_scopes",
                true,
            )
            .expect("singleton module_function helper");

        assert_eq!(instance.return_type.to_string(), "Integer?");
        assert_eq!(singleton.return_type.to_string(), "Integer?");
    }

    #[test]
    fn compact_cli_resolution_propagates_explicit_receiver_calls_to_direct_static_helpers() {
        let loader =
            LazyRbsLoader::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core"));
        let builder_source = concat!(
            "module PayloadBuilder\n",
            "  extend self\n",
            "\n",
            "  def build(alert)\n",
            "    attrs(alert)\n",
            "  end\n",
            "\n",
            "  def attrs(alert)\n",
            "    { title: alert.title, count: alert.count }\n",
            "  end\n",
            "end\n",
        );
        let consumer_source = concat!(
            "class Alert\n",
            "  def title\n",
            "    \"critical\"\n",
            "  end\n",
            "\n",
            "  def count\n",
            "    1\n",
            "  end\n",
            "\n",
            "  def payload\n",
            "    PayloadBuilder.build(self)\n",
            "  end\n",
            "end\n",
        );
        let builder = analyze_compact_file_snapshot_timed(
            builder_source,
            None,
            &loader,
            None,
            "lib/payload_builder.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;
        let consumer = analyze_compact_file_snapshot_timed(
            consumer_source,
            None,
            &loader,
            None,
            "app/models/alert.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;

        let mut registry = TypeRegistry::new();
        builder.apply_to_registry(&mut registry);
        consumer.apply_to_registry(&mut registry);
        let payload_builder_sites = registry.get_call_sites("PayloadBuilder");
        assert!(
            payload_builder_sites
                .iter()
                .any(|site| site.method_name.as_ref() == "build" && site.method_is_singleton),
            "expected singleton call site on PayloadBuilder, got {payload_builder_sites:#?}"
        );
        assert_eq!(
            registry.resolve_method_call_owners("PayloadBuilder", "build", true),
            vec![("PayloadBuilder".to_string(), false)],
            "extend self owner resolution should map singleton call to instance method"
        );

        registry.apply_cli_resolution();
        let propagated_sites = registry.get_call_sites("PayloadBuilder");
        assert!(
            propagated_sites
                .iter()
                .any(|site| site.method_name.as_ref() == "build" && !site.method_is_singleton),
            "expected propagated instance call site after CLI resolution, got {propagated_sites:#?}"
        );
        let propagated_build_site = propagated_sites
            .iter()
            .find(|site| site.method_name.as_ref() == "build" && !site.method_is_singleton)
            .expect("propagated build site");
        assert_eq!(
            propagated_build_site.arg_types[0].to_string(),
            "Alert",
            "expected propagated build arg type to stay concrete"
        );

        let build = registry
            .lookup_method_sig_exact("PayloadBuilder", "build", false)
            .expect("builder signature");
        let attrs = registry
            .lookup_method_sig_exact("PayloadBuilder", "attrs", false)
            .expect("attrs signature");
        let payload = registry
            .lookup_method_sig_exact("Alert", "payload", false)
            .expect("payload signature");

        assert_eq!(build.params[0].param_type.to_string(), "Alert");
        assert_eq!(attrs.params[0].param_type.to_string(), "Alert");
        assert_eq!(
            build.return_type.to_string(),
            "{ title: \"critical\", count: 1 }"
        );
        assert_eq!(
            attrs.return_type.to_string(),
            "{ title: \"critical\", count: 1 }"
        );
        assert_eq!(
            payload.return_type.to_string(),
            "{ title: \"critical\", count: 1 }"
        );
    }

    #[test]
    fn compact_cli_resolution_resolves_cross_file_struct_prop_scoped_ref() {
        // Regression test: prop type args prefer lexical scope (nested over decoy), resolved by the post-merge finalize write-back.
        let loader = playground_loader();
        let decl_source = concat!(
            "class Foo\n",
            "end\n",
            "\n",
            "module A\n",
            "  class B < T::Struct\n",
            "    prop :foo, Foo\n",
            "  end\n",
            "end\n",
        );
        let nested_source = concat!(
            "module A\n",
            "  class B < T::Struct\n",
            "    class Foo < T::Struct\n",
            "      prop :x, Integer\n",
            "    end\n",
            "  end\n",
            "end\n",
        );
        let decl = analyze_compact_file_snapshot_timed(
            decl_source,
            None,
            &loader,
            None,
            "app/models/b.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;
        let nested = analyze_compact_file_snapshot_timed(
            nested_source,
            None,
            &loader,
            None,
            "app/models/b/foo.rb",
            AnalysisOptions::default(),
            true,
        )
        .0;

        let mut registry = TypeRegistry::new();
        decl.apply_to_registry(&mut registry);
        nested.apply_to_registry(&mut registry);
        registry.apply_cli_resolution();

        let reader = registry
            .lookup_method_sig_exact("A::B", "foo", false)
            .expect("prop reader");
        let writer = registry
            .lookup_method_sig_exact("A::B", "foo=", false)
            .expect("prop writer");
        assert_eq!(
            reader.return_type.to_string(),
            "A::B::Foo",
            "reader must resolve to lexically-scoped nested Foo, not top-level Foo"
        );
        assert_eq!(
            writer.return_type.to_string(),
            "A::B::Foo",
            "writer return type must resolve to nested Foo"
        );
        assert_eq!(
            writer.params[0].param_type.to_string(),
            "A::B::Foo",
            "writer param type must resolve to nested Foo"
        );
    }

    fn playground_loader() -> LazyRbsLoader {
        LazyRbsLoader::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core"))
    }

    #[test]
    fn syntax_error_suppressor_flags_only_value_corrupting_method() {
        // `def b = "#{a}` is an unterminated string (value-corrupting); `a` is fine.
        let source = "class A\n  def a = 1\n\n  def b = \"#{a}\nend\n";
        let suppressor = SyntaxErrorSuppressor::new(source, &[2, 4]);
        assert!(suppressor.is_active());
        assert!(!suppressor.suppresses_def_line(2), "a must stay visible");
        assert!(suppressor.suppresses_def_line(4), "b must be suppressed");
        // A diagnostic on b's line is suppressed; one on a's line is not.
        assert!(suppressor.suppresses_line(4));
        assert!(!suppressor.suppresses_line(2));
    }

    #[test]
    fn syntax_error_suppressor_ignores_incremental_end_errors() {
        // Mid-typing: unclosed `def`/`class` should NOT suppress (no garbage).
        let source = "class Sample\n  def foo(x)\n";
        let suppressor = SyntaxErrorSuppressor::new(source, &[2]);
        assert!(!suppressor.is_active());
        assert!(!suppressor.suppresses_def_line(2));
    }

    #[test]
    fn diagnostic_comments_suppress_only_their_line() {
        let source = concat!(
            "Widget.new.missing # tyda: ignore[missing_method]\n",
            "Widget.new.foo(1) # tyda: ignore[missing_method, argument_type_mismatch]\n",
            "Widget.new.foo(1) # tyda: ignore\n",
            "# tyda: ignore[missing_method]\n",
            "Widget.new.missing\n",
            "message = \"# tyda: ignore[missing_method]\"\n",
        );
        let suppressor = SyntaxErrorSuppressor::new(source, &[]);

        assert!(suppressor.suppresses_diagnostic(1, "missing_method"));
        assert!(suppressor.suppresses_diagnostic(1, "tyda.missingMethod"));
        assert!(!suppressor.suppresses_diagnostic(1, "argument_type_mismatch"));
        assert!(suppressor.suppresses_diagnostic(2, "missing_method"));
        assert!(suppressor.suppresses_diagnostic(2, "tyda.argumentTypeMismatch"));
        assert!(suppressor.suppresses_diagnostic(3, "missing_method"));
        assert!(suppressor.suppresses_diagnostic(3, "argument_type_mismatch"));
        assert!(!suppressor.suppresses_diagnostic(4, "missing_method"));
        assert!(!suppressor.suppresses_diagnostic(5, "missing_method"));
        assert!(!suppressor.suppresses_diagnostic(6, "missing_method"));
    }

    #[test]
    fn playground_hover_for_method_call_is_not_double_prefixed() {
        let loader = playground_loader();
        let source = "class A\n  def a = rand(1) < 0.5 ? :a : \"2\"\n\n  def b\n    return 10 if a == :a\n    a\n  end\nend\n";
        let res = playground_analyze(source, "", &loader, "probe.rb");
        let call_hover = res
            .hovers
            .iter()
            .find(|h| h.name == "a" && h.line == 5)
            .expect("hover on the `a` call in the condition");
        // Mirrors the LSP/editor body exactly: no `a: a:` double prefix.
        assert_eq!(call_hover.display, "[Tyda] -> \"2\" | :a");
    }

    #[test]
    fn playground_hover_covers_variable_write_targets() {
        let loader = playground_loader();
        let source = concat!(
            "class Counter\n",
            "  @@count = 0\n",
            "  def run(items)\n",
            "    total = 0\n",
            "    items.each do |i|\n",
            "      total += i.size\n",
            "    end\n",
            "    total ||= 1\n",
            "    total &&= total + 1\n",
            "    @sum = 0\n",
            "    @sum += 1\n",
            "    @sum ||= 2\n",
            "    $last = 0\n",
            "    $last += 1\n",
            "    @@count += 1\n",
            "    [(total += 1), (@sum &&= 3), ($last ||= 4)]\n",
            "  end\n",
            "end\n",
            "Counter.new.run([\"a\"])\n",
        );
        let res = playground_analyze(source, "", &loader, "probe.rb");
        let hover = |name: &str, line: u32, column: u32| {
            res.hovers
                .iter()
                .find(|h| h.name == name && h.line == line && h.column == column)
                .map(|h| h.display.as_str())
                .unwrap_or_else(|| panic!("no hover for {name} at {line}:{column}"))
        };

        assert_eq!(hover("total", 6, 6), "[Tyda] Integer");
        assert_eq!(hover("total", 8, 4), "[Tyda] Integer");
        assert_eq!(hover("total", 9, 4), "[Tyda] Integer");
        assert_eq!(hover("@sum", 11, 4), "[Tyda] Integer");
        assert_eq!(hover("@sum", 12, 4), "[Tyda] Integer");
        assert_eq!(hover("$last", 13, 4), "[Tyda] 0");
        assert_eq!(hover("$last", 14, 4), "[Tyda] Integer");
        hover("@@count", 2, 2);
        hover("@@count", 15, 4);
        assert_eq!(hover("total", 16, 6), "[Tyda] Integer");
        assert_eq!(hover("@sum", 16, 20), "[Tyda] 3");
        assert_eq!(hover("$last", 16, 34), "[Tyda] Integer");
    }

    #[test]
    fn rails_tag_hover_snapshot_uses_call_arguments() {
        let loader = playground_loader();
        let source = concat!(
            "module TagsHelper\n",
            "  def with_arguments\n",
            "    tag(\"p\", \"content\")\n",
            "  end\n",
            "\n",
            "  def without_arguments\n",
            "    tag\n",
            "  end\n",
            "end\n",
        );
        let options = AnalysisOptions {
            rails_mode: true,
            dsl_activation: DslActivation::with_rails_mode(true),
            ..AnalysisOptions::default()
        };
        let (snapshot, _, _) = analyze_source_for_display(
            source,
            None,
            Some(&loader),
            None,
            Some("tags_helper.rb"),
            options,
        );
        let result = playground_result_from_snapshot(
            source,
            None,
            &loader,
            "tags_helper.rb",
            &snapshot,
            false,
            false,
        );
        let tag_hovers: Vec<_> = result
            .hovers
            .iter()
            .filter(|hover| hover.name == "tag")
            .collect();

        assert_eq!(tag_hovers.len(), 2, "{:?}", result.hovers);
        assert_eq!(tag_hovers[0].display, "[Tyda] String");
        assert_eq!(
            tag_hovers[1].display,
            "[Tyda] ActionView::Helpers::TagHelper::TagBuilder"
        );
    }

    #[test]
    fn rails_extensions_and_tag_builder_do_not_hide_unknown_methods() {
        let loader = playground_loader();
        let source = concat!(
            "module Helpers\n",
            "  def tags = tag.strong(\"bold\")\n",
            "  def extensions = [\"title\".truncate(4), \"Rails\".ends_with?(\"ils\"), 2.megabytes]\n",
            "  def unknown = \"value\".not_a_method\n",
            "end\n",
        );
        let options = AnalysisOptions {
            rails_mode: true,
            dsl_activation: DslActivation::with_rails_mode(true),
            ..AnalysisOptions::default()
        };
        let (snapshot, _, _) = analyze_source_for_display(
            source,
            None,
            Some(&loader),
            None,
            Some("helpers.rb"),
            options,
        );
        let result = playground_result_from_snapshot(
            source,
            None,
            &loader,
            "helpers.rb",
            &snapshot,
            false,
            false,
        );
        let missing_methods: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .collect();

        assert_eq!(missing_methods.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(missing_methods[0].line, 4);
    }

    #[test]
    fn respond_to_guards_narrow_if_and_modifier_if_diagnostic_snapshots() {
        let loader = playground_loader();
        let source = concat!(
            "def stringify_with_modifier(value)\n",
            "  value = value.to_str if value.respond_to?(:to_str)\n",
            "  value\n",
            "end\n",
            "\n",
            "def stringify_with_if(value)\n",
            "  if value.respond_to?(:to_str)\n",
            "    value = value.to_str\n",
            "  end\n",
            "  value\n",
            "end\n",
            "\n",
            "#: (untyped value) -> untyped\n",
            "def stringify_unknown(value)\n",
            "  value = value.to_str if value.respond_to?(:to_str)\n",
            "  value\n",
            "end\n",
            "\n",
            "class CustomRespondTo\n",
            "  def respond_to?(name, include_private = false) = name == :to_str\n",
            "  def method_missing(name, *args) = \"dynamic\"\n",
            "end\n",
            "\n",
            "class CustomRespondToMissing\n",
            "  def respond_to_missing?(name, include_private = false) = name == :to_str\n",
            "  def method_missing(name, *args) = \"dynamic\"\n",
            "end\n",
            "\n",
            "stringify_with_modifier(nil)\n",
            "stringify_with_modifier(\"name\")\n",
            "stringify_with_if(nil)\n",
            "stringify_with_if(\"name\")\n",
            "stringify_with_modifier(CustomRespondTo.new)\n",
            "stringify_with_modifier(CustomRespondToMissing.new)\n",
            "stringify_unknown(Object.new)\n",
        );
        let result = playground_analyze(source, "", &loader, "respond_to_guard.rb");
        let missing_methods: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .collect();

        assert!(missing_methods.is_empty(), "{:?}", result.diagnostics);
    }

    #[test]
    fn respond_to_guard_keeps_custom_responder_types_unknown() {
        let loader = playground_loader();
        let source = concat!(
            "class CustomRespondTo\n",
            "  def respond_to?(name, include_private = false) = name == :upcase\n",
            "end\n",
            "\n",
            "class CustomRespondToMissing\n",
            "  def respond_to_missing?(name, include_private = false) = name == :upcase\n",
            "end\n",
            "\n",
            "def guarded_upcase(value)\n",
            "  value.upcase if value.respond_to?(:upcase)\n",
            "end\n",
            "\n",
            "guarded_upcase(nil)\n",
            "guarded_upcase(\"name\")\n",
            "guarded_upcase(CustomRespondTo.new)\n",
            "guarded_upcase(CustomRespondToMissing.new)\n",
        );
        let result = playground_analyze(source, "", &loader, "respond_to_custom_guard.rb");
        let missing_methods: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();

        assert!(
            missing_methods.contains(&"CustomRespondTo#upcase"),
            "{missing_methods:?}"
        );
        assert!(
            missing_methods.contains(&"CustomRespondToMissing#upcase"),
            "{missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&"NilClass#upcase"),
            "{missing_methods:?}"
        );
    }

    #[test]
    fn respond_to_guard_is_cleared_after_local_reassignment() {
        let loader = playground_loader();
        let source = concat!(
            "class NoStringConversion; end\n",
            "\n",
            "def stringify_after_reassignment(value)\n",
            "  if value.respond_to?(:to_str)\n",
            "    value = NoStringConversion.new\n",
            "    value.to_str\n",
            "  end\n",
            "end\n",
            "\n",
            "stringify_after_reassignment(nil)\n",
            "stringify_after_reassignment(\"name\")\n",
        );
        let result = playground_analyze(source, "", &loader, "respond_to_reassignment.rb");

        assert!(
            result.diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "missing_method"
                    && diagnostic.unresolved_method == "NoStringConversion#to_str"
            }),
            "{:?}",
            result.diagnostics
        );
    }

    #[test]
    fn nested_rescue_keeps_pathname_read_string_return() {
        let loader = playground_loader();
        let source = concat!(
            "module Rails\n",
            "  def self.root = Pathname.new(\".\")\n",
            "end\n",
            "\n",
            "class AppRevision\n",
            "  def self.version\n",
            "    @version ||= revision_or_fallback\n",
            "  end\n",
            "\n",
            "  def self.revision_or_fallback\n",
            "    begin\n",
            "      revision_file.read\n",
            "    rescue Errno::ENOENT\n",
            "      begin\n",
            "        git_revision\n",
            "      rescue Errno::ENOENT\n",
            "        \"UNKNOWN\"\n",
            "      end\n",
            "    end.strip\n",
            "  end\n",
            "\n",
            "  def self.revision_file = Rails.root.join(\"REVISION\")\n",
            "  def self.git_revision = `git rev-parse HEAD`\n",
            "end\n",
        );
        let rbs = concat!("module Rails\n", "  def self.root: -> Pathname\n", "end\n",);
        let mut rbs_registry = TypeRegistry::new();
        crate::rbs::import::load_rbs_string(rbs, &mut rbs_registry);
        let (snapshot, _) = analyze_compact_file_snapshot_timed(
            source,
            Some(&rbs_registry),
            &loader,
            None,
            "app_revision.rb",
            AnalysisOptions::default(),
            true,
        );
        let mut builder = crate::workspace_state::BatchProjectionBuilder::new(rbs_registry);
        builder.apply_chunk([("app_revision.rb".to_owned(), snapshot)]);
        let registry = builder.finish(Some(&loader), None);
        let rendered = crate::rbs::render::render_rbs_for_file(&registry, "app_revision.rb");

        let has_line = |line: &str| rendered.lines().any(|l| l.trim() == line);
        assert!(has_line("def self.version: -> String"), "{rendered}");
        assert!(
            has_line("def self.revision_or_fallback: -> String"),
            "{rendered}"
        );
    }

    #[test]
    fn playground_mixin_dispatch_and_ancestors_keep_ruby_order() {
        let loader = playground_loader();
        let source = concat!(
            "module M1\n",
            "  def m = 1\n",
            "end\n",
            "\n",
            "module M2\n",
            "  def m = 2\n",
            "end\n",
            "\n",
            "class C1\n",
            "  include M1\n",
            "  include M2\n",
            "end\n",
            "\n",
            "puts C1.new.m\n",
            "puts C1.ancestors\n",
        );
        let result = playground_analyze(source, "", &loader, "mixin_order.rb");

        assert!(
            result
                .hovers
                .iter()
                .any(|hover| hover.name == "m" && hover.display == "[Tyda] -> 2"),
            "the latest included module must own the method call: {:?}",
            result.hovers
        );
        let ancestors = result
            .hovers
            .iter()
            .find(|hover| hover.name == "ancestors")
            .expect("hover on C1.ancestors");
        let m2 = ancestors
            .display
            .find("singleton(M2)")
            .unwrap_or_else(|| panic!("M2 in the ancestor tuple: {ancestors:?}"));
        let m1 = ancestors
            .display
            .find("singleton(M1)")
            .unwrap_or_else(|| panic!("M1 in the ancestor tuple: {ancestors:?}"));
        assert!(
            m2 < m1,
            "ancestor tuple must keep lookup order: {ancestors:?}"
        );
    }

    #[test]
    fn playground_infers_mixin_hook_target_singletons() {
        let loader = playground_loader();
        let source = concat!(
            "module M\n",
            "  def self.included(other) = nil\n",
            "end\n",
            "\n",
            "class A\n",
            "  include M\n",
            "end\n",
            "\n",
            "class B\n",
            "  include M\n",
            "end\n",
        );
        let result = playground_analyze(source, "", &loader, "mixin_hook.rb");

        assert!(
            result
                .rbs
                .contains("def self.included: ((singleton(A) | singleton(B)) other) -> nil"),
            "mixin hook signature should use all including class objects: {}",
            result.rbs
        );
    }

    #[test]
    fn playground_diagnostics_honor_line_ignore_comments() {
        let loader = playground_loader();
        let source = concat!(
            "class Widget\n",
            "  #: (String) -> Integer\n",
            "  def foo(s)\n",
            "    s.length\n",
            "  end\n",
            "end\n",
            "\n",
            "Widget.new.missing # tyda: ignore[missing_method]\n",
            "Widget.new.foo(1) # tyda: ignore[argument_type_mismatch]\n",
            "Widget.new.missing\n",
            "Widget.new.foo(1)\n",
        );
        let result = playground_analyze(source, "", &loader, "ignored.rb");

        assert_eq!(result.diagnostics.len(), 2);
        assert_eq!(result.diagnostics[0].code, "missing_method");
        assert_eq!(result.diagnostics[0].line, 10);
        assert_eq!(result.diagnostics[1].code, "argument_type_mismatch");
        assert_eq!(result.diagnostics[1].line, 11);
    }

    #[test]
    fn playground_hash_record_lookup_is_required_only_after_key_guard() {
        let loader = playground_loader();
        let keys = ":configured, :missing";
        let source = format!(
            "class Probe\n\
             KEYS = [{keys}].freeze\n\
             UPLOAD_KEYS = [:missing].freeze\n\
             SETTINGS = {{ configured: :handler }}.freeze\n\
             NULLABLE_SETTINGS = {{ configured: nil }}.freeze\n\
             \n\
             #: (Symbol) -> void\n\
             def accept(value) = nil\n\
             def handler = true\n\
             \n\
             KEYS.each do |key|\n\
               define_method(key) do\n\
                 stored_value = if UPLOAD_KEYS.include?(key)\n\
                                  :upload\n\
                                elsif SETTINGS.include?(key)\n\
                                  public_send(SETTINGS[key])\n\
                                else\n\
                                  nil\n\
                                end\n\
               end\n\
             end\n\
             \n\
             def check_missing_key = accept(SETTINGS[:missing])\n\
             \n\
             #: (Symbol) -> void\n\
             def check_nullable_value(key)\n\
               accept(NULLABLE_SETTINGS[key]) if NULLABLE_SETTINGS.include?(key)\n\
             end\n\
             end\n"
        );
        let result = playground_analyze(&source, "", &loader, "hash_lookup_guard.rb");
        let mismatches: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "argument_type_mismatch")
            .map(|diagnostic| diagnostic.line)
            .collect();

        assert_eq!(
            mismatches,
            vec![23, 27],
            "only unguarded missing keys and present nil values should mismatch: {:?}\n{}\n{:?}",
            result.diagnostics,
            result.rbs,
            result.hovers
        );
    }

    #[test]
    fn playground_suppresses_missing_method_for_active_record_without_schema() {
        let loader = playground_loader();
        let source = concat!(
            "class ApplicationRecord\n",
            "end\n",
            "\n",
            "class User < ApplicationRecord\n",
            "end\n",
            "\n",
            "User.new.missing\n",
        );
        let result = playground_analyze(source, "", &loader, "schema_less_model.rb");

        assert!(
            !result
                .diagnostics
                .iter()
                .any(|diag| diag.code == "missing_method"),
            "ActiveRecord may provide schema-backed attribute methods: {:?}",
            result.diagnostics
        );
    }

    #[test]
    fn playground_reports_unused_line_ignore_comments() {
        let loader = playground_loader();
        let source = concat!(
            "class Widget\n",
            "  #: (String) -> Integer\n",
            "  def foo(s)\n",
            "    s.length\n",
            "  end\n",
            "end\n",
            "\n",
            "Widget.new.missing # tyda: ignore[argument_type_mismatch]\n",
            "Widget.new.foo(1) # tyda: ignore[missing_method]\n",
            "Widget.new.foo(\"ok\") # tyda: ignore\n",
        );
        let result = playground_analyze(source, "", &loader, "ignored.rb");

        assert_eq!(result.diagnostics.len(), 5);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diag| diag.code == "missing_method" && diag.line == 8)
        );
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diag| diag.code == "argument_type_mismatch" && diag.line == 9)
        );
        assert_eq!(
            result
                .diagnostics
                .iter()
                .filter(|diag| diag.code == "unused_ignore")
                .count(),
            3
        );
    }

    #[test]
    fn playground_mixed_map_inference_preserves_union_types() {
        let loader = playground_loader();
        let source = "class User\n  def ids = [1, 2, \"3\"].map { |n| n * 2 }\nend\n";
        let res = playground_analyze(source, "", &loader, "probe.rb");
        assert_eq!(
            res.rbs,
            "class User\n  def ids: -> Array[Integer | String]\nend\n"
        );
        assert_eq!(
            res.code_lens
                .iter()
                .map(|lens| (lens.line, lens.signature.as_str()))
                .collect::<Vec<_>>(),
            vec![(2, "-> Array[Integer | String]")]
        );
        assert_eq!(
            res.hovers
                .iter()
                .filter(|h| h.name == "n")
                .map(|h| h.display.as_str())
                .collect::<Vec<_>>(),
            vec!["[Tyda] 1 | 2 | \"3\"", "[Tyda] 1 | 2 | \"3\""]
        );
    }

    #[test]
    fn playground_map_hover_infers_map_block_types() {
        let loader = playground_loader();
        let source = "class User\n  def ids = [1, 2, 3].map { |n| n * 2 }\nend\n";
        let result = playground_analyze(source, "", &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "map")
            .expect("expected hover on map");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(hover.display.contains("(1 | 2 | 3 item) -> Integer"));
        assert!(hover.display.contains("-> Array[Integer]"));
        assert!(!hover.display.contains("Enumerator"));
        assert_eq!(hover.display.matches("-> Array[Integer]").count(), 1);
    }

    #[test]
    fn playground_method_hover_shows_only_the_concrete_signature() {
        let loader = playground_loader();
        let source = concat!(
            "class User\n",
            "  def a = [1].sort()\n",
            "  def b = [1].map { |v| v.to_s }\n",
            "  def c(flag) = (flag ? [1] : [2]).reverse\n",
            "  def d = 1.clamp(0, 3)\n",
            "  def e = [1, \"a\"].last\n",
            "end\n",
        );
        let result = playground_analyze(source, "", &loader, "probe.rb");
        let display = |name: &str| {
            result
                .hovers
                .iter()
                .find(|hover| hover.name == name)
                .map(|hover| hover.display.clone())
                .unwrap_or_else(|| panic!("expected hover on {name}"))
        };

        assert_eq!(display("sort"), "[Tyda] () -> Array[1]");
        assert_eq!(
            display("map"),
            "[Tyda] () { (1 item) -> String } -> Array[String]"
        );
        assert_eq!(display("reverse"), "[Tyda] () -> Array[1 | 2]");
        assert_eq!(display("clamp"), "[Tyda] (0 min, 3 max) -> (0 | 1 | 3)");
        assert_eq!(display("last"), "[Tyda] () -> \"a\"");
    }

    #[test]
    fn playground_hover_resolves_calls_on_block_values() {
        let loader = playground_loader();
        let source = concat!(
            "class User\n",
            "  def a = [1].map { |n| n.to_s }\n",
            "  def b = [1, 2].select { |n| n > 1 }\n",
            "  def c = [1].map { |n| [n].first }\n",
            "  def d = lambda { |item| item.id }\n",
            "end\n",
        );
        let result = playground_analyze(source, "", &loader, "probe.rb");
        let display = |name: &str| {
            result
                .hovers
                .iter()
                .find(|hover| hover.name == name)
                .map(|hover| hover.display.clone())
                .unwrap_or_else(|| panic!("expected hover on {name}"))
        };

        assert_eq!(display("to_s"), "[Tyda] (?Integer base) -> String");
        assert_eq!(display(">"), "[Tyda] (Numeric arg0) -> bool");
        assert_eq!(display("first"), "[Tyda] () -> 1");
        assert!(
            !display("id").contains("NilClass"),
            "lambda params are not nil: {}",
            display("id")
        );
    }

    #[test]
    fn playground_identity_map_hover_preserves_literal_union() {
        let loader = playground_loader();
        let source = "class User\n  def ids = [1, 2, 3].map { |n| n }\nend\n";
        let result = playground_analyze(source, "", &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "map")
            .expect("expected hover on map");
        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(hover.display.contains("-> Array[1 | 2 | 3]"));
        assert!(!hover.display.contains("Enumerator"));
    }

    #[test]
    fn playground_enumerable_hover_infers_nested_generic_types() {
        let loader = playground_loader();
        let source = "class User\n  def ids = [1, 2, 3].group_by { |n| n }\nend\n";
        let result = playground_analyze(source, "", &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "group_by")
            .expect("expected hover on group_by");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(
            hover
                .display
                .contains("-> Hash[1 | 2 | 3, Array[1 | 2 | 3]]")
        );
        assert!(!hover.display.contains("Enumerator"));
    }

    #[test]
    fn playground_hover_infers_generic_from_nested_block_return() {
        let loader = playground_loader();
        let source = "class User\n  def value = consume { |n| \"value\" }\nend\n";
        let user_rbs = "class User\n  def consume: [U] () { (Integer) -> U } -> nil\nend\n";
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "consume")
            .expect("expected hover on consume");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(
            hover.display.contains("(Integer arg0) -> \"value\""),
            "{}",
            hover.display
        );
        assert!(hover.display.ends_with("-> nil"), "{}", hover.display);
    }

    #[test]
    fn playground_hover_infers_generic_through_an_alias() {
        let loader = playground_loader();
        let source = "class User\n  def value = consume { |n| [[n]] }\nend\n";
        let user_rbs = concat!(
            "type wrapped[T] = Array[Array[T]]\n",
            "class User\n",
            "  def consume: [U] () { (Integer) -> wrapped[U] } -> wrapped[U]\n",
            "end\n",
        );
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "consume")
            .expect("expected hover on consume");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(
            hover
                .display
                .contains("(Integer arg0) -> Array[Array[Integer]]"),
            "{}",
            hover.display
        );
        assert!(
            hover.display.ends_with("-> Array[Array[Integer]]"),
            "{}",
            hover.display
        );
    }

    #[test]
    fn playground_hover_infers_generic_when_block_uses_its_parameter() {
        let loader = playground_loader();
        let source = "class User\n  def value = consume { |n| [n] }\nend\n";
        let user_rbs =
            "class User\n  def consume: [U] () { (Integer) -> Array[U] } -> Array[Array[U]]\nend\n";
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "consume")
            .expect("expected hover on consume");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(
            hover.display.contains("Array[Integer]"),
            "{}",
            hover.display
        );
    }

    #[test]
    fn playground_hover_infers_generic_for_a_receiver_user_rbs_method() {
        let loader = playground_loader();
        let source = "class User\n  def value = self.consume { |n| [n] }\nend\n";
        let user_rbs =
            "class User\n  def consume: [U] () { (Integer) -> Array[U] } -> Array[Array[U]]\nend\n";
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "consume")
            .expect("expected hover on consume");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(
            hover.display.contains("Array[Integer]"),
            "{}",
            hover.display
        );
    }

    #[test]
    fn playground_hover_infers_generic_from_a_union_block_return() {
        let loader = playground_loader();
        let source = "class User\n  def value = consume { |n| n }\nend\n";
        let user_rbs = "class User\n  def consume: [U] () { (1 | 2 | 3) -> U? } -> Array[U]\nend\n";
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "consume")
            .expect("expected hover on consume");

        assert!(
            hover.display.starts_with("[Tyda] () {"),
            "{}",
            hover.display
        );
        assert!(
            hover.display.contains("(1 | 2 | 3 arg0) -> (1 | 2 | 3)?"),
            "{}",
            hover.display
        );
        assert!(
            hover.display.ends_with("-> Array[1 | 2 | 3]"),
            "{}",
            hover.display
        );
    }

    #[test]
    fn playground_hover_selects_block_arity_overload() {
        let loader = playground_loader();
        let source = "class User\n  def value = choose { |left, right| left }\nend\n";
        let user_rbs = concat!(
            "class User\n",
            "  def choose: () { (Integer) -> String } -> String\n",
            "             | () { (Integer, String) -> String } -> Integer\n",
            "end\n",
        );
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "choose")
            .expect("expected hover on choose");

        assert_eq!(
            hover.display,
            "[Tyda] () { (Integer arg0, String arg1) -> String } -> Integer"
        );
    }

    #[test]
    fn playground_hover_keeps_known_arguments_with_splat() {
        let loader = playground_loader();
        let source = "class User\n  def value(values) = choose(1, *values)\nend\n";
        let user_rbs = concat!(
            "class User\n",
            "  def choose: (Integer, String) -> String\n",
            "             | (String, Integer) -> Integer\n",
            "end\n",
        );
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "choose")
            .expect("expected hover on choose");

        assert_eq!(
            hover.display,
            "[Tyda] (Integer arg0, String arg1) -> String"
        );
    }

    #[test]
    fn playground_hover_matches_overload_keyword_shape() {
        let loader = playground_loader();
        let source = "class User\n  def value = choose(1, mode: \"fast\")\nend\n";
        let user_rbs = concat!(
            "class User\n",
            "  def choose: (Integer, mode: String) -> Integer\n",
            "             | (Integer, count: Integer) -> String\n",
            "end\n",
        );
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "choose")
            .expect("expected hover on choose");

        assert_eq!(
            hover.display,
            "[Tyda] (Integer arg0, mode: String) -> Integer"
        );
    }

    #[test]
    fn playground_hover_matches_overload_argument_shape() {
        let loader = playground_loader();
        let source = "class User\n  def value = choose(1)\nend\n";
        let user_rbs = "class User\n  def choose: (Integer) -> Integer\n             | (String) -> String\nend\n";
        let result = playground_analyze(source, user_rbs, &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "choose")
            .expect("expected hover on choose");

        assert_eq!(hover.display, "[Tyda] (Integer arg0) -> Integer");
    }

    #[test]
    fn playground_map_hover_matches_the_no_block_shape() {
        let loader = playground_loader();
        let source = "class User\n  def ids = [1, 2, 3].map\nend\n";
        let result = playground_analyze(source, "", &loader, "probe.rb");
        let hover = result
            .hovers
            .iter()
            .find(|hover| hover.name == "map")
            .expect("expected hover on map");

        assert!(hover.display.starts_with("[Tyda] () -> Enumerator"));
        assert!(!hover.display.contains("} -> Array[untyped]"));
        assert_eq!(hover.display.matches("Enumerator").count(), 1);
    }

    #[test]
    fn playground_ivar_write_and_read_have_hovers() {
        let loader = playground_loader();
        let source = concat!(
            "class User\n",
            "  #: (String) -> void\n",
            "  def initialize(name)\n",
            "    @name = name\n",
            "  end\n",
            "\n",
            "  def name = @name\n",
            "end\n",
        );
        let res = playground_analyze(source, "", &loader, "probe.rb");
        assert_eq!(
            res.rbs,
            "class User\n  def initialize: (String name) -> void\n  def name: -> String\nend\n"
        );
        for (line, column) in [(4, 4), (7, 13)] {
            let hover = res
                .hovers
                .iter()
                .find(|h| h.line == line && h.column == column)
                .unwrap_or_else(|| panic!("expected hover at ({line}:{column})"));
            assert_eq!(hover.name, "@name");
            assert_eq!(hover.display, "[Tyda] String");
        }
        let method_hover = res
            .hovers
            .iter()
            .find(|h| h.line == 7 && h.column == 6)
            .expect("expected hover on the name method");
        assert_eq!(method_hover.name, "name");
        assert_eq!(method_hover.display, "[Tyda] -> String");
    }

    #[test]
    fn playground_literal_annotation_has_param_hover_and_literal_interpolation() {
        let loader = playground_loader();
        let source = concat!(
            "class User\n",
            "  #: (\"test\") -> void\n",
            "  def initialize(name)\n",
            "    @name = name\n",
            "  end\n",
            "\n",
            "  def name = @name\n",
            "\n",
            "  def greeting = \"hello, #{@name}\"\n",
            "end\n",
        );
        let res = playground_analyze(source, "", &loader, "probe.rb");
        assert_eq!(
            res.rbs,
            "class User\n  def initialize: (\"test\" name) -> void\n  def name: -> \"test\"\n  def greeting: -> \"hello, test\"\nend\n"
        );
        let param_hover = res
            .hovers
            .iter()
            .find(|h| h.line == 3 && h.column == 17)
            .expect("expected hover on the annotated initialize parameter");
        assert_eq!(param_hover.name, "name");
        assert_eq!(param_hover.display, "[Tyda] \"test\"");
        let greeting_hover = res
            .hovers
            .iter()
            .find(|h| h.line == 9 && h.column == 6)
            .expect("expected hover on greeting");
        assert_eq!(greeting_hover.display, "[Tyda] -> \"hello, test\"");
    }

    #[test]
    fn playground_suppresses_codelens_for_broken_method_only() {
        let loader = playground_loader();
        let source = "class A\n  def a = rand(1) < 0.5 ? :a : \"2\"\n\n  def b = \"#{a}\nend\n";
        let res = playground_analyze(source, "", &loader, "probe.rb");
        assert!(res.ruby_syntax_error);
        let lines: Vec<u32> = res.code_lens.iter().map(|c| c.line).collect();
        assert_eq!(
            lines,
            vec![2],
            "only the well-formed method `a` keeps its codelens; broken `b` is suppressed"
        );
    }

    #[test]
    fn playground_suppresses_hover_inside_broken_method_only() {
        let loader = playground_loader();
        let source = "class A\n  def a = rand(1) < 0.5 ? :a : \"2\"\n\n  def b = \"#{a}\nend\n";
        let res = playground_analyze(source, "", &loader, "probe.rb");
        // The broken method `b` (line 4) yields garbage types — no hover there.
        assert!(
            !res.hovers.iter().any(|h| h.line == 4),
            "no hover inside the broken method b (L4): {:?}",
            res.hovers
                .iter()
                .map(|h| (h.line, h.display.clone()))
                .collect::<Vec<_>>()
        );
        // The well-formed method `a` (line 2) still hovers normally.
        assert!(res.hovers.iter().any(|h| h.line == 2));
    }

    #[test]
    fn playground_codelens_order_is_stable_for_same_line_methods() {
        let loader = playground_loader();
        let source = concat!(
            "class A\n",
            "  def initialize(x, y)\n",
            "    @x = x\n",
            "    @y = y\n",
            "  end\n",
            "\n",
            "  attr_reader :x, :y\n",
            "end\n",
            "\n",
            "A.new(1, \"hello\")\n",
        );
        let res = playground_analyze(source, "", &loader, "probe.rb");
        assert_eq!(
            res.code_lens
                .iter()
                .map(|lens| (lens.line, lens.signature.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (2, "(Integer, String) -> void"),
                (7, "-> Integer"),
                (7, "-> String"),
            ]
        );
    }

    #[test]
    fn playground_matches_canonical_display_projection_for_ordinary_ruby() {
        let scenario_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/scenarios");
        let ruby_root = scenario_root.join("ruby");
        let loader = playground_loader();
        let mut scenario_paths: Vec<PathBuf> = WalkDir::new(&ruby_root)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry.file_type().is_file()
                    && entry
                        .path()
                        .extension()
                        .and_then(|extension| extension.to_str())
                        == Some("md")
            })
            .map(|entry| entry.into_path())
            .collect();
        scenario_paths.sort();

        let file_path = "scenario.rb";
        let loader = Arc::new(loader);
        let results: Vec<(usize, usize, Vec<String>)> = scenario_paths
            .par_iter()
            .map(|path| {
                let file_name = scenario_name(&scenario_root, path);
                let content = fs::read_to_string(path)
                    .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
                let scenario_file = parse_scenario_file(&file_name, &content);
                let mut compared_steps = 0usize;
                let mut mismatch_count = 0usize;
                let mut mismatches = Vec::new();

                for case in scenario_file.cases {
                    if case.config != ScenarioConfig::default() {
                        continue;
                    }

                    for (step_index, step) in case.steps.into_iter().enumerate() {
                        if !is_ordinary_ruby_step(&file_name, &step) {
                            continue;
                        }
                        compared_steps += 1;
                        let label =
                            format!("{file_name} / {} / step {}", case.name, step_index + 1);

                        let (canonical_snapshot, _, _) = analyze_source_for_display(
                            &step.ruby_code,
                            None,
                            Some(&loader),
                            None,
                            Some(file_path),
                            AnalysisOptions::default(),
                        );
                        let playground = playground_display_projection(
                            &step.ruby_code,
                            None,
                            &loader,
                            file_path,
                            &canonical_snapshot,
                        );
                        let expected_rbs = crate::rbs::render::render_rbs_for_file(
                            canonical_snapshot.registry(),
                            file_path,
                        );
                        let expected_code_lens =
                            canonical_code_lens(&canonical_snapshot, file_path);
                        let expected_hovers =
                            canonical_hovers(&canonical_snapshot, &step.ruby_code, &loader);
                        let actual_code_lens = playground
                            .code_lens
                            .iter()
                            .map(|lens| (lens.line, lens.signature.clone()))
                            .collect::<Vec<_>>();
                        let actual_hovers = playground
                            .hovers
                            .iter()
                            .map(|hover| {
                                (
                                    hover.line,
                                    hover.column,
                                    hover.end_line,
                                    hover.end_column,
                                    hover.name.clone(),
                                    hover.display.clone(),
                                )
                            })
                            .collect::<Vec<_>>();

                        record_parity_mismatch(
                            &mut mismatches,
                            &mut mismatch_count,
                            &label,
                            "RBS",
                            &expected_rbs,
                            &playground.rbs,
                        );
                        record_parity_mismatch(
                            &mut mismatches,
                            &mut mismatch_count,
                            &label,
                            "CodeLens",
                            &expected_code_lens,
                            &actual_code_lens,
                        );
                        record_parity_mismatch(
                            &mut mismatches,
                            &mut mismatch_count,
                            &label,
                            "hover",
                            &expected_hovers,
                            &actual_hovers,
                        );
                    }
                }

                (compared_steps, mismatch_count, mismatches)
            })
            .collect();

        let mut compared_steps = 0usize;
        let mut mismatch_count = 0usize;
        let mut mismatches = Vec::new();
        for (file_compared_steps, file_mismatch_count, file_mismatches) in results {
            compared_steps += file_compared_steps;
            mismatch_count += file_mismatch_count;
            mismatches.extend(file_mismatches);
        }

        assert!(
            compared_steps > 1_000,
            "ordinary Ruby parity corpus unexpectedly small: {compared_steps} steps"
        );
        assert!(
            mismatches.is_empty(),
            "Playground parity mismatch in {mismatch_count} fields across {compared_steps} steps:\n{}",
            mismatches.join("\n")
        );
    }

    fn scenario_name(root: &Path, path: &Path) -> String {
        path.strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }

    fn is_ordinary_ruby_step(file_name: &str, step: &crate::scenario::Step) -> bool {
        let has_special_path = file_name.split('/').any(|component| {
            let component = component.to_ascii_lowercase();
            component.contains("rails")
                || component.contains("sorbet")
                || component.contains("rbs")
                || component.contains("rbi")
        });
        !has_special_path
            && step.rbs_input.is_none()
            && step.rbi_input.is_none()
            && step.project_files.is_empty()
            && prism::parse(step.ruby_code.as_bytes())
                .errors()
                .next()
                .is_none()
    }

    fn canonical_code_lens(snapshot: &FileAnalysisSnapshot, file_path: &str) -> Vec<(u32, String)> {
        snapshot
            .methods_for_file(file_path)
            .iter()
            .filter_map(|(_, sig)| {
                if sig.origin.is_rbs_inline() || sig.origin.is_sig() {
                    return None;
                }
                let loc = sig.loc?;
                Some((
                    loc.line,
                    crate::rbs::display::format_method_sig_for_lens_with_names(sig, false),
                ))
            })
            .collect()
    }

    fn canonical_hovers(
        snapshot: &FileAnalysisSnapshot,
        source: &str,
        loader: &LazyRbsLoader,
    ) -> Vec<(u32, u32, u32, u32, String, String)> {
        snapshot
            .hover_index
            .snapshots
            .iter()
            .filter_map(|hover| {
                if hover.start >= hover.end {
                    return None;
                }
                let (line, column) = offset_to_line_col(source, hover.start);
                let result = snapshot.hover_at(source, hover.start, loader, None)?;
                let display = format_hover_body(&result);
                if display.is_empty() {
                    return None;
                }
                let (end_line, end_column) = offset_to_line_col(source, hover.end);
                Some((
                    line,
                    column,
                    end_line,
                    end_column,
                    hover.name.clone(),
                    display,
                ))
            })
            .collect()
    }

    fn record_parity_mismatch<T: std::fmt::Debug + PartialEq>(
        mismatches: &mut Vec<String>,
        mismatch_count: &mut usize,
        label: &str,
        field: &str,
        expected: &T,
        actual: &T,
    ) {
        if expected == actual {
            return;
        }
        *mismatch_count += 1;
        if mismatches.len() < 20 {
            mismatches.push(format!(
                "{label} {field} mismatch\n  expected: {}\n  actual: {}",
                debug_summary(expected),
                debug_summary(actual)
            ));
        }
    }

    fn debug_summary<T: std::fmt::Debug>(value: &T) -> String {
        let summary = format!("{value:?}");
        if summary.chars().count() <= 2_000 {
            summary
        } else {
            let mut truncated = summary.chars().take(2_000).collect::<String>();
            truncated.push_str("...");
            truncated
        }
    }
}
