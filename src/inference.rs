//! Type inference over Ruby source. `InferenceEngine` keeps its state here; its methods live in
//! topical child modules, described in the `inference/` section of `docs/architecture.md`.

use crate::prism_compat::LocationExt;
use crate::rbs::ir as rbs_ir;
use crate::sym::NamePath;
use crate::types::MethodOrigin;
use crate::types::Sym;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use ruby_prism::{Node, ParseResult};

use crate::project::{DslActivation, DslLibrary, RailsVersion, RubyVersion};
use crate::rbs::import::{convert_imported_rbs_type, type_to_rbs_type};
use crate::rbs::inline::{
    InlineAssertion, InlineAssertionComment, RbsComment, RbsParamAnnotation, RbsShorthandResult,
    find_inline_assertion_for_node, parse_rbs_inline_type_annotation_with_aliases,
    parse_rbs_param_annotation_with_aliases, parse_rbs_return_annotation_with_aliases,
    parse_rbs_shorthand, parse_rbs_shorthand_with_aliases,
};
use crate::rbs::stdlib_loader::LazyRbsLoader;
use crate::registry::argument_binding::{self, ArgumentRules, ProcKind};
use crate::registry::{
    BlockFlowSummary, BodyFact, BodyFactRecord, CallSite, CallSiteCallerContext, ClassData,
    ConstantAlias, DefineMethodMacro, KeywordArgTypes, LiteralBranchedDef, MacroNamePart,
    MethodBlockMeta, MethodBodySummary, MethodDef, MixinKind, ParamDependentBody, ParamFlow,
    ParamInfo, ParamReplayRequest, ParamReplayResult, PendingScopedTypeRef, ReferenceCall,
    TypeRegistry, Visibility,
};
use crate::sorbet::annotations::{
    extract_sig_source, find_method_annotations, sig_source_return_type, sig_sources_to_rbs_lines,
};
use crate::sorbet::comments::{
    SorbetSelfBindComment, find_sorbet_modifier_comments, find_sorbet_self_bind_for_statement,
    parse_requires_ancestor_modifier,
};
use crate::sorbet::rbi::LazyRbiLoader;
use crate::types::{
    CallableKind, HoverBlockSig, MethodSig, NamespaceAliasKind, Param, ParamKind, ProcLiteralId,
    ProcType, RecordField, RecordKey, SharedPath, SourceLocation, SplatElements, Type,
};

mod annotations;
mod array_element_flow;
mod block_flow;
mod builtins;
mod calls;
mod class_loading;
mod collect;
mod constants;
mod deps;
mod dsl_patterns;
mod expr;
mod finalize;
mod flow;
mod hash_key_flow;
pub(crate) mod hover;
mod hover_snapshots;
mod local_map;
mod macro_forwarding;
mod method_surface;
mod method_tables;
mod narrowing;
mod node_guard;
mod param_flow;
mod passes;
mod plugins;
mod rails_dsl;
mod rbs;
mod rbs_types;
mod receiver_attr_flow;
mod refinements;
mod ruby_dsl;
mod scope;
mod self_effects;
mod setup;
mod snapshot;
mod source_location;
mod splat_flow;
mod variables;

use block_flow::LiteralArg;
use hover::{
    ArgCheckArg, ArgCheckSite, HoverBlockShape, HoverSnapshot, HoverTarget, MissingRecordKeySite,
    UnresolvedConstantSite,
};
use local_map::LocalMap;
use node_guard::InferNodeGuard;
pub use node_guard::set_infer_node_fuel_budget;
pub(crate) use plugins::{
    AccessorCall, builtin_plugin_manifests, class_body_accessor_call, defines_methods,
};
pub(crate) use scope::Scope;
use scope::{CorrelatedWorlds, ExceptionEntry, merge_identical_scope_maps, union_jump_locals};
use self_effects::{SelfFactEffect, SelfWriteSummaries, SelfWrites};
use snapshot::DiagnosticReplayMeta;
pub(crate) use snapshot::{
    ArgumentTypeMismatch, ExperimentalDiagnostic, MethodCallDiagnosticSites, MethodReturnSite,
    MethodReturnTypeMismatch, StaticSiteDiagnostic, UnresolvedConstant, UnresolvedMethodCall,
};
pub use snapshot::{FileAnalysisSnapshot, FileFacts, HoverIndex};
use source_location::{offset_to_location, offset_to_location_from};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DynamicNamespaceKind {
    Class,
    Module,
}

