use std::collections::BTreeMap;

use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::inference::FileAnalysisSnapshot;
use crate::inference::hover::{HoverSnapshot, HoverTarget, UnresolvedConstantSite};
use crate::registry::TypeRegistry;
use crate::sym::{NamePath, Sym};
use crate::types::Type;

const COVERAGE_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum CoverageLevel {
    Unknown,
    Untyped,
    Typed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum CoverageSiteKind {
    Value,
    MethodCall,
    ConstantReference,
    MethodParameter,
    MethodReturn,
    InstanceVariable,
}

impl CoverageSiteKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::MethodCall => "method_call",
            Self::ConstantReference => "constant_reference",
            Self::MethodParameter => "method_parameter",
            Self::MethodReturn => "method_return",
            Self::InstanceVariable => "instance_variable",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CoverageCounts {
    pub total: usize,
    pub typed: usize,
    pub untyped: usize,
    pub unknown: usize,
}

impl CoverageCounts {
    fn add(&mut self, level: CoverageLevel) {
        self.total = self.total.saturating_add(1);
        match level {
            CoverageLevel::Unknown => self.unknown = self.unknown.saturating_add(1),
            CoverageLevel::Untyped => self.untyped = self.untyped.saturating_add(1),
            CoverageLevel::Typed => self.typed = self.typed.saturating_add(1),
        }
    }

    fn merge(&mut self, other: &Self) {
        self.total = self.total.saturating_add(other.total);
        self.typed = self.typed.saturating_add(other.typed);
        self.untyped = self.untyped.saturating_add(other.untyped);
        self.unknown = self.unknown.saturating_add(other.unknown);
    }

    fn promote(&mut self, from: CoverageLevel, to: CoverageLevel, count: usize) {
        let from_slot = self.slot(from);
        *from_slot = from_slot.saturating_sub(count);
        let to_slot = self.slot(to);
        *to_slot = to_slot.saturating_add(count);
    }

    fn slot(&mut self, level: CoverageLevel) -> &mut usize {
        match level {
            CoverageLevel::Unknown => &mut self.unknown,
            CoverageLevel::Untyped => &mut self.untyped,
            CoverageLevel::Typed => &mut self.typed,
        }
    }

    fn percentage(value: usize, total: usize) -> f64 {
        if total == 0 {
            return 0.0;
        }
        (value as f64 * 100.0) / total as f64
    }

    pub fn type_coverage_percent(&self) -> f64 {
        Self::percentage(self.typed, self.total)
    }

    pub fn tracking_coverage_percent(&self) -> f64 {
        Self::percentage(self.typed.saturating_add(self.untyped), self.total)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CoverageFileCounts {
    pub discovered: usize,
    pub analyzed: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CoverageStats {
    #[serde(flatten)]
    pub counts: CoverageCounts,
    pub type_coverage_percent: f64,
    pub tracking_coverage_percent: f64,
}

impl CoverageStats {
    fn from_counts(counts: CoverageCounts) -> Self {
        Self {
            type_coverage_percent: counts.type_coverage_percent(),
            tracking_coverage_percent: counts.tracking_coverage_percent(),
            counts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CoverageReport {
    pub schema_version: u32,
    pub files: CoverageFileCounts,
    pub declarations: CoverageStats,
    pub references: CoverageStats,
    pub by_kind: BTreeMap<String, CoverageStats>,
}

#[derive(Clone, Copy)]
struct CoverageCandidate {
    kind: CoverageSiteKind,
    level: CoverageLevel,
    explicit_unknown: bool,
    mixed_kinds: bool,
}

/// Per-file coverage is reduced to counters before the file analysis snapshot
/// leaves the worker. The source-level span map is only needed while one file
/// is being analyzed to deduplicate overlapping inference observations.
#[derive(Clone, Default)]
pub(crate) struct CoverageFile {
    references: CoverageCounts,
    by_kind: BTreeMap<CoverageSiteKind, CoverageCounts>,
    unresolved_constants: Vec<ConstantName>,
    deferred_sites: Vec<DeferredSpan>,
    waiting_sites: Vec<SiteAt>,
}

/// A deferred site with its source span.
#[derive(Clone)]
struct SiteAt {
    span: (usize, usize),
    site: DeferredSpan,
}

/// The reference sites of a method body that a CLI replay walked again once a block value
/// the body waited for was known.
#[derive(Clone, Default)]
pub struct ReplayedSites {
    sites: Vec<SiteAt>,
}

impl std::fmt::Debug for ReplayedSites {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ReplayedSites({})", self.sites.len())
    }
}

/// A site counted below `typed` whose walks still hold deferred references. Hover resolves
/// them against the merged workspace, so the accumulator grades them again there.
#[derive(Clone)]
struct DeferredSpan {
    kind: CoverageSiteKind,
    level: CoverageLevel,
    walks: Vec<DeferredWalk>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct DeferredWalk {
    target: DeferredTarget,
    class_context: Sym,
    in_method: bool,
    singleton_dispatch: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum DeferredTarget {
    Value(Type),
    MethodCall { receiver: Type, result: Type },
}

impl DeferredWalk {
    /// The walk holds a block value that waits for a definition.
    fn waits_for_block_value(&self) -> bool {
        match &self.target {
            DeferredTarget::Value(ty) => ty.contains_block_yield_ref(),
            DeferredTarget::MethodCall { receiver, result } => {
                receiver.contains_block_yield_ref() || result.contains_block_yield_ref()
            }
        }
    }

    fn level(&self, registry: &TypeRegistry) -> CoverageLevel {
        let class_context = self.class_context.as_str();
        let resolve = |ty: &Type| {
            registry.resolve_deferred_refs_for_context(class_context, self.singleton_dispatch, ty)
        };
        match &self.target {
            DeferredTarget::Value(ty) => type_level(&resolve(ty), class_context, self.in_method),
            DeferredTarget::MethodCall { receiver, result } => method_call_level(
                &resolve(receiver),
                &resolve(result),
                class_context,
                self.in_method,
            ),
        }
    }
}

/// A constant read the file-local pass could not bind. A file sees other files' declarations
/// only after the workspace merge, so these are checked again against the final registry.
#[derive(Clone)]
struct ConstantName {
    name: String,
    class_context: String,
}

#[derive(Default)]
pub(crate) struct CoverageRecorder {
    candidates: FxHashMap<(usize, usize), CoverageCandidate>,
    constant_names: FxHashMap<(usize, usize), ConstantName>,
    deferred_walks: FxHashMap<(usize, usize), Vec<DeferredWalk>>,
}

impl CoverageRecorder {
    pub(crate) fn record_hover_snapshot(&mut self, snapshot: HoverSnapshot) {
        let HoverSnapshot {
            start,
            end,
            target,
            class_context,
            method_context,
            ..
        } = snapshot;
        if start >= end {
            return;
        }
        let in_method = method_context.is_some();

        let (kind, level, deferred) = match target {
            HoverTarget::Value(ty) => {
                let kind = if looks_like_constant_reference(&snapshot.name) {
                    CoverageSiteKind::ConstantReference
                } else {
                    CoverageSiteKind::Value
                };
                let level = if kind == CoverageSiteKind::ConstantReference
                    && matches!(ty, Type::Untyped | Type::Todo)
                {
                    CoverageLevel::Unknown
                } else {
                    type_level(&ty, &class_context, in_method)
                };
                if kind == CoverageSiteKind::ConstantReference {
                    self.constant_names
                        .entry((start, end))
                        .or_insert_with(|| ConstantName {
                            name: snapshot.name.clone(),
                            class_context: class_context.clone(),
                        });
                }
                let deferred = (kind == CoverageSiteKind::Value
                    && level < CoverageLevel::Typed
                    && TypeRegistry::type_needs_deferred_resolution(&ty))
                .then_some((DeferredTarget::Value(ty), false));
                (kind, level, deferred)
            }
            HoverTarget::MethodCall {
                receiver_type,
                result_type,
                singleton_dispatch,
                ..
            } => {
                let level =
                    method_call_level(&receiver_type, &result_type, &class_context, in_method);
                let receiver_deferred =
                    TypeRegistry::type_needs_deferred_resolution(&receiver_type);
                let may_promote = level < CoverageLevel::Typed
                    && (receiver_deferred
                        || (type_level(&receiver_type, &class_context, in_method)
                            == CoverageLevel::Typed
                            && TypeRegistry::type_needs_deferred_resolution(&result_type)));
                let deferred = may_promote.then_some((
                    DeferredTarget::MethodCall {
                        receiver: receiver_type,
                        result: result_type,
                    },
                    singleton_dispatch,
                ));
                (CoverageSiteKind::MethodCall, level, deferred)
            }
            HoverTarget::MethodDefinition { .. } => return,
        };
        if let Some((target, singleton_dispatch)) = deferred {
            let walk = DeferredWalk {
                target,
                class_context: Sym::new(&class_context),
                in_method,
                singleton_dispatch,
            };
            let walks = self.deferred_walks.entry((start, end)).or_default();
            if !walks.contains(&walk) {
                walks.push(walk);
            }
        }
        self.record_candidate((start, end), kind, level);
    }

    pub(crate) fn record_unresolved_constant_site(&mut self, site: UnresolvedConstantSite) {
        if site.start < site.end {
            self.constant_names
                .entry((site.start, site.end))
                .or_insert_with(|| ConstantName {
                    name: site.name.clone(),
                    class_context: site.class_context.clone(),
                });
            self.record_candidate_with_marker(
                (site.start, site.end),
                CoverageSiteKind::ConstantReference,
                CoverageLevel::Unknown,
                true,
            );
        }
    }

    pub(crate) fn finish(mut self) -> CoverageFile {
        let mut file = CoverageFile::default();
        for (span, candidate) in &self.candidates {
            if candidate.kind == CoverageSiteKind::ConstantReference
                && candidate.level == CoverageLevel::Unknown
                && let Some(constant) = self.constant_names.get(span)
            {
                file.unresolved_constants.push(constant.clone());
            }
            if candidate.level < CoverageLevel::Typed
                && !candidate.explicit_unknown
                && !candidate.mixed_kinds
                && let Some(walks) = self.deferred_walks.remove(span)
            {
                let waits = walks.iter().any(DeferredWalk::waits_for_block_value);
                let site = DeferredSpan {
                    kind: candidate.kind,
                    level: candidate.level,
                    walks,
                };
                if waits {
                    file.waiting_sites.push(SiteAt { span: *span, site });
                } else {
                    file.deferred_sites.push(site);
                }
            }
            file.references.add(candidate.level);
            file.by_kind
                .entry(candidate.kind)
                .or_default()
                .add(candidate.level);
        }
        file
    }

    /// The sites of a replayed method body, each with the walks the merged workspace can
    /// still resolve.
    pub(crate) fn finish_replayed(mut self) -> ReplayedSites {
        let sites = self
            .candidates
            .iter()
            .filter(|(_, candidate)| !candidate.explicit_unknown && !candidate.mixed_kinds)
            .map(|(span, candidate)| SiteAt {
                span: *span,
                site: DeferredSpan {
                    kind: candidate.kind,
                    level: candidate.level,
                    walks: self.deferred_walks.remove(span).unwrap_or_default(),
                },
            })
            .collect();
        ReplayedSites { sites }
    }

    fn record_candidate(
        &mut self,
        span: (usize, usize),
        kind: CoverageSiteKind,
        level: CoverageLevel,
    ) {
        self.record_candidate_with_marker(span, kind, level, false);
    }

    fn record_candidate_with_marker(
        &mut self,
        span: (usize, usize),
        kind: CoverageSiteKind,
        level: CoverageLevel,
        explicit_unknown: bool,
    ) {
        self.candidates
            .entry(span)
            .and_modify(|existing| {
                if explicit_unknown {
                    existing.kind = CoverageSiteKind::ConstantReference;
                    existing.level = CoverageLevel::Unknown;
                    existing.explicit_unknown = true;
                    return;
                }
                if existing.explicit_unknown {
                    return;
                }
                if existing.kind == kind {
                    // Walks of one site differ only in what they knew, such as a block walk
                    // before its declared parameter types or a body before the callers' types.
                    // Hover shows the typed walk, so coverage counts it too.
                    existing.level = existing.level.max(level);
                    return;
                }
                existing.mixed_kinds = true;
                if level < existing.level
                    || (level == existing.level
                        && site_kind_priority(kind) > site_kind_priority(existing.kind))
                {
                    existing.kind = kind;
                }
                existing.level = merge_levels(existing.level, level);
            })
            .or_insert(CoverageCandidate {
                kind,
                level,
                explicit_unknown,
                mixed_kinds: false,
            });
    }
}

/// Deferred sites that share their kind, level, and walks resolve alike, so they are kept
/// once with a count. Walks are stored once and referred to by index.
#[derive(Default)]
struct DeferredSites {
    walks: FxHashMap<DeferredWalk, usize>,
    spans: FxHashMap<(CoverageSiteKind, CoverageLevel, Box<[usize]>), usize>,
}

impl DeferredSites {
    fn add(&mut self, span: DeferredSpan) {
        let mut ids: Vec<usize> = span
            .walks
            .into_iter()
            .map(|walk| {
                let next = self.walks.len();
                *self.walks.entry(walk).or_insert(next)
            })
            .collect();
        ids.sort_unstable();
        *self
            .spans
            .entry((span.kind, span.level, ids.into_boxed_slice()))
            .or_default() += 1;
    }
}

struct WaitingSite {
    first_pass: SiteAt,
    /// The same site in a replay of its method body.
    replayed: Vec<DeferredSpan>,
}

#[derive(Default)]
pub struct CoverageAccumulator {
    analyzed_files: usize,
    unresolved_constants: Vec<ConstantName>,
    deferred_sites: DeferredSites,
    /// The sites of each file that hold a block value waiting for a definition.
    waiting_sites: FxHashMap<String, Vec<WaitingSite>>,
    declarations: CoverageCounts,
    references: CoverageCounts,
    by_kind: BTreeMap<CoverageSiteKind, CoverageCounts>,
}

impl CoverageAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Consume the compact per-file coverage counters. This deliberately takes
    /// them out of the regular analysis snapshot before the registry merge so
    /// a coverage scan does not retain a second copy of every source site.
    pub fn add_file(&mut self, file_path: &str, snapshot: &mut FileAnalysisSnapshot) {
        let Some(file) = snapshot.coverage.take() else {
            return;
        };
        if !file.waiting_sites.is_empty() {
            let waiting = file
                .waiting_sites
                .into_iter()
                .map(|first_pass| WaitingSite {
                    first_pass,
                    replayed: Vec::new(),
                });
            self.waiting_sites
                .entry(file_path.to_string())
                .or_default()
                .extend(waiting);
        }
        self.analyzed_files = self.analyzed_files.saturating_add(1);
        self.references.merge(&file.references);
        for (kind, counts) in file.by_kind {
            self.by_kind.entry(kind).or_default().merge(&counts);
        }
        self.unresolved_constants.extend(file.unresolved_constants);
        for span in file.deferred_sites {
            self.deferred_sites.add(span);
        }
    }

    /// Keeps what a replay of a method body in `file_path` found at the sites that waited for
    /// a block value. The other sites of the body stay as the first pass graded them: there
    /// the replay reads its file with less than the merged workspace knows.
    pub fn add_replayed_sites(&mut self, file_path: &str, replayed: ReplayedSites) {
        let Some(waiting) = self.waiting_sites.get_mut(file_path) else {
            return;
        };
        for SiteAt { span, site } in replayed.sites {
            if let Some(waiting) = waiting.iter_mut().find(|waiting| {
                waiting.first_pass.span == span && waiting.first_pass.site.kind == site.kind
            }) {
                waiting.replayed.push(site);
            }
        }
    }

    /// Grade the sites a file could not settle on its own against the merged workspace, so
    /// each counts the type hover shows there. A site only moves up.
    pub fn resolve_references(
        &mut self,
        registry: &TypeRegistry,
        pool: Option<&rayon::ThreadPool>,
    ) {
        self.resolve_constant_references(registry);
        self.resolve_waiting_references(registry);
        self.resolve_deferred_references(registry, pool);
    }

    /// A site that waited for a block value counts as typed when a replay of its body typed
    /// it. Otherwise it is graded like any deferred site.
    fn resolve_waiting_references(&mut self, registry: &TypeRegistry) {
        let _memos = crate::registry::ResolutionMemoGuard::enter();
        for (_, sites) in std::mem::take(&mut self.waiting_sites) {
            for WaitingSite {
                first_pass,
                replayed,
            } in sites
            {
                let typed = replayed.iter().any(|site| {
                    site.level == CoverageLevel::Typed
                        || site
                            .walks
                            .iter()
                            .any(|walk| walk.level(registry) == CoverageLevel::Typed)
                });
                let site = first_pass.site;
                if !typed {
                    self.deferred_sites.add(site);
                    continue;
                }
                self.references.promote(site.level, CoverageLevel::Typed, 1);
                self.by_kind.entry(site.kind).or_default().promote(
                    site.level,
                    CoverageLevel::Typed,
                    1,
                );
            }
        }
    }

    fn resolve_deferred_references(
        &mut self,
        registry: &TypeRegistry,
        pool: Option<&rayon::ThreadPool>,
    ) {
        let DeferredSites { walks, spans } = std::mem::take(&mut self.deferred_sites);
        let mut walks: Vec<(DeferredWalk, usize)> = walks.into_iter().collect();
        walks.sort_unstable_by_key(|(_, id)| *id);
        // The registry does not change here, so each worker keeps its memos across walks.
        let grade = || -> Vec<CoverageLevel> {
            walks
                .par_iter()
                .map_init(
                    crate::registry::ResolutionMemoGuard::enter,
                    |_memos, (walk, _)| walk.level(registry),
                )
                .collect()
        };
        let walk_levels = match pool {
            Some(pool) => pool.install(grade),
            None => grade(),
        };
        drop(walks);
        for ((kind, level, ids), count) in spans {
            let resolved = ids.iter().map(|id| walk_levels[*id]).max().unwrap_or(level);
            if resolved <= level {
                continue;
            }
            self.references.promote(level, resolved, count);
            self.by_kind
                .entry(kind)
                .or_default()
                .promote(level, resolved, count);
        }
    }

    fn resolve_constant_references(&mut self, registry: &TypeRegistry) {
        for constant in std::mem::take(&mut self.unresolved_constants) {
            let level = workspace_constant_level(registry, &constant);
            if level == CoverageLevel::Unknown {
                continue;
            }
            self.references.promote(CoverageLevel::Unknown, level, 1);
            self.by_kind
                .entry(CoverageSiteKind::ConstantReference)
                .or_default()
                .promote(CoverageLevel::Unknown, level, 1);
        }
    }

    pub fn add_declarations(&mut self, registry: &TypeRegistry) {
        for class_name in registry.user_defined_class_names() {
            let Some(data) = registry.class_data_for(&class_name) else {
                continue;
            };

            for method in &data.methods {
                // The same methods the RBS output prints.
                if method.origin.is_rbs_file_source() {
                    continue;
                }
                let signature = registry.lookup_method_sig_exact(
                    &class_name,
                    method.name.as_ref(),
                    method.is_singleton,
                );

                for index in 0..method.param_infos.len() {
                    let level = signature
                        .as_ref()
                        .and_then(|signature| signature.params.get(index))
                        .map(|param| type_level(&param.param_type, &class_name, true))
                        .unwrap_or(CoverageLevel::Unknown);
                    self.add_site(CoverageSiteKind::MethodParameter, level);
                }

                let level = signature
                    .as_ref()
                    .map(|signature| type_level(&signature.return_type, &class_name, true))
                    .unwrap_or(CoverageLevel::Unknown);
                self.add_site(CoverageSiteKind::MethodReturn, level);
            }

            for types in data.ivars.values() {
                let level = types
                    .iter()
                    .map(|ty| type_level(ty, &class_name, false))
                    .reduce(merge_levels)
                    .unwrap_or(CoverageLevel::Untyped);
                self.add_site(CoverageSiteKind::InstanceVariable, level);
            }
        }
    }

    pub fn report(&self, discovered_files: usize) -> CoverageReport {
        let by_kind = self
            .by_kind
            .iter()
            .map(|(kind, counts)| {
                (
                    kind.as_str().to_string(),
                    CoverageStats::from_counts(counts.clone()),
                )
            })
            .collect();

        CoverageReport {
            schema_version: COVERAGE_SCHEMA_VERSION,
            files: CoverageFileCounts {
                discovered: discovered_files,
                analyzed: self.analyzed_files,
            },
            declarations: CoverageStats::from_counts(self.declarations.clone()),
            references: CoverageStats::from_counts(self.references.clone()),
            by_kind,
        }
    }

    fn add_site(&mut self, kind: CoverageSiteKind, level: CoverageLevel) {
        self.declarations.add(level);
        self.by_kind.entry(kind).or_default().add(level);
    }
}

fn workspace_constant_level(registry: &TypeRegistry, constant: &ConstantName) -> CoverageLevel {
    let name = constant.name.as_str();
    let (bare, scopes): (&str, Vec<&str>) = match name.strip_prefix("::") {
        Some(bare) => (bare, vec![""]),
        None => {
            let mut scopes = Vec::new();
            let mut scope = constant.class_context.trim_scope_prefix();
            while !scope.is_empty() {
                scopes.push(scope);
                scope = scope.rfind_scope_sep().map_or("", |idx| &scope[..idx]);
            }
            scopes.push("");
            (name, scopes)
        }
    };
    for scope in scopes {
        let full = if scope.is_empty() {
            bare.to_string()
        } else {
            crate::sym::join_scope(scope, bare)
        };
        if registry.class_data_for(&full).is_some() {
            return CoverageLevel::Typed;
        }
        let (owner, last) = full.rsplit_once("::").unwrap_or(("Object", full.as_str()));
        if let Some(ty) = registry.lookup_constant_through_ancestors(owner, last)
            && !matches!(ty, Type::Untyped | Type::Todo)
        {
            return type_level(&ty, &constant.class_context, false);
        }
    }
    CoverageLevel::Unknown
}

fn method_call_level(
    receiver_type: &Type,
    result_type: &Type,
    class_context: &str,
    in_method: bool,
) -> CoverageLevel {
    match type_level(receiver_type, class_context, in_method) {
        CoverageLevel::Typed => type_level(result_type, class_context, in_method),
        CoverageLevel::Unknown | CoverageLevel::Untyped => CoverageLevel::Unknown,
    }
}

fn type_level(ty: &Type, class_context: &str, in_method: bool) -> CoverageLevel {
    match ty {
        Type::Untyped
        | Type::Todo
        | Type::BlockReturnRef
        | Type::TruthyProjection(_)
        | Type::FalsyProjection(_)
        | Type::NonNilProjection(_)
        | Type::OrWriteReader(_)
        | Type::DeferredSafeNavigation(..)
        | Type::SafeNavigationReceiver => CoverageLevel::Untyped,
        Type::ParamRef(_) | Type::KeywordParamRef(_) => {
            if in_method {
                CoverageLevel::Untyped
            } else {
                CoverageLevel::Unknown
            }
        }
        Type::IvarRef(_) | Type::GlobalVariableRef(_) => {
            if class_context.is_empty() {
                CoverageLevel::Unknown
            } else {
                CoverageLevel::Untyped
            }
        }
        Type::MethodReturnRef(owner, _) => {
            if owner.is_empty() || is_unknown_name(owner.as_ref()) {
                CoverageLevel::Unknown
            } else {
                CoverageLevel::Untyped
            }
        }
        Type::BlockCallRef(call, _) => type_level(call, class_context, in_method),
        Type::ReceiverMethodRef(receiver, _) => {
            match type_level(receiver, class_context, in_method) {
                CoverageLevel::Unknown => CoverageLevel::Unknown,
                CoverageLevel::Untyped | CoverageLevel::Typed => CoverageLevel::Untyped,
            }
        }
        Type::Class(name) | Type::Singleton(name) => {
            if name.is_empty() || is_unknown_name(name.as_ref()) {
                CoverageLevel::Unknown
            } else {
                CoverageLevel::Typed
            }
        }
        Type::Intersection(parts) | Type::Union(parts) | Type::Tuple(parts) => parts
            .iter()
            .map(|part| type_level(part, class_context, in_method))
            .fold(CoverageLevel::Typed, merge_levels),
        Type::Array(Some(inner)) => type_level(inner, class_context, in_method),
        Type::Array(None) => CoverageLevel::Typed,
        Type::Hash(key, value) => [key.as_deref(), value.as_deref()]
            .into_iter()
            .flatten()
            .map(|part| type_level(part, class_context, in_method))
            .fold(CoverageLevel::Typed, merge_levels),
        Type::Record(fields) => fields
            .iter()
            .map(|field| type_level(&field.value, class_context, in_method))
            .fold(CoverageLevel::Typed, merge_levels),
        Type::Proc(proc_type) => type_level(&proc_type.return_type, class_context, in_method),
        Type::Generic { base, args } => {
            if base.is_empty() || is_unknown_name(base.as_ref()) {
                CoverageLevel::Unknown
            } else {
                args.iter()
                    .map(|arg| type_level(arg, class_context, in_method))
                    .fold(CoverageLevel::Typed, merge_levels)
            }
        }
        Type::PatternIndexRef(subject, _)
        | Type::PatternRestRef(subject)
        | Type::PatternTrailingRef(subject, _)
        | Type::BlockYieldRef(subject, _)
        | Type::PatternKeyRef(subject, _)
        | Type::PatternKeyRestRef(subject, _)
        | Type::SplatRef(subject) => match type_level(subject, class_context, in_method) {
            CoverageLevel::Unknown => CoverageLevel::Unknown,
            CoverageLevel::Untyped | CoverageLevel::Typed => CoverageLevel::Untyped,
        },
        Type::LiteralInteger(_)
        | Type::LiteralFloat(_)
        | Type::LiteralString(_)
        | Type::LiteralSymbol(_)
        | Type::Integer
        | Type::Float
        | Type::String
        | Type::Symbol
        | Type::Bool
        | Type::True
        | Type::False
        | Type::Nil
        | Type::Void
        | Type::Top
        | Type::Bot
        | Type::SelfType
        | Type::InstanceType => CoverageLevel::Typed,
    }
}

fn merge_levels(left: CoverageLevel, right: CoverageLevel) -> CoverageLevel {
    match (left, right) {
        (CoverageLevel::Unknown, _) | (_, CoverageLevel::Unknown) => CoverageLevel::Unknown,
        (CoverageLevel::Untyped, _) | (_, CoverageLevel::Untyped) => CoverageLevel::Untyped,
        _ => CoverageLevel::Typed,
    }
}

fn site_kind_priority(kind: CoverageSiteKind) -> u8 {
    match kind {
        CoverageSiteKind::ConstantReference => 3,
        CoverageSiteKind::MethodCall => 2,
        CoverageSiteKind::Value => 1,
        CoverageSiteKind::MethodParameter
        | CoverageSiteKind::MethodReturn
        | CoverageSiteKind::InstanceVariable => 0,
    }
}

fn is_unknown_name(name: &str) -> bool {
    name == "Unknown" || name.starts_with("Unknown::")
}

fn looks_like_constant_reference(name: &str) -> bool {
    name.rsplit("::")
        .next()
        .and_then(|segment| segment.chars().next())
        .is_some_and(char::is_uppercase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::hover::HoverSnapshot;

    fn make_snapshot(start: usize, end: usize, target: HoverTarget) -> HoverSnapshot {
        HoverSnapshot {
            start,
            end,
            name: String::new(),
            target,
            class_context: "Object".to_string(),
            method_context: Some("main".to_string()),
            method_context_singleton_dispatch: None,
        }
    }

    fn snapshot_file(snapshots: impl IntoIterator<Item = HoverSnapshot>) -> FileAnalysisSnapshot {
        let mut recorder = CoverageRecorder::default();
        for snapshot in snapshots {
            recorder.record_hover_snapshot(snapshot);
        }
        let mut file = FileAnalysisSnapshot::empty();
        file.coverage = Some(recorder.finish());
        file
    }

    #[test]
    fn type_level_classifies_nested_and_deferred_types() {
        assert_eq!(
            type_level(&Type::String, "Object", false),
            CoverageLevel::Typed
        );
        assert_eq!(
            type_level(&Type::Untyped, "Object", false),
            CoverageLevel::Untyped
        );
        assert_eq!(
            type_level(&Type::Array(Some(Box::new(Type::Untyped))), "Object", false),
            CoverageLevel::Untyped
        );
        assert_eq!(
            type_level(
                &Type::Generic {
                    base: "Array".into(),
                    args: vec![Type::Class("Unknown".into())].into(),
                },
                "Object",
                false,
            ),
            CoverageLevel::Unknown
        );
        assert_eq!(
            type_level(&Type::ParamRef(0), "Object", true),
            CoverageLevel::Untyped
        );
    }

    #[test]
    fn unknown_receiver_makes_a_method_call_unknown() {
        let snapshot = make_snapshot(
            0,
            1,
            HoverTarget::MethodCall {
                receiver_type: Type::Untyped,
                result_type: Type::String,
                has_block: false,
                safe_navigation: false,
                singleton_dispatch: false,
                respond_to_guards: Vec::new(),
            },
        );
        let mut recorder = CoverageRecorder::default();
        recorder.record_hover_snapshot(snapshot);
        let file = recorder.finish();
        assert_eq!(file.references.unknown, 1);
        assert_eq!(file.by_kind[&CoverageSiteKind::MethodCall].unknown, 1);
    }

    #[test]
    fn unknown_sites_win_when_spans_are_merged() {
        let mut recorder = CoverageRecorder::default();
        recorder.record_hover_snapshot(make_snapshot(0, 1, HoverTarget::Value(Type::String)));
        recorder.record_hover_snapshot(make_snapshot(0, 1, HoverTarget::Value(Type::Untyped)));
        recorder.record_unresolved_constant_site(UnresolvedConstantSite {
            start: 0,
            end: 1,
            name: "Unknown".to_string(),
            class_context: "Object".to_string(),
        });

        let file = recorder.finish();
        assert_eq!(file.references.total, 1);
        assert_eq!(file.references.unknown, 1);
        assert_eq!(file.references.typed, 0);
        assert_eq!(file.references.untyped, 0);
    }

    #[test]
    fn repeated_walks_of_a_site_count_the_typed_walk() {
        let call = |receiver_type| HoverTarget::MethodCall {
            receiver_type,
            result_type: Type::String,
            has_block: false,
            safe_navigation: false,
            singleton_dispatch: false,
            respond_to_guards: Vec::new(),
        };
        let mut recorder = CoverageRecorder::default();
        recorder.record_hover_snapshot(make_snapshot(0, 1, HoverTarget::Value(Type::Untyped)));
        recorder.record_hover_snapshot(make_snapshot(0, 1, HoverTarget::Value(Type::Integer)));
        recorder.record_hover_snapshot(make_snapshot(2, 3, call(Type::Integer)));
        recorder.record_hover_snapshot(make_snapshot(2, 3, call(Type::Untyped)));

        let file = recorder.finish();
        assert_eq!(file.references.total, 2);
        assert_eq!(file.references.typed, 2);
    }

    #[test]
    fn report_exposes_typed_and_tracking_rates() {
        let mut snapshot = snapshot_file([
            make_snapshot(0, 1, HoverTarget::Value(Type::String)),
            make_snapshot(1, 2, HoverTarget::Value(Type::Integer)),
            make_snapshot(2, 3, HoverTarget::Value(Type::Untyped)),
        ]);
        let mut recorder = CoverageRecorder::default();
        recorder.record_unresolved_constant_site(UnresolvedConstantSite {
            start: 3,
            end: 4,
            name: "Missing".to_string(),
            class_context: "Object".to_string(),
        });
        let mut file = recorder.finish();
        let values = snapshot.coverage.take().expect("coverage file");
        file.references.merge(&values.references);
        for (kind, counts) in values.by_kind {
            file.by_kind.entry(kind).or_default().merge(&counts);
        }
        snapshot.coverage = Some(file);

        let mut accumulator = CoverageAccumulator::new();
        accumulator.add_file("a.rb", &mut snapshot);
        let report = accumulator.report(1);
        assert_eq!(
            report.references.counts,
            CoverageCounts {
                total: 4,
                typed: 2,
                untyped: 1,
                unknown: 1,
            }
        );
        assert_eq!(report.references.type_coverage_percent, 50.0);
        assert_eq!(report.references.tracking_coverage_percent, 75.0);
    }

    fn call(receiver_type: Type, result_type: Type) -> HoverTarget {
        HoverTarget::MethodCall {
            receiver_type,
            result_type,
            has_block: false,
            safe_navigation: false,
            singleton_dispatch: false,
            respond_to_guards: Vec::new(),
        }
    }

    fn worker_registry() -> TypeRegistry {
        let mut registry = TypeRegistry::new();
        registry.add_method_def(
            "Worker",
            crate::registry::MethodDef {
                name: Sym::new("state"),
                param_infos: Vec::new(),
                raw_return_type: Type::String,
                sorbet_modifier_comments: Vec::new(),
                rbs_annotated: false,
                origin: crate::types::MethodOrigin::RubySource,
                attr_ivar: None,
                is_singleton: false,
                rbs_method_types: Default::default(),
                extra_overloads: Vec::new(),
                loc: None,
            },
        );
        registry
    }

    fn resolved_references(
        snapshots: impl IntoIterator<Item = HoverSnapshot>,
        registry: &TypeRegistry,
    ) -> CoverageReport {
        let mut file = snapshot_file(snapshots);
        let mut accumulator = CoverageAccumulator::new();
        accumulator.add_file("a.rb", &mut file);
        accumulator.resolve_references(registry, None);
        accumulator.report(1)
    }

    fn worker_state() -> Type {
        Type::MethodReturnRef("Worker".into(), "state".into())
    }

    #[test]
    fn deferred_calls_count_the_resolved_return() {
        let worker = || Type::Class("Worker".into());
        let report = resolved_references(
            [
                make_snapshot(0, 1, call(worker(), worker_state())),
                make_snapshot(
                    2,
                    3,
                    call(
                        worker_state(),
                        Type::ReceiverMethodRef(Box::new(worker_state()), "size".into()),
                    ),
                ),
                make_snapshot(4, 5, HoverTarget::Value(worker_state())),
            ],
            &worker_registry(),
        );
        assert_eq!(report.references.counts.typed, 3);
        assert_eq!(report.by_kind["method_call"].counts.typed, 2);
        assert_eq!(report.by_kind["value"].counts.typed, 1);
    }

    #[test]
    fn deferred_sites_that_stay_unresolved_keep_their_level() {
        let missing = Type::MethodReturnRef("Worker".into(), "missing".into());
        let report = resolved_references(
            [
                make_snapshot(0, 1, call(Type::Class("Worker".into()), missing.clone())),
                make_snapshot(
                    2,
                    3,
                    call(
                        missing.clone(),
                        Type::ReceiverMethodRef(Box::new(missing), "size".into()),
                    ),
                ),
            ],
            &worker_registry(),
        );
        assert_eq!(report.references.counts.typed, 0);
        assert_eq!(report.references.counts.untyped, 1);
        assert_eq!(report.references.counts.unknown, 1);
    }

    #[test]
    fn replayed_sites_type_only_the_sites_that_waited_for_a_block_value() {
        let block_value = || {
            Type::BlockYieldRef(
                Box::new(Type::MethodReturnRef("Worker".into(), "missing".into())),
                false,
            )
        };
        let split = || Type::ReceiverMethodRef(Box::new(block_value()), "split".into());
        let missing = || Type::MethodReturnRef("Worker".into(), "missing".into());
        let mut file = snapshot_file([
            make_snapshot(0, 1, HoverTarget::Value(split())),
            make_snapshot(2, 3, HoverTarget::Value(split())),
            make_snapshot(4, 5, HoverTarget::Value(missing())),
        ]);
        let mut replay = CoverageRecorder::default();
        replay.record_hover_snapshot(make_snapshot(0, 1, HoverTarget::Value(Type::String)));
        replay.record_hover_snapshot(make_snapshot(2, 3, HoverTarget::Value(Type::Untyped)));
        replay.record_hover_snapshot(make_snapshot(4, 5, HoverTarget::Value(Type::String)));

        let mut accumulator = CoverageAccumulator::new();
        accumulator.add_file("a.rb", &mut file);
        accumulator.add_replayed_sites("a.rb", replay.finish_replayed());
        accumulator.resolve_references(&worker_registry(), None);
        let report = accumulator.report(1);
        // Only the first site both waited for a block value and got a type from the replay.
        assert_eq!(report.references.counts.typed, 1);
        assert_eq!(report.references.counts.untyped, 2);
    }

    #[test]
    fn only_sites_that_can_move_up_are_kept() {
        let mut recorder = CoverageRecorder::default();
        recorder.record_hover_snapshot(make_snapshot(
            0,
            1,
            call(Type::Class("Worker".into()), Type::String),
        ));
        recorder.record_hover_snapshot(make_snapshot(
            2,
            3,
            call(Type::Class("Worker".into()), worker_state()),
        ));
        recorder.record_hover_snapshot(make_snapshot(
            2,
            3,
            call(Type::Class("Worker".into()), Type::String),
        ));
        recorder.record_hover_snapshot(make_snapshot(4, 5, call(Type::Untyped, worker_state())));
        let file = recorder.finish();
        assert!(file.deferred_sites.is_empty());
        assert_eq!(file.references.typed, 2);
        assert_eq!(file.references.unknown, 1);
    }
}