/// How an explicit receiver relates to a private method that a call would resolve to.
enum PrivateReach {
    None,
    Raises,
    DefinedElsewhere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaticLookupMatch {
    Always,
    Maybe,
    Never,
}

/// An in-place change of an ivar: its name and the values before and after.
type IvarMutation = (String, Option<Type>, Type);

#[derive(Clone, Debug, Default)]
struct ActionGuards {
    callbacks: Vec<String>,
    methods: Vec<String>,
}

struct CaseModuleNameNarrowing {
    local_name: String,
    members: Vec<Type>,
    indices_by_name: HashMap<String, Vec<usize>>,
    active: Vec<bool>,
    remaining: usize,
    enabled: bool,
}

impl CaseModuleNameNarrowing {
    fn new(local_name: String, receiver_type: Type) -> Option<Self> {
        let members = match receiver_type {
            Type::Union(parts) => parts,
            member => vec![member],
        };
        let mut indices_by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, member) in members.iter().enumerate() {
            let Type::Singleton(name) = member else {
                return None;
            };
            indices_by_name
                .entry(name.to_string())
                .or_default()
                .push(index);
        }
        let remaining = members.len();
        Some(Self {
            local_name,
            active: vec![true; remaining],
            members,
            indices_by_name,
            remaining,
            enabled: true,
        })
    }

    fn narrow_branch(
        &mut self,
        when_node: &ruby_prism::WhenNode<'_>,
        literal_narrowing_safe: bool,
        branch_reachable: bool,
    ) -> Option<Type> {
        if !self.enabled {
            return None;
        }
        if !literal_narrowing_safe
            || when_node
                .conditions()
                .iter()
                .any(|condition| !matches!(condition, Node::StringNode { .. }))
        {
            self.enabled &= !branch_reachable;
            return None;
        }

        let mut matched = Vec::new();
        for condition in when_node.conditions().iter() {
            let string = condition.as_string_node()?;
            let name = String::from_utf8_lossy(string.unescaped());
            if let Some(indices) = self.indices_by_name.get(name.as_ref()) {
                for &index in indices {
                    if self.active[index] {
                        self.active[index] = false;
                        self.remaining -= 1;
                        matched.push(self.members[index].clone());
                    }
                }
            }
        }
        Some(if matched.is_empty() {
            Type::Bot
        } else {
            Type::from_type_vec(matched)
        })
    }

    fn remaining_type(&self) -> Type {
        if self.remaining == 0 {
            Type::Bot
        } else {
            Type::from_type_vec(
                self.members
                    .iter()
                    .zip(&self.active)
                    .filter(|(_, active)| **active)
                    .map(|(member, _)| member.clone())
                    .collect(),
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StaticArraySliceSelection {
    Element(Option<usize>),
    Many(Option<Vec<usize>>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StaticRegexpCaptures {
    count: usize,
    names: Vec<String>,
}

/// A narrowing target: either a local variable, an instance variable, or a no-arg self
/// method (e.g. an AR attribute reader / memoize reader).
#[derive(Clone, PartialEq, Eq)]
enum NarrowSubject {
    Local(String),
    Ivar(String),
    SelfMethod(String),
    /// A read keyed by its source: a constant index with a literal key (`ENV["TOKEN"]`), or an
    /// attribute reader on a local (`uri.host`).
    SourceRead(String),
    /// A hash index read on a local or `@ivar` with a static key (`opts[:name]`).
    HashKey(String, Type),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ArrayGuardKey {
    Local(String),
    HashValues(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrimitiveFlowKind {
    Integer,
    Float,
    String,
    Symbol,
    Boolean,
    Nil,
}

fn primitive_flow_kind(ty: &Type) -> Option<PrimitiveFlowKind> {
    match ty {
        Type::Integer | Type::LiteralInteger(_) => Some(PrimitiveFlowKind::Integer),
        Type::Float | Type::LiteralFloat(_) => Some(PrimitiveFlowKind::Float),
        Type::String | Type::LiteralString(_) => Some(PrimitiveFlowKind::String),
        Type::Symbol | Type::LiteralSymbol(_) => Some(PrimitiveFlowKind::Symbol),
        Type::Bool | Type::True | Type::False => Some(PrimitiveFlowKind::Boolean),
        Type::Nil => Some(PrimitiveFlowKind::Nil),
        _ => None,
    }
}

fn is_stable_primitive_flow_type(ty: &Type) -> bool {
    match ty {
        Type::Union(parts) => !parts.is_empty() && parts.iter().all(is_stable_primitive_flow_type),
        _ => primitive_flow_kind(ty).is_some(),
    }
}

fn primitive_flow_types_may_overlap(left: &Type, right: &Type) -> bool {
    match (left, right) {
        (Type::Union(parts), other) | (other, Type::Union(parts)) => parts
            .iter()
            .any(|part| primitive_flow_types_may_overlap(part, other)),
        (Type::LiteralInteger(left), Type::LiteralInteger(right)) => left == right,
        (Type::LiteralString(left), Type::LiteralString(right)) => left == right,
        (Type::LiteralSymbol(left), Type::LiteralSymbol(right)) => left == right,
        (Type::True, Type::False) | (Type::False, Type::True) => false,
        _ => match (primitive_flow_kind(left), primitive_flow_kind(right)) {
            (Some(left), Some(right)) => left == right,
            _ => true,
        },
    }
}

fn has_disjoint_primitive_flow_types(left: &Type, right: &Type) -> bool {
    is_stable_primitive_flow_type(left)
        && is_stable_primitive_flow_type(right)
        && !primitive_flow_types_may_overlap(left, right)
}

/// The fact key of a read like `ENV["TOKEN"]`: a constant receiver indexed by one literal key.
fn const_index_fact_key(node: &Node<'_>) -> Option<String> {
    let call = node.as_call_node()?;
    if call.name().as_slice() != b"[]" || call.block().is_some() || call.is_safe_navigation() {
        return None;
    }
    let receiver = call.receiver()?;
    if !matches!(
        receiver,
        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
    ) {
        return None;
    }
    let arguments: Vec<_> = call.arguments()?.arguments().iter().collect();
    let [key] = arguments.as_slice() else {
        return None;
    };
    if !matches!(
        key,
        Node::StringNode { .. } | Node::SymbolNode { .. } | Node::IntegerNode { .. }
    ) {
        return None;
    }
    Some(String::from_utf8_lossy(node.location().as_slice()).to_string())
}

/// `local.reader`: a call with no arguments or block on a local, keyed by its source.
fn local_reader_fact_key(node: &Node<'_>) -> Option<String> {
    let call = node.as_call_node()?;
    if call.arguments().is_some() || call.block().is_some() || call.is_safe_navigation() {
        return None;
    }
    let receiver = call.receiver()?.as_local_variable_read_node()?;
    Some(format!(
        "{}.{}",
        String::from_utf8_lossy(receiver.name().as_slice()),
        String::from_utf8_lossy(call.name().as_slice())
    ))
}

/// `name` or `self.name` with no arguments or block: both read the same self method, so they
/// share narrowing subjects and self facts.
fn is_self_reader_call(call: &ruby_prism::CallNode<'_>) -> bool {
    call.arguments().is_none()
        && call.block().is_none()
        && match call.receiver() {
            None => true,
            Some(Node::SelfNode { .. }) => call.call_operator_loc().is_some(),
            Some(_) => false,
        }
}

/// `recorded_breaks`: the scope holds this loop's `break` types, so statement-level ones are
/// accounted for. `nexts_leave`: reaching the predicate again could end the loop.
#[derive(Clone, Copy)]
struct LoopExitQuery {
    recorded_breaks: bool,
    nexts_leave: bool,
}

impl LoopExitQuery {
    fn finds(self, node: &Node<'_>) -> bool {
        let mut scan = LoopExitScan {
            found: false,
            nexts_leave: self.nexts_leave,
        };
        ruby_prism::Visit::visit(&mut scan, node);
        scan.found
    }
}

/// Finds `break`/`next` bound to the enclosing loop, without entering scopes that rebind them.
struct LoopExitScan {
    found: bool,
    nexts_leave: bool,
}

impl<'pr> ruby_prism::Visit<'pr> for LoopExitScan {
    fn visit_break_node(&mut self, _node: &ruby_prism::BreakNode<'pr>) {
        self.found = true;
    }

    fn visit_next_node(&mut self, _node: &ruby_prism::NextNode<'pr>) {
        self.found |= self.nexts_leave;
    }

    fn visit_while_node(&mut self, node: &ruby_prism::WhileNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.predicate());
    }

    fn visit_until_node(&mut self, node: &ruby_prism::UntilNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.predicate());
    }

    fn visit_for_node(&mut self, node: &ruby_prism::ForNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.collection());
    }

    fn visit_block_node(&mut self, _node: &ruby_prism::BlockNode<'pr>) {}

    fn visit_lambda_node(&mut self, _node: &ruby_prism::LambdaNode<'pr>) {}

    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}

    fn visit_class_node(&mut self, _node: &ruby_prism::ClassNode<'pr>) {}

    fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}

    fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConditionOutcome {
    Truthy,
    Falsy,
    Either,
}

impl ConditionOutcome {
    fn negated(self) -> Self {
        match self {
            Self::Truthy => Self::Falsy,
            Self::Falsy => Self::Truthy,
            Self::Either => Self::Either,
        }
    }
}

/// The key of an index write; `slice` marks `a[start, length] = v` and `a[range] = v`.
struct CollectedCallArgs {
    positional: Vec<Type>,
    keywords: HashMap<String, Type>,
    keyword_rest_shape: Option<Box<Type>>,
    open_splat: Option<u16>,
}

/// What processing one statement found.
struct ProcessedStatement {
    exits: bool,
    /// What the statement does to facts on self once it ends.
    deferred_effect: Option<SelfFactEffect>,
    /// The statement's value, when processing inferred it.
    value: Option<Type>,
    /// A reader whose value the statement's writer stored, with the type it reads.
    stored_reader: Option<(String, Type)>,
}

struct IndexWriteKey<'n, 'pr> {
    node: &'n Node<'pr>,
    slice: bool,
    // The key's type when the caller already inferred it.
    known_type: Option<Type>,
}

struct CondNarrowing {
    subject: NarrowSubject,
    then_ty: Option<Type>,
    else_ty: Option<Type>,
}

struct AndAssignmentProjection {
    local_name: String,
    then_ty: Type,
    else_ty: Type,
    truthiness: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NumericStepKind {
    Integer,
    Float,
    Numeric,
}

struct EnumeratorBlockFallback<'ctx, 'src> {
    class_name: &'ctx str,
    block: &'ctx ruby_prism::BlockNode<'src>,
    call_node: &'ctx ruby_prism::CallNode<'src>,
    receiver_class: &'ctx str,
    receiver_type: &'ctx Type,
    rbs_overloads: &'ctx [RbsMethodTypeWithOwner],
    call_arg_types: &'ctx [Type],
    call_kw_arg_types: &'ctx HashMap<String, Type>,
    base_type_vars: &'ctx HashMap<String, Type>,
    parse_result: &'ctx ParseResult<'src>,
    scope: &'ctx Scope,
}

#[derive(Clone, Debug)]
struct RbsBlockCallSeed {
    param_types: Vec<Type>,
    keyword_param_types: RbsBlockKeywordParamTypes,
    self_type: Option<Type>,
}

#[derive(Clone, Debug, Default)]
struct RbsBlockKeywordParamTypes {
    named: HashMap<String, Type>,
    rest: Option<Type>,
}

#[derive(Clone, Debug)]
struct RbsMethodTypeWithOwner {
    owner_class: String,
    method_type: rbs_ir::MethodType,
}

struct StaticDispatchCallSiteTarget<'ctx> {
    class_name: &'ctx str,
    method_names: &'ctx [String],
    method_is_singleton: bool,
}

struct StaticConstLookupCall<'ctx, 'src> {
    method_name: &'ctx str,
    args: &'ctx [Node<'src>],
    const_name_arg_idx: usize,
    owner: &'ctx str,
    class_context: &'ctx str,
    parse_result: &'ctx ParseResult<'src>,
    scope: &'ctx Scope,
}

#[derive(Clone, Debug)]
pub(crate) enum DefinitionLookupTarget {
    Source(SourceLocation),
    Constant {
        owner: String,
        name: String,
    },
    TypeDefinition(Type),
    MethodCall {
        receiver_type: Type,
        method_name: String,
    },
    MethodDefinition {
        owner_type: Type,
        method_name: String,
        is_singleton: bool,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct DefinitionSnapshot {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) target: DefinitionLookupTarget,
}

#[derive(Clone, Debug)]
struct PendingConstantDefinitionSnapshot {
    start: usize,
    end: usize,
    path: String,
    class_context: String,
    ty: Type,
}

pub(crate) use rbs::convert_rbs_type;

/// Keyed by owner, method, singleton, literal arguments, and whether `when` arms are selected. An
/// entry holds the def it came from, so a redefinition misses.
type LiteralBlockFlowMemo = HashMap<
    (String, String, bool, Vec<Option<LiteralArg>>, bool),
    (Arc<LiteralBranchedDef>, BlockFlowSummary),
>;

#[derive(Debug, Clone)]
struct DeferredMethodBody {
    class_name: String,
    is_singleton: bool,
    start_offset: usize,
    has_existing_defer_reason: bool,
    /// Methods it passes its own block to that were not typed yet.
    late_block_forwards: Vec<(String, String, bool)>,
    has_case_class_dispatch: bool,
    has_super_call: bool,
    unresolved_block_receivers: Option<DeferredBlockReceiverCandidates>,
}

struct SourcePredicateEffect {
    def_loc: SourceLocation,
    truthy_params: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
struct DeferredBlockReceiverCandidates {
    first: Option<Type>,
    additional: Vec<Type>,
}

impl DeferredBlockReceiverCandidates {
    fn insert(&mut self, receiver: &Type) {
        if let Some(first) = self.first.as_ref() {
            if first == receiver || self.additional.contains(receiver) {
                return;
            }
            self.additional.push(receiver.clone());
        } else {
            self.first = Some(receiver.clone());
        }
    }

    fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    fn iter(&self) -> impl Iterator<Item = &Type> {
        self.first.iter().chain(self.additional.iter())
    }
}

/// A block call with an RBS signature is walked once without and once with the declared
/// parameter types. Nested calls follow the enclosing walk, which keeps both views of every
/// node and keeps the walk count linear in the nesting depth.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockPassChain {
    Open,
    Unbound,
    Bound,
}

#[derive(Default)]
struct ActiveMethodBody {
    /// Parameters whose derived receivers had a call keep no arguments or block, so only a
    /// replay with the callers' types can type those calls.
    shape_lost_params: Vec<usize>,
    shape_lost_keywords: Vec<Sym>,
    /// The calls on references to methods that lost their arguments or block.
    shape_lost_on_references: Vec<ReferenceCall>,
    unresolved_block_receivers: DeferredBlockReceiverCandidates,
    has_case_class_dispatch: bool,
    has_super_call: bool,
    has_source_predicate_call: bool,
    suppressed_call_sites: Vec<(String, CallSite)>,
    /// The call sites and ivar writes recorded with a block value waiting for a definition.
    block_value_facts: Vec<BodyFact>,
    /// The call sites and ivar writes of a replay that records its facts.
    replayed_facts: Option<Vec<BodyFact>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SourceCallContext {
    start_offset: usize,
    in_method_body: bool,
}

/// Method name -> (owner, singleton, feature) for methods a required stdlib feature adds.
type StdlibFeatureExtensions = FxHashMap<String, Vec<(String, bool, String)>>;

struct SuspendedObservations {
    hover: bool,
    coverage: Option<crate::coverage::CoverageRecorder>,
}

pub struct InferenceEngine<'a> {
    registry: TypeRegistry,
    constants: HashMap<String, Type>,
    constant_name_sequences: HashMap<String, Vec<String>>,
    lazy_loader: Option<&'a LazyRbsLoader>,
    lazy_rbi_loader: Option<&'a LazyRbiLoader>,
    merged_stdlib_classes: FxHashSet<String>,
    required_stdlib_features: Vec<String>,
    required_stdlib_feature_loads: Vec<(String, usize)>,
    method_required_stdlib_feature_loads: Vec<(usize, usize, String, usize)>,
    active_source_call: Option<SourceCallContext>,
    stdlib_feature_extensions: StdlibFeatureExtensions,
    /// Bare constant reads that did not resolve; a constant write whose value saw one is re-inferred after collection.
    unresolved_constant_reads: usize,
    /// Pending constant writes by start offset, with the scope seen at the write.
    pending_constant_writes: FxHashMap<usize, Scope>,
    pending_constant_names: FxHashSet<String>,
    /// Instance variables a call read before any method wrote them, per class. Methods that
    /// read them are inferred again after the class body.
    late_ivar_reads: FxHashSet<(String, String)>,
    external_rbs: Option<&'a TypeRegistry>,
    merged_external_classes: FxHashSet<String>,
    /// The classes and modules whose bodies this source has, when another source may replace a
    /// column accessor (see `forget_column_accessors_replaced_elsewhere`).
    source_class_bodies: Option<FxHashSet<String>>,
    /// Read when a method may be `void` by convention.
    value_used_self_calls: std::cell::RefCell<Option<flow::ValueUsedSelfCalls>>,
    /// How many class declarations were merged in from stdlib or external RBS on demand. An
    /// inference that saw this change may resolve more when it runs again.
    class_loads: usize,
    /// Classes whose ancestor walk last changed nothing, valid while the registry's classes
    /// stay at `ancestor_walk_memo_generation`: walking them again would change nothing.
    ancestor_walk_memo: FxHashSet<String>,
    ancestor_walk_memo_generation: u64,
    ancestry_query_memo: std::cell::RefCell<rails_dsl::AncestryQueryMemo>,
    file_path: Option<SharedPath>,
    project_root: Option<PathBuf>,
    record_hover_snapshots: bool,
    block_pass_chain: BlockPassChain,
    in_discarded_block_walk: bool,
    value_walked_blocks: FxHashSet<usize>,
    /// Blocks of calls whose receiver is still unknown or deferred, so the value walk did not
    /// enter them.
    unwalked_receiver_blocks: FxHashSet<usize>,
    self_write_summaries: SelfWriteSummaries,
    unbound_block_return: Option<Type>,
    record_annotated_method_body_hover_snapshots: bool,
    analyzing_rbi_declaration: bool,
    var_snapshots: Vec<HoverSnapshot>,
    /// First-walk call snapshots that hover replaced with typed block-walk ones.
    /// `missing_method` still checks these, so the hover upgrade does not change diagnostics.
    first_walk_call_snapshots: Vec<HoverSnapshot>,
    coverage_recorder: Option<crate::coverage::CoverageRecorder>,
    /// Method body statements being walked, and the return of a blockless call once a
    /// `return x unless block_given?` guard in them is reached.
    blockless_return_capture: Option<(usize, Option<Type>)>,
    /// Argument types of `call` on a proc parameter of the method body being typed.
    proc_param_calls: Option<Vec<(usize, Vec<Type>)>>,
    /// Methods the body being typed passes its own block to before their return is known.
    late_block_forwards: Vec<(String, String, bool)>,
    /// In-place ivar changes each method made in its first walk, as (ivar, before, after), so a
    /// replay starts from the value before them instead of applying them twice.
    ivar_mutations_by_method: HashMap<(String, String), Vec<IvarMutation>>,
    replaying_method_body: bool,
    /// Typing the block of a `define_method` template: implicit self calls stay references to
    /// the owner, since the class that calls the macro answers them.
    inferring_macro_template: bool,
    /// Start offsets of the `define_method` calls that the class method being typed always
    /// runs: top-level statements of its body.
    macro_define_method_offsets: Vec<usize>,
    /// Block parameter offsets whose block gets each step's yielded values as separate
    /// arguments (`each_with_index.map { |x| }`).
    separate_yield_block_params: HashSet<usize>,
    param_dependent_bodies: Vec<ParamDependentBody>,
    /// A CLI replay types only these method bodies; the others take their first pass
    /// return from the merged registry.
    replay_bodies: Option<(HashSet<usize>, &'a TypeRegistry)>,
    /// Per controller, the unconditional `before_action` callbacks that halt unless a self
    /// method is truthy, and those methods.
    action_guards: HashMap<String, ActionGuards>,
    definition_snapshots: Vec<DefinitionSnapshot>,
    pending_constant_definition_snapshots: Vec<PendingConstantDefinitionSnapshot>,
    arg_check_sites: Vec<ArgCheckSite>,
    arg_check_site_index: FxHashMap<(usize, usize), Vec<usize>>,
    arg_check_site_index_len: usize,
    method_return_sites: Vec<MethodReturnSite>,
    unresolved_constant_sites: Vec<UnresolvedConstantSite>,
    missing_record_key_sites: Vec<MissingRecordKeySite>,
    file_deps: crate::dep_graph::FileDeps,
    rails_mode: bool,
    dsl_activation: DslActivation,
    ruby_version: Option<RubyVersion>,
    rails_version: Option<RailsVersion>,
    with_options_stack: Vec<crate::inference::rails_dsl::AssociationOptions>,
    inline_assertion_comments: Vec<InlineAssertionComment>,
    self_bind_comments: Vec<SorbetSelfBindComment>,
    deferred_method_bodies: Vec<DeferredMethodBody>,
    /// Source ranges of blocks given to `gsub` / `scan` style calls with a regexp literal, and
    /// the mask of capture groups that hold a String inside them (`None` when interpolated).
    regexp_block_captures: Vec<(usize, usize, Option<u64>)>,
    /// Call sites a deferred body held back for its replay, keyed by the def's start offset.
    suppressed_body_call_sites: BTreeMap<usize, Vec<(String, CallSite)>>,
    /// The call sites and ivar writes of each replayed body that records its facts, keyed by
    /// the def's start offset.
    replayed_body_facts: HashMap<usize, Vec<BodyFact>>,
    /// A replay that records a body's facts also grades its reference sites for coverage.
    grades_replayed_sites: bool,
    replayed_body_sites: HashMap<usize, crate::coverage::ReplayedSites>,
    active_method_body: Option<ActiveMethodBody>,
    active_loop_entry_scopes: Option<HashMap<usize, Scope>>,
    module_function_mirrors: Vec<(String, String)>,
    refinement_methods: HashMap<String, HashMap<String, LocalSingletonMethod>>,
    refinement_modules: HashMap<String, Vec<String>>,
    refinement_uses: Vec<(usize, Vec<String>)>,
    active_refinements: HashSet<String>,
    class_variables: HashMap<(String, String), Vec<Type>>,
    global_variables: HashMap<String, Vec<Type>>,
    singleton_ivars: HashMap<(String, String), Vec<Type>>,
    context_free_type_cache: HashMap<(usize, usize, u8), Type>,
    receiver_ref_memo_scratch: FxHashMap<(Type, bool), Type>,
    receiver_ref_visiting_scratch: FxHashSet<(Type, bool)>,
    class_comment_index: Option<Vec<(usize, std::string::String)>>,
    pub(crate) universal_singleton_tail_preloaded: bool,
    collecting_concern_included: bool,
    // Concrete param types during re-infer would otherwise merge each receiver's mixin closure.
    suppress_external_merge: bool,
    /// A CLI replay of calls on references loads the classes this file does not declare from
    /// the merged registry, as the files that declare them left them.
    replay_loads_workspace_classes: bool,
    replay_workspace_classes: FxHashSet<String>,
    case_when_narrowing_enabled: bool,
    source_base_case_equality_override: bool,
    /// Source of each `===` defined in this file, reparsed when a call site asks how it narrows.
    source_case_equality_defs: HashMap<(String, bool), Arc<str>>,
    /// Instance predicates defined in this file, keyed by owner and name: the def location and
    /// the parameter indexes a truthy result proves truthy. `None` once redefined.
    source_predicate_effects: HashMap<(String, String), Option<SourcePredicateEffect>>,
    source_predicate_narrowing_enabled: bool,
    /// Defs whose bodies call a source predicate, inferred again after collection.
    source_predicate_callers: FxHashSet<usize>,
    literal_block_flows: LiteralBlockFlowMemo,
    // Lives as long as this per-file engine; re-inferring a literal replaces its entry.
    proc_literals: FxHashMap<ProcLiteralId, Arc<ProcSignature>>,
    proc_literal_nonce: std::num::NonZeroU32,
    pending_proc_call_writes: Option<PendingProcCallWrites>,
    in_source_case_equality_guard: bool,
    /// Full analysis re-infers bodies, so first-pass ParamRef call sites are skipped.
    /// Compact/CLI snapshots have no re-infer and must keep those sites.
    defer_unresolved_body_call_sites: bool,
    track_deferred_block_receiver_bodies: bool,
    read_settled_ivars: bool,
    bare_super_target_returns: FxHashMap<(String, String, bool), Type>,
    replayed_callee_names: FxHashSet<String>,
    suppress_body_call_sites: bool,
    receiver_type_override: Option<(usize, usize, Type)>,
    /// The call currently dispatched for observation after a local flow fact decided its type.
    local_fact_dispatch_span: Option<(usize, usize)>,
    /// Argument expressions (start, end, inferred) of the calls whose early dispatch stages
    /// are running. Each entry of `argument_watch_frames` is where one call's expressions
    /// start and the address of its source.
    argument_watch: Vec<(usize, usize, bool)>,
    argument_watch_frames: Vec<(usize, usize)>,
    dispatching_typed_receiver_arm: bool,
    /// Enclosing `class`/`module` names that are not part of the current FQN
    /// (`class ::Bar` inside `module Foo`).
    lexical_parent_stack: Vec<String>,
    /// Namespaces named only by a compact `class A::B::C` path. Ruby's cref
    /// chain skips them, so bare constants are not looked up there.
    lexical_skipped_scopes: Vec<String>,
    /// Nesting owner for bare constants / relative `class` names. Set while
    /// collecting a `Class.new` / `Module.new` block (those do not push a cref).
    current_cref: Option<String>,
    singleton_constants: HashMap<(String, String), Type>,
    looking_up_singleton_constants_of: Option<String>,
    cvar_owner_override: Option<String>,
    global_variable_aliases: HashMap<String, String>,
    method_body_contexts: HashMap<usize, MethodBodyContext>,
    class_instance_ivar_writes: HashMap<String, HashMap<String, HashSet<String>>>,
    top_level_scope: Scope,
}

struct MethodCollectionOptions {
    sig_sources: Option<Vec<String>>,
    annotation_anchor_offset: Option<usize>,
    force_singleton: bool,
    singleton_class_constants: bool,
    cvar_owner: Option<String>,
}

#[derive(Clone)]
struct MethodBodyContext {
    lexical_parents: Vec<String>,
    lexical_skipped_scopes: Vec<String>,
    singleton_constants_owner: Option<String>,
    cvar_owner: Option<String>,
}

impl Default for InferenceEngine<'_> {
    fn default() -> Self {
        Self::new()
    }
}

struct CaseWhenClassTarget {
    name: String,
    exact: bool,
}

/// A call to a known target class, for deciding its caller context.
struct TargetedCallSite<'a> {
    target_class: &'a str,
    method_name: &'a str,
    method_is_singleton: bool,
    caller_class: &'a str,
    scope: &'a Scope,
    arg_types: &'a [Type],
    keyword_arg_types: &'a HashMap<String, Type>,
    block: &'a Option<HoverBlockSig>,
}

enum SuperCallArguments {
    SameAsCaller,
    Bound {
        positional: Vec<Type>,
        keywords: HashMap<String, Type>,
    },
}

/// A source proc literal's parameters, kept beside its `Type::Proc` so equal types still dedupe.
#[derive(Debug)]
struct ProcSignature {
    /// The class whose body or method holds the literal.
    owner: Sym,
    kind: ProcKind,
    params: Box<[ParamInfo]>,
    captured_writes: Option<CapturedLocalWrites>,
}

/// Outer locals a proc literal's body assigns. The names only mean the same locals inside the
/// method that defined the literal, so a call applies them there alone.
#[derive(Debug)]
struct CapturedLocalWrites {
    class_name: Sym,
    method_name: Option<Sym>,
    writes: Box<[(String, Type)]>,
}

/// Captured writes bound by the latest proc call, applied once its statement finishes.
struct PendingProcCallWrites {
    call_location: (usize, usize),
    writes: Vec<(String, Type)>,
}

struct ProcLiteral<'src> {
    start: usize,
    params: Option<Node<'src>>,
    body: Option<Node<'src>>,
    kind: ProcKind,
    // Records parameter hovers from the calls of the local or constant this literal is bound to.
    hover_call_start: Option<usize>,
}

struct ClassBodyCollectionOptions {
    in_singleton_class: bool,
    class_body_scope: Scope,
    conditional: bool,
    singleton_depth: u8,
}

impl ClassBodyCollectionOptions {
    fn new(in_singleton_class: bool, mut class_body_scope: Scope) -> Self {
        // `self` in a class body is the class, and bare calls dispatch on it.
        class_body_scope.singleton_dispatch = true;
        class_body_scope.class_body_self = true;
        Self {
            in_singleton_class,
            class_body_scope,
            conditional: false,
            singleton_depth: if in_singleton_class { 1 } else { 0 },
        }
    }

    fn in_conditional(mut self) -> Self {
        self.conditional = true;
        self
    }

    fn with_singleton_depth(mut self, singleton_depth: u8) -> Self {
        self.singleton_depth = singleton_depth;
        self.in_singleton_class = singleton_depth > 0;
        self
    }
}

struct StaticEvalCollectionOptions<'a> {
    in_singleton_class: bool,
    class_body_scope: &'a Scope,
    allow_implicit_receiver: bool,
}

struct StaticDefinitionTarget {
    owner: String,
    in_singleton_class: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum AliasTarget {
    Local(String),
    Ivar(String),
    Constant { owner: String, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RuntimeFact {
    Thread { value: Type },
    Fiber { first_resume: Type },
    Queue { element: Option<Type> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalSingletonMethod {
    param_infos: Vec<ParamInfo>,
    raw_return_type: Type,
}

#[derive(Debug, Default)]
struct BodyScanSummary {
    yields: bool,
    block_param_written: bool,
    /// The body passes its own block on to a call that gives it values.
    forwards_block: bool,
    yield_param_types: Vec<Vec<Type>>,
}

impl BodyScanSummary {
    fn add_yielded_types(&mut self, arg_types: Vec<Type>) {
        if self.yield_param_types.len() < arg_types.len() {
            self.yield_param_types
                .resize_with(arg_types.len(), Vec::new);
        }
        for (idx, ty) in arg_types.into_iter().enumerate() {
            Type::merge_into_vec(&mut self.yield_param_types[idx], ty);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IterationCardinality {
    Never,
    Maybe,
    AtLeastOnce,
}

type RbsRelationCache = HashMap<(usize, Type), bool>;

impl<'a> InferenceEngine<'a> {
    const MAX_PRECISE_SCOPE_MERGE_LOCALS: usize = 64;
    /// Guards pathological branch chains; past it, locals join without path correlation.
    const MAX_CORRELATED_WORLDS: usize = 32;
    const MAX_PRECISE_RECORD_LITERAL_FIELDS: usize = 64;
    const MAX_INTERPOLATED_LITERAL_VARIANTS: usize = 128;
    const MAX_EXACT_LITERAL_STRING_BYTES: usize = 4096;
    const MAX_DSL_BINDINGS: usize = 128;
}

#[cfg(test)]
mod tests;
