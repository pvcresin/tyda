use crate::rbs::ir as rbs_ir;
use crate::sym::NamePath;
use crate::types::MethodOrigin;
use crate::types::Sym;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

thread_local! {
    static RESOLVE_DEPTH: Cell<usize> = const { Cell::new(0) };
    // attr-reader resolution recurses mutually; a depth guard alone can't bound the branching and causes CPU hangs, so cut it off via `visiting`.
    static ATTR_READER_VISITING: std::cell::RefCell<HashSet<(String, String, bool)>> =
        std::cell::RefCell::new(HashSet::new());
}

thread_local! {
    // worklist: the only dependency for slot re-evaluation is the (owner class, method name) return types read during this round.
    static RETURN_TYPE_READS: std::cell::RefCell<Option<FxHashSet<(Sym, Sym)>>> =
        const { std::cell::RefCell::new(None) };
}

/// `owner_class` must be the class whose `class_data` entry was physically read, not a logical/inherited owner.
fn note_return_type_read(owner_class: impl Into<Sym>, method_name: impl Into<Sym>) {
    let (owner_class, method_name) = (owner_class.into(), method_name.into());
    if crate::trace::enabled() {
        crate::trace::record_body_read(owner_class, method_name);
    }
    RETURN_TYPE_READS.with(|cell| {
        if let Some(set) = cell.borrow_mut().as_mut() {
            set.insert((owner_class, method_name));
        }
    });
}

const MAX_RESOLVE_DEPTH: usize = 64;
const MAX_EXACT_ANCESTOR_CHAIN_LENGTH: usize = 64;

struct ResolveDepthGuard;

impl ResolveDepthGuard {
    fn enter() -> Option<Self> {
        RESOLVE_DEPTH.with(|d| {
            let current = d.get();
            if current >= MAX_RESOLVE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::ResolveDepth);
                None
            } else {
                d.set(current + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for ResolveDepthGuard {
    fn drop(&mut self) {
        RESOLVE_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct AttrReaderVisitGuard {
    key: (String, String, bool),
}

impl AttrReaderVisitGuard {
    fn enter(class_name: &str, ivar_name: &str, is_singleton: bool) -> Option<Self> {
        let key = (class_name.to_string(), ivar_name.to_string(), is_singleton);
        let inserted = ATTR_READER_VISITING.with(|cell| cell.borrow_mut().insert(key.clone()));
        if inserted { Some(Self { key }) } else { None }
    }
}

impl Drop for AttrReaderVisitGuard {
    fn drop(&mut self) {
        ATTR_READER_VISITING.with(|cell| {
            cell.borrow_mut().remove(&self.key);
        });
    }
}

thread_local! {
    // A caller argument read while checking a return can reach the same check again (`x = f(x)`).
    static RETURNED_ARGUMENT_CHECKS: std::cell::RefCell<FxHashSet<(Sym, Sym)>> =
        std::cell::RefCell::new(FxHashSet::default());
}

thread_local! {
    // ivar type inference from `initialize` also recurses mutually via a separate path, so cut it off via `visiting`.
    static ATTR_INIT_VISITING: std::cell::RefCell<HashSet<(String, String)>> =
        std::cell::RefCell::new(HashSet::new());
    static ATTR_WRITER_CALL_SITE_VISITING: std::cell::RefCell<HashSet<(String, String)>> =
        std::cell::RefCell::new(HashSet::new());
}

struct AttrInitVisitGuard {
    key: (String, String),
}

impl AttrInitVisitGuard {
    fn enter(class_name: &str, ivar_name: &str) -> Option<Self> {
        let key = (class_name.to_string(), ivar_name.to_string());
        let inserted = ATTR_INIT_VISITING.with(|cell| cell.borrow_mut().insert(key.clone()));
        if inserted { Some(Self { key }) } else { None }
    }
}

impl Drop for AttrInitVisitGuard {
    fn drop(&mut self) {
        ATTR_INIT_VISITING.with(|cell| {
            cell.borrow_mut().remove(&self.key);
        });
    }
}

struct AttrWriterCallSiteVisitGuard {
    key: (String, String),
}

impl AttrWriterCallSiteVisitGuard {
    fn enter(class_name: &str, writer_name: &str) -> Option<Self> {
        let key = (class_name.to_string(), writer_name.to_string());
        let inserted =
            ATTR_WRITER_CALL_SITE_VISITING.with(|cell| cell.borrow_mut().insert(key.clone()));
        inserted.then_some(Self { key })
    }
}

impl Drop for AttrWriterCallSiteVisitGuard {
    fn drop(&mut self) {
        ATTR_WRITER_CALL_SITE_VISITING.with(|cell| {
            cell.borrow_mut().remove(&self.key);
        });
    }
}

thread_local! {
    // prewarm solver: the param table only reads the cache and records dependencies (nested resolve would cause missed wake-ups and nondeterminism).
    static PARAM_TABLE_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PARAM_TABLE_READS: std::cell::RefCell<Option<FxHashSet<(SharedName, SharedName, bool)>>> =
        const { std::cell::RefCell::new(None) };
    // deferred hop memo: shares recomputation for the same (class, singleton, type) (avoids branching explosion when evaluating hubs).
    static DEFERRED_HOP_MEMO: std::cell::RefCell<Option<DeferredHopMemo>> =
        const { std::cell::RefCell::new(None) };
    // Lives with the hop memo: the parameters a caller class passes only unknown arguments for.
    static RETURNED_ARGUMENT_MEMO: std::cell::RefCell<Option<ReturnedArgumentMemo>> =
        const { std::cell::RefCell::new(None) };
}

type ReturnedArgumentMemo = FxHashMap<(Sym, Sym, Sym, bool), Vec<String>>;

type DeferredHopMemo = FxHashMap<Arc<DeferredKey>, Type>;
type DeferredMemo = FxHashMap<Arc<DeferredKey>, Type>;

/// Types being resolved, each with the receiver calls found to lead back to it.
#[derive(Default)]
struct DeferredVisiting {
    active: FxHashMap<Arc<DeferredKey>, Vec<Type>>,
    /// The receiver call whose method return is about to be resolved.
    entering_call: Option<Type>,
    back_edges: usize,
}

/// Key for the deferred-ref memo and its `visiting` set. Both maps are probed with the
/// same key, and the `Type` component is a whole subtree, so the hash is computed once
/// at construction and each map op only walks the type when hashes collide. `Arc` keeps
/// the shared key out of a second deep clone for the `visiting` insert.
#[derive(Debug)]
struct DeferredKey {
    hash: u64,
    class_name: SharedName,
    singleton_context: bool,
    ty: Type,
}

impl DeferredKey {
    fn new(class_name: SharedName, singleton_context: bool, ty: Type) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        class_name.hash(&mut hasher);
        singleton_context.hash(&mut hasher);
        ty.hash(&mut hasher);
        Self {
            hash: hasher.finish(),
            class_name,
            singleton_context,
            ty,
        }
    }
}

impl PartialEq for DeferredKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.singleton_context == other.singleton_context
            && self.class_name == other.class_name
            && self.ty == other.ty
    }
}

impl Eq for DeferredKey {}

impl std::hash::Hash for DeferredKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

fn note_param_table_read(key: (SharedName, SharedName, bool)) {
    PARAM_TABLE_READS.with(|cell| {
        if let Some(set) = cell.borrow_mut().as_mut() {
            set.insert(key);
        }
    });
}

struct ParamTableScope;

impl ParamTableScope {
    fn enter() -> Self {
        PARAM_TABLE_MODE.with(|cell| cell.set(true));
        PARAM_TABLE_READS.with(|cell| {
            *cell.borrow_mut() = Some(FxHashSet::default());
        });
        DEFERRED_HOP_MEMO.with(|cell| {
            *cell.borrow_mut() = Some(FxHashMap::default());
        });
        RETURNED_ARGUMENT_MEMO.with(|cell| {
            *cell.borrow_mut() = Some(FxHashMap::default());
        });
        Self
    }

    fn take_reads() -> Vec<(SharedName, SharedName, bool)> {
        PARAM_TABLE_READS.with(|cell| {
            cell.borrow_mut()
                .take()
                .map(|set| set.into_iter().collect())
                .unwrap_or_default()
        })
    }
}

impl Drop for ParamTableScope {
    fn drop(&mut self) {
        PARAM_TABLE_MODE.with(|cell| cell.set(false));
        PARAM_TABLE_READS.with(|cell| {
            *cell.borrow_mut() = None;
        });
        DEFERRED_HOP_MEMO.with(|cell| {
            *cell.borrow_mut() = None;
        });
        RETURNED_ARGUMENT_MEMO.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

struct DeferredHopMemoScope {
    installed: bool,
}

/// Keeps the resolution memos for a run of reads against a registry that does not change,
/// such as computing every replay request.
pub(crate) struct ResolutionMemoGuard {
    _caller_ctx: CallerCtxMemoScope,
    _deferred_hop: DeferredHopMemoScope,
}

impl ResolutionMemoGuard {
    pub(crate) fn enter() -> Self {
        Self {
            _caller_ctx: CallerCtxMemoScope::enter(),
            _deferred_hop: DeferredHopMemoScope::enter(),
        }
    }
}

impl DeferredHopMemoScope {
    fn enter() -> Self {
        let installed = DEFERRED_HOP_MEMO.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(FxHashMap::default());
                true
            } else {
                false
            }
        });
        if installed {
            RETURNED_ARGUMENT_MEMO.with(|cell| {
                *cell.borrow_mut() = Some(FxHashMap::default());
            });
        }
        Self { installed }
    }
}

impl Drop for DeferredHopMemoScope {
    fn drop(&mut self) {
        if self.installed {
            DEFERRED_HOP_MEMO.with(|cell| {
                *cell.borrow_mut() = None;
            });
            RETURNED_ARGUMENT_MEMO.with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }
}

/// The one parameter of a caller that a call-site argument reads.
#[derive(Clone, Copy)]
enum ParamSelector<'a> {
    Positional(usize),
    Keyword(&'a str),
}

type CallerCtxMemoKey = (SharedName, SharedName, bool, Type);

thread_local! {
    // caller-context memo: avoids re-resolving the same (caller, arg type) combo in dense graphs.
    static CALLER_CTX_MEMO: std::cell::RefCell<Option<FxHashMap<CallerCtxMemoKey, Type>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) struct CallerCtxMemoScope {
    installed: bool,
}

impl CallerCtxMemoScope {
    pub(crate) fn enter() -> Self {
        let installed = CALLER_CTX_MEMO.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(FxHashMap::default());
                true
            } else {
                false
            }
        });
        Self { installed }
    }
}

impl Drop for CallerCtxMemoScope {
    fn drop(&mut self) {
        if self.installed {
            CALLER_CTX_MEMO.with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }
}

pub(crate) mod argument_binding;
mod class_deps;
mod class_table;
mod external_types;
mod file_local;
mod includer_dsl;
mod keyword_args;
pub mod knowledge_precedence;
mod method_surface;
mod module_self_class;
mod output;
mod stdlib_returns;

pub use keyword_args::KeywordArgTypes;

pub use external_types::{PreparedClassPool, PreparedStdlibMerge};
pub use file_local::MethodBodySummary;

#[derive(Debug, Default, Clone, Copy)]
pub struct RegistryBreakdownTotals {
    pub class_count: usize,
    pub method_count: usize,
    pub method_index_count: usize,
    pub constant_count: usize,
    pub ivar_count: usize,
    pub singleton_ivar_count: usize,
    pub class_variable_count: usize,
    pub call_site_count: usize,
    pub mixin_count: usize,
    pub undefined_method_count: usize,
    pub annotated_param_count: usize,
    pub param_count: usize,
    pub rbs_overload_count: usize,
    pub method_block_meta_count: usize,
    pub name_pool_count: usize,
    pub type_alias_count: usize,
    pub global_variable_count: usize,
}

use crate::types::{
    ClassInfo, ConstantSig, HoverBlockSig, MethodAliasSig, MethodSig, NamespaceAliasKind,
    OverloadSig, Param, ParamKind, RecordField, RecordKey, SharedName, SharedPath, SourceLocation,
    SplatToA, Type,
};

/// A source method whose body called a method with arguments or a block on a receiver it could
/// not type: one derived from a parameter, or a reference to a method another file defines. The
/// CLI keeps such a call without its arguments or block, so it replays the body once the
/// callers' types and the other files are known.
#[derive(Clone, Debug)]
pub struct ParamDependentBody {
    pub owner: Sym,
    pub method: Sym,
    pub is_singleton: bool,
    pub def_offset: usize,
    /// The positional parameters whose calls lost their arguments or block.
    pub positional: Vec<usize>,
    /// The keyword parameters whose calls lost their arguments or block.
    pub keywords: Vec<Sym>,
    /// The calls on method references that lost their arguments or block.
    pub reference_calls: Vec<ReferenceCall>,
    /// The call sites and ivar writes the body recorded with a block value that waits for a
    /// definition.
    pub block_value_facts: Vec<BodyFact>,
}

/// A call site or an ivar write that a method body recorded, with the source span of the call
/// or the write.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyFact {
    pub span: (usize, usize),
    pub record: BodyFactRecord,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BodyFactRecord {
    CallSite {
        class_name: Sym,
        site: CallSite,
    },
    IvarWrite {
        class_name: Sym,
        ivar: Sym,
        value: Type,
    },
}

impl BodyFact {
    /// Both facts come from the same source site and are about the same method or ivar.
    pub(crate) fn is_same_site(&self, other: &BodyFact) -> bool {
        if self.span != other.span {
            return false;
        }
        match (&self.record, &other.record) {
            (
                BodyFactRecord::CallSite { class_name, site },
                BodyFactRecord::CallSite {
                    class_name: other_class,
                    site: other_site,
                },
            ) => {
                class_name == other_class
                    && site.method_name == other_site.method_name
                    && site.method_is_singleton == other_site.method_is_singleton
            }
            (
                BodyFactRecord::IvarWrite {
                    class_name, ivar, ..
                },
                BodyFactRecord::IvarWrite {
                    class_name: other_class,
                    ivar: other_ivar,
                    ..
                },
            ) => class_name == other_class && ivar == other_ivar,
            _ => false,
        }
    }

    pub(crate) fn for_each_type(&self, f: &mut impl FnMut(&Type)) {
        match &self.record {
            BodyFactRecord::CallSite { site, .. } => site.for_each_type(f),
            BodyFactRecord::IvarWrite { value, .. } => f(value),
        }
    }

    /// The fact holds a block value that waits for a definition.
    pub(crate) fn holds_block_yield_ref(&self) -> bool {
        let mut found = false;
        self.for_each_type(&mut |ty| found = found || ty.contains_block_yield_ref());
        found
    }
}

/// A call on a method reference that kept no arguments or block.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceCall {
    pub receiver: Type,
    pub method: Sym,
    /// The call already gave `untyped`; otherwise it stayed a reference without its arguments.
    pub untyped: bool,
}

/// A parameter-dependent body to type again with its callers' merged argument types.
#[derive(Clone, Debug)]
pub struct ParamReplayRequest {
    pub body: ParamDependentBody,
    pub positional: Vec<Type>,
    pub keywords: Vec<(SharedName, Type)>,
    /// A call on a reference the merged files type, so the replay reads them.
    pub reads_other_files: bool,
    /// A block value the body waited for is known now, so the replay records again the sites
    /// of `body.block_value_facts`.
    pub records_block_value_facts: bool,
}

/// The values a source method gives its block, and the definition that yields them.
#[derive(Clone, Debug)]
pub(crate) struct SourceMethodYields {
    pub owner: String,
    pub is_singleton: bool,
    pub types: Vec<Type>,
}

/// The new return and block contract of a replayed parameter-dependent body.
#[derive(Clone, Debug)]
pub struct ParamReplayResult {
    pub body: ParamDependentBody,
    pub return_type: Type,
    pub block_meta: Option<MethodBlockMeta>,
    /// What the replay recorded at the sites of `body.block_value_facts`.
    pub block_value_facts: Vec<BodyFact>,
    /// The reference sites of the body as the replay graded them, for a coverage report.
    pub reference_sites: crate::coverage::ReplayedSites,
}

/// Prints each CLI resolution step's time under `TYDA_RESOLUTION_TIMING`.
fn cli_resolution_reporter() -> impl FnMut(&str) {
    let timing = std::env::var_os("TYDA_RESOLUTION_TIMING").is_some();
    let mut stamp = std::time::Instant::now();
    move |label: &str| {
        if timing {
            eprintln!(
                "cli-resolution {label}: {:.3}s",
                stamp.elapsed().as_secs_f64()
            );
        }
        stamp = std::time::Instant::now();
    }
}

/// A part of a method name that a class method passes to `define_method`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacroNamePart {
    Literal(String),
    /// The positional argument at this index, as `to_s` writes it.
    Arg(usize),
}

/// A `define_method` in a class method body, kept so each call of that class method in a class
/// body defines the method there. The block's return reads the block's own parameters as
/// `ParamRef(j)` and the class method's argument `i` as `ParamRef(params.len() + i)`.
#[derive(Debug, Clone, PartialEq)]
pub struct DefineMethodMacro {
    /// The class that defines the class method; its implicit self calls in the block stay
    /// references to this class and move to the class that calls the macro.
    pub owner: Sym,
    pub class_method: Sym,
    pub name: Vec<MacroNamePart>,
    pub params: Vec<ParamInfo>,
    pub return_type: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamInfo {
    pub name: String,
    pub kind: ParamKind,
    pub default_type: Option<Type>,
}

/// How a splatted value answers `to_a`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToAResponse {
    Defined {
        source_defined: bool,
        owner_singleton: bool,
    },
    Missing,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallSiteCallerContext {
    pub class_name: SharedName,
    pub method_name: SharedName,
    pub method_is_singleton: bool,
}

fn call_site_fingerprint(call_site: &CallSite) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    call_site.method_name.hash(&mut hasher);
    call_site.method_is_singleton.hash(&mut hasher);
    call_site.arg_types.hash(&mut hasher);
    let mut keyword_acc: u64 = 0;
    for (name, ty) in call_site.keyword_arg_types.iter() {
        let mut kw_hasher = rustc_hash::FxHasher::default();
        name.hash(&mut kw_hasher);
        ty.hash(&mut kw_hasher);
        keyword_acc ^= kw_hasher.finish();
    }
    keyword_acc.hash(&mut hasher);
    call_site.keyword_rest_shape.hash(&mut hasher);
    call_site.block.hash(&mut hasher);
    call_site.open_splat.hash(&mut hasher);
    call_site.self_call.hash(&mut hasher);
    if let Some(context) = call_site.caller_context.as_deref() {
        context.class_name.hash(&mut hasher);
        context.method_name.hash(&mut hasher);
        context.method_is_singleton.hash(&mut hasher);
    }
    hasher.finish()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    pub method_name: SharedName,
    pub method_is_singleton: bool,
    pub arg_types: Vec<Type>,
    pub keyword_arg_types: KeywordArgTypes,
    // Preserve optional record fields from `**record` for named `**rest` parameters.
    pub keyword_rest_shape: Option<Box<Type>>,
    // `block` only applies to a few sites, so box it to keep `CallSite` small.
    pub block: Option<Box<HoverBlockSig>>,
    // same for `caller_context` (generic param forwarding is rare).
    pub caller_context: Option<Box<CallSiteCallerContext>>,
    // Index in `arg_types` of a splat whose element count is unknown; that entry holds its element type.
    pub open_splat: Option<u16>,
    // The receiver is `self`, so the call dispatches on the runtime class, which may be a subclass.
    pub self_call: bool,
}

type CallSiteCallerContextKey = (SharedName, SharedName, bool);
type CallSiteSummaryKey = (SharedName, bool, Option<CallSiteCallerContextKey>);

/// Call sites merged by summary key, in the order each key was first seen, so the merged sites
/// (and the methods macros define from them) do not depend on hash order.
#[derive(Default)]
struct GroupedCallSites {
    index: HashMap<CallSiteSummaryKey, usize>,
    groups: Vec<CallSiteSummaryAccumulator>,
}

impl GroupedCallSites {
    fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    fn push(&mut self, key: CallSiteSummaryKey, call_site: CallSite) {
        // Whether an argument that waits for a block's definition adds evidence is known only
        // once the definition is, so its site stays apart from the sites it would merge with.
        if call_site
            .arg_types
            .iter()
            .chain(call_site.keyword_arg_types.iter().map(|(_, ty)| ty))
            .any(Type::contains_block_yield_ref)
        {
            self.groups.push(CallSiteSummaryAccumulator::new(call_site));
            return;
        }
        match self.index.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                self.groups[*entry.get()].fold(call_site);
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(self.groups.len());
                self.groups.push(CallSiteSummaryAccumulator::new(call_site));
            }
        }
    }

    fn into_sites(self) -> impl Iterator<Item = CallSite> {
        self.groups
            .into_iter()
            .map(CallSiteSummaryAccumulator::finish)
    }
}

// type slot dedups immediately via a set (avoids the O(n^2) sort+dedup cost and transient bloat for popular methods).
#[derive(Default)]
struct TypeSlotAccumulator {
    parts: rustc_hash::FxHashSet<Type>,
    // exceeding the union cap sticks to untyped regardless of merge order.
    saturated: bool,
    argument: bool,
}

impl TypeSlotAccumulator {
    fn from_type(ty: Type) -> Self {
        let mut acc = Self::default();
        acc.add(ty);
        acc
    }

    fn argument_slot() -> Self {
        Self {
            argument: true,
            ..Self::default()
        }
    }

    fn from_argument(ty: Type) -> Self {
        let mut acc = Self::argument_slot();
        acc.add(ty);
        acc
    }

    fn add(&mut self, ty: Type) {
        if self.saturated {
            return;
        }
        // append_union_parts flattens nested unions and drops Untyped
        // (but keeps the empty signal meaning "call site told us nothing").
        let mut flattened = Vec::new();
        if self.argument {
            Type::append_argument_parts(&mut flattened, ty);
        } else {
            Type::append_union_parts(&mut flattened, ty);
        }
        for part in flattened {
            self.parts.insert(part);
        }
        if self.parts.len() > Type::UNION_CARDINALITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
            self.parts = rustc_hash::FxHashSet::default();
            self.saturated = true;
        }
    }

    fn finish(self) -> Type {
        if self.saturated {
            return Type::Untyped;
        }
        Type::from_type_vec(self.parts.into_iter().collect())
    }
}

struct CallSiteSummaryAccumulator {
    template: CallSite,
    arg_slots: Vec<TypeSlotAccumulator>,
    keyword_slots: HashMap<SharedName, TypeSlotAccumulator>,
    keyword_rest_shape: Option<TypeSlotAccumulator>,
    block_return: Option<TypeSlotAccumulator>,
    block_required: bool,
}

impl CallSiteSummaryAccumulator {
    fn new(mut site: CallSite) -> Self {
        let arg_slots = site
            .arg_types
            .drain(..)
            .map(TypeSlotAccumulator::from_argument)
            .collect();
        let keyword_slots = site
            .keyword_arg_types
            .drain()
            .map(|(name, ty)| (name, TypeSlotAccumulator::from_argument(ty)))
            .collect();
        let keyword_rest_shape = site
            .keyword_rest_shape
            .take()
            .map(|shape| TypeSlotAccumulator::from_type(*shape));
        let (block_return, block_required) = match &mut site.block {
            Some(block) => (
                Some(TypeSlotAccumulator::from_type(std::mem::replace(
                    &mut block.return_type,
                    Type::Untyped,
                ))),
                block.required,
            ),
            None => (None, false),
        };
        Self {
            template: site,
            arg_slots,
            keyword_slots,
            keyword_rest_shape,
            block_return,
            block_required,
        }
    }

    fn fold(&mut self, other: CallSite) {
        if self.arg_slots.len() < other.arg_types.len() {
            // fill missing positional-argument observations as Untyped (i.e. an empty slot).
            self.arg_slots
                .resize_with(other.arg_types.len(), TypeSlotAccumulator::argument_slot);
        }
        for (idx, ty) in other.arg_types.into_iter().enumerate() {
            self.arg_slots[idx].add(ty);
        }
        for (name, ty) in other.keyword_arg_types {
            match self.keyword_slots.entry(name) {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().add(ty);
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(TypeSlotAccumulator::from_argument(ty));
                }
            }
        }
        if let Some(shape) = other.keyword_rest_shape {
            match &mut self.keyword_rest_shape {
                Some(acc) => acc.add(*shape),
                None => self.keyword_rest_shape = Some(TypeSlotAccumulator::from_type(*shape)),
            }
        }
        if let Some(mut other_block) = other.block {
            self.block_required |= other_block.required;
            let other_return = std::mem::replace(&mut other_block.return_type, Type::Untyped);
            match &mut self.block_return {
                Some(acc) => acc.add(other_return),
                None => {
                    // use the params from the call site where `block` was first observed as the template.
                    self.template.block = Some(other_block);
                    self.block_return = Some(TypeSlotAccumulator::from_type(other_return));
                }
            }
        }
    }

    fn finish(self) -> CallSite {
        let mut site = self.template;
        site.arg_types = self
            .arg_slots
            .into_iter()
            .map(TypeSlotAccumulator::finish)
            .collect();
        site.keyword_arg_types = self
            .keyword_slots
            .into_iter()
            .map(|(name, acc)| (name, acc.finish()))
            .collect();
        site.keyword_rest_shape = self.keyword_rest_shape.map(|acc| Box::new(acc.finish()));
        if let (Some(block), Some(acc)) = (&mut site.block, self.block_return) {
            block.return_type = acc.finish();
            block.required = self.block_required;
        }
        site
    }
}

impl std::hash::Hash for CallSite {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.method_name.hash(state);
        self.method_is_singleton.hash(state);
        self.arg_types.hash(state);
        for (key, value) in self.keyword_arg_types.sorted_pairs() {
            key.hash(state);
            value.hash(state);
        }
        self.keyword_rest_shape.hash(state);
        self.block.hash(state);
        self.caller_context.hash(state);
    }
}

/// keeps shared chunks plus an owned tail as a segment list (invariant: same order/content as the old single Vec).
#[derive(Debug, Default, Clone)]
pub struct CallSiteStore {
    head: Option<Box<CallSiteHead>>,

    tail: Vec<CallSite>,
}

#[derive(Debug, Default, Clone)]
struct CallSiteHead {
    segments: Vec<CallSiteSegment>,
    ends: Vec<u32>,
}

#[derive(Debug, Clone)]
enum CallSiteSegment {
    Shared(Arc<[CallSite]>),
    Owned(Vec<CallSite>),
}

impl CallSiteSegment {
    #[inline]
    fn as_slice(&self) -> &[CallSite] {
        match self {
            CallSiteSegment::Shared(chunk) => chunk,
            CallSiteSegment::Owned(sites) => sites,
        }
    }
}

impl CallSiteHead {
    #[inline]
    fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or(0) as usize
    }

    fn push_segment(&mut self, segment: CallSiteSegment) {
        let end = (self.len() + segment.as_slice().len()) as u32;
        self.segments.push(segment);
        self.ends.push(end);
    }
}

impl CallSiteStore {
    #[inline]
    fn head_len(&self) -> usize {
        match &self.head {
            Some(head) => head.len(),
            None => 0,
        }
    }

    #[inline]
    fn head_segments(&self) -> &[CallSiteSegment] {
        match &self.head {
            Some(head) => &head.segments,
            None => &[],
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.head_len() + self.tail.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.tail.is_empty()
    }

    #[inline]
    pub fn iter(&self) -> CallSiteIter<'_> {
        CallSiteIter {
            segments: self.head_segments().iter(),
            current: [].iter(),
            tail: self.tail.iter(),
        }
    }

    #[inline]
    pub fn push(&mut self, site: CallSite) {
        self.tail.push(site);
    }

    pub fn extend(&mut self, sites: impl IntoIterator<Item = CallSite>) {
        self.tail.extend(sites);
    }
    pub fn push_chunk(&mut self, chunk: Arc<[CallSite]>) {
        if chunk.is_empty() {
            return;
        }
        let head = self.head.get_or_insert_with(Default::default);
        if !self.tail.is_empty() {
            let mut run = std::mem::take(&mut self.tail);
            run.shrink_to_fit();
            head.push_segment(CallSiteSegment::Owned(run));
        }
        head.push_segment(CallSiteSegment::Shared(chunk));
    }
    #[inline]
    pub fn get(&self, flat: usize) -> &CallSite {
        let head_len = self.head_len();
        if flat >= head_len {
            return &self.tail[flat - head_len];
        }
        let head = self.head.as_deref().expect("head_len > 0 implies head");
        let idx = head.ends.partition_point(|&end| (end as usize) <= flat);
        let start = if idx == 0 {
            0
        } else {
            head.ends[idx - 1] as usize
        };
        &head.segments[idx].as_slice()[flat - start]
    }
    pub fn take_all(&mut self) -> Vec<CallSite> {
        let Some(head) = self.head.take() else {
            return std::mem::take(&mut self.tail);
        };
        let mut out = Vec::with_capacity(self.len());
        for segment in head.segments {
            match segment {
                CallSiteSegment::Shared(chunk) => out.extend(chunk.iter().cloned()),
                CallSiteSegment::Owned(mut sites) => out.append(&mut sites),
            }
        }
        out.append(&mut self.tail);
        out
    }
    pub fn replace_with(&mut self, sites: Vec<CallSite>) {
        self.head = None;
        self.tail = sites;
    }

    pub fn contains(&self, site: &CallSite) -> bool {
        self.iter().any(|s| s == site)
    }

    pub fn to_vec(&self) -> Vec<CallSite> {
        self.iter().cloned().collect()
    }

    pub(crate) fn segment_count(&self) -> usize {
        self.head_segments().len()
    }

    pub(crate) fn owned_sites_mut(&mut self) -> impl Iterator<Item = &mut CallSite> {
        let head_owned = self
            .head
            .as_deref_mut()
            .into_iter()
            .flat_map(|head| head.segments.iter_mut())
            .filter_map(|segment| match segment {
                CallSiteSegment::Shared(_) => None,
                CallSiteSegment::Owned(sites) => Some(sites.iter_mut()),
            })
            .flatten();
        head_owned.chain(self.tail.iter_mut())
    }

    pub(crate) fn for_each_attribution(&self, mut f: impl FnMut(CallSiteAttribution<'_>)) {
        for segment in self.head_segments() {
            match segment {
                CallSiteSegment::Shared(chunk) => f(CallSiteAttribution::SharedChunk(
                    chunk.as_ptr() as usize,
                    chunk,
                )),
                CallSiteSegment::Owned(sites) => {
                    for site in sites {
                        f(CallSiteAttribution::OwnedSite(site));
                    }
                }
            }
        }
        for site in &self.tail {
            f(CallSiteAttribution::OwnedSite(site));
        }
    }

    pub fn shrink_to_fit(&mut self) {
        if let Some(head) = self.head.as_deref_mut() {
            head.segments.shrink_to_fit();
            head.ends.shrink_to_fit();
        }
        self.tail.shrink_to_fit();
    }
}

impl<'a> IntoIterator for &'a CallSiteStore {
    type Item = &'a CallSite;
    type IntoIter = CallSiteIter<'a>;

    fn into_iter(self) -> CallSiteIter<'a> {
        self.iter()
    }
}

pub(crate) enum CallSiteAttribution<'a> {
    SharedChunk(usize, &'a [CallSite]),

    OwnedSite(&'a CallSite),
}

pub struct CallSiteIter<'a> {
    segments: std::slice::Iter<'a, CallSiteSegment>,
    current: std::slice::Iter<'a, CallSite>,
    tail: std::slice::Iter<'a, CallSite>,
}

impl<'a> Iterator for CallSiteIter<'a> {
    type Item = &'a CallSite;

    #[inline]
    fn next(&mut self) -> Option<&'a CallSite> {
        loop {
            if let Some(site) = self.current.next() {
                return Some(site);
            }
            match self.segments.next() {
                Some(segment) => self.current = segment.as_slice().iter(),
                None => return self.tail.next(),
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct BlockForward {
    pub name: SharedName,
    pub must: bool,
}

/// The source of a def whose block flow depends on these positional parameters.
#[derive(Debug)]
pub struct LiteralBranchedDef {
    pub source: Box<str>,
    pub branched_params: Vec<usize>,
}

/// How a source method body treats a block it receives, for arguments of unknown value.
#[derive(Debug, Clone, Default)]
pub struct BlockFlowSummary {
    pub may_invoke: bool,
    pub must_invoke: bool,
    pub forward: Option<BlockForward>,
    pub literal_branched_def: Option<Arc<LiteralBranchedDef>>,
}

#[derive(Debug, Clone, Default)]
pub struct MethodBlockMeta {
    pub yield_param_types: Vec<Type>,
    pub return_type: Option<Type>,
    pub forwarded_block: Option<(SharedName, bool)>,
    pub yields: bool,
    pub yields_at_least_once: bool,
    pub yield_requires_block: Option<bool>,
    pub block_flow: Option<BlockFlowSummary>,
    /// What a call without a block returns, when a leading `return x unless block_given?`
    /// decides it.
    pub blockless_return: Option<Type>,
}

#[derive(Debug, Clone, Default)]
pub struct ClassMethodBlockMeta {
    pub instance: HashMap<SharedName, MethodBlockMeta>,
    pub singleton: HashMap<SharedName, MethodBlockMeta>,
}

impl ClassMethodBlockMeta {
    pub(crate) fn deep_bytes(&self) -> usize {
        let side = |map: &HashMap<SharedName, MethodBlockMeta>| {
            let mut bytes = if map.is_empty() {
                0
            } else {
                (map.len() * 8 / 7 + 1).next_power_of_two()
                    * (std::mem::size_of::<(SharedName, MethodBlockMeta)>() + 1)
                    + 48
            };
            for meta in map.values() {
                bytes += meta.yield_param_types.len() * std::mem::size_of::<Type>();
                bytes += meta
                    .yield_param_types
                    .iter()
                    .map(Type::deep_extra_bytes)
                    .sum::<usize>();
                if let Some(ty) = &meta.return_type {
                    bytes += ty.deep_extra_bytes();
                }
                if let Some(ty) = &meta.blockless_return {
                    bytes += ty.deep_extra_bytes();
                }
            }
            bytes
        };
        side(&self.instance) + side(&self.singleton)
    }

    fn map(&self, is_singleton: bool) -> &HashMap<SharedName, MethodBlockMeta> {
        if is_singleton {
            &self.singleton
        } else {
            &self.instance
        }
    }

    fn map_mut(&mut self, is_singleton: bool) -> &mut HashMap<SharedName, MethodBlockMeta> {
        if is_singleton {
            &mut self.singleton
        } else {
            &mut self.instance
        }
    }

    fn get(&self, method_name: &str, is_singleton: bool) -> Option<&MethodBlockMeta> {
        self.map(is_singleton).get(method_name)
    }

    fn insert(
        &mut self,
        method_name: SharedName,
        is_singleton: bool,
        meta: MethodBlockMeta,
    ) -> Option<MethodBlockMeta> {
        self.map_mut(is_singleton).insert(method_name, meta)
    }

    fn get_or_insert(
        &mut self,
        method_name: SharedName,
        is_singleton: bool,
        meta: MethodBlockMeta,
    ) {
        self.map_mut(is_singleton)
            .entry(method_name)
            .or_insert(meta);
    }
}

#[derive(Debug, Clone)]
pub struct OverloadDef {
    pub param_types: Vec<(Type, ParamKind)>,
    pub return_type: Type,
}

/// How a source method uses a required positional parameter, for rendering it as a type
/// parameter: only passed to the return value, or also used otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamFlow {
    PassThrough,
    Constrained,
    /// Read only as the receiver of `call`: a proc the method calls.
    Called,
}

/// The parameter flows of a source method with its return as the body computes it, before
/// a replay binds the parameters to callers' types.
#[derive(Debug, Clone)]
pub struct ParamFlows {
    pub params: Box<[(usize, ParamFlow)]>,
    pub return_type: Type,
    /// The argument types each `Called` parameter is called with.
    pub proc_calls: Box<[(usize, Box<[Type]>)]>,
}

#[derive(Debug, Clone)]
pub struct MethodDef {
    pub name: Sym,
    pub param_infos: Vec<ParamInfo>,
    pub raw_return_type: Type,
    pub sorbet_modifier_comments: Vec<String>,
    pub rbs_annotated: bool,
    pub origin: MethodOrigin,
    pub attr_ivar: Option<String>,
    pub is_singleton: bool,
    pub rbs_method_types: Arc<Vec<rbs_ir::MethodType>>,
    pub extra_overloads: Vec<OverloadDef>,
    pub loc: Option<SourceLocation>,
}

/// matches and synthesizes the 15 AR dirty-family methods per column without materializing them (reduces `user_rbs` RSS).
#[derive(Debug, Clone, Default)]
pub struct DirtyPattern {
    columns: Vec<(Sym, Type)>,
    /// Columns declared `null: false` (or with a default), whose readers never return nil.
    non_null_columns: Vec<Sym>,
    /// The table may have columns that are not listed.
    open: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirtyKind {
    Bool,
    Change,
    History,
    MaybeChange,
    Void,
}

/// dirty-family method name -> (column, kind). A cheap suffix/prefix filter for the hot path.
fn split_dirty_method_name(name: &str) -> Option<(&str, DirtyKind)> {
    // non-dirty-family `?`/`!` predicates are rejected immediately by the last byte, avoiding a chain of strips on the hot path.
    match name.as_bytes().last().copied() {
        // dirty `?` forms are only the `_changed?` family or `saved_change_to_x?` /
        // `will_save_change_to_x?`. Other predicates (e.g. `nil?`) are rejected here.
        Some(b'?') => {
            if !name.ends_with("_changed?")
                && !name.starts_with("saved_change_to_")
                && !name.starts_with("will_save_change_to_")
            {
                return None;
            }
        }
        // dirty `!` forms are only `_will_change!` / `restore_x!`.
        Some(b'!') => {
            if !name.ends_with("_will_change!") && !name.starts_with("restore_") {
                return None;
            }
        }
        // remaining dirty forms have a specific suffix, or are `saved_change_to_<col>` (MaybeChange).
        _ => {
            if !name.ends_with("_change")
                && !name.ends_with("_was")
                && !name.ends_with("_database")
                && !name.ends_with("_save")
                && !name.ends_with("_saved")
                && !name.starts_with("saved_change_to_")
            {
                return None;
            }
        }
    }
    // check prefix rules first (`saved_change_to_` / `will_save_change_to_` / `restore_` / `clear_`).
    if let Some(rest) = name.strip_prefix("will_save_change_to_") {
        return rest.strip_suffix('?').map(|col| (col, DirtyKind::Bool));
    }
    if let Some(rest) = name.strip_prefix("saved_change_to_") {
        return match rest.strip_suffix('?') {
            Some(col) => Some((col, DirtyKind::Bool)),
            None => Some((rest, DirtyKind::MaybeChange)),
        };
    }
    if let Some(rest) = name.strip_prefix("restore_") {
        return rest.strip_suffix('!').map(|col| (col, DirtyKind::Void));
    }
    if let Some(rest) = name.strip_prefix("clear_") {
        return rest
            .strip_suffix("_change")
            .map(|col| (col, DirtyKind::Void));
    }
    // suffix rules. Match longer suffixes first so they aren't swallowed by shorter ones.
    if let Some(col) = name.strip_suffix("_previously_changed?") {
        return Some((col, DirtyKind::Bool));
    }
    if let Some(col) = name.strip_suffix("_changed?") {
        return Some((col, DirtyKind::Bool));
    }
    if let Some(col) = name.strip_suffix("_previously_was") {
        return Some((col, DirtyKind::History));
    }
    if let Some(col) = name.strip_suffix("_before_last_save") {
        return Some((col, DirtyKind::History));
    }
    if let Some(col) = name.strip_suffix("_in_database") {
        return Some((col, DirtyKind::History));
    }
    if let Some(col) = name.strip_suffix("_was") {
        return Some((col, DirtyKind::History));
    }
    if let Some(col) = name.strip_suffix("_previous_change") {
        return Some((col, DirtyKind::MaybeChange));
    }
    if let Some(col) = name.strip_suffix("_change_to_be_saved") {
        return Some((col, DirtyKind::MaybeChange));
    }
    if let Some(col) = name.strip_suffix("_will_change!") {
        return Some((col, DirtyKind::Void));
    }
    if let Some(col) = name.strip_suffix("_change") {
        return Some((col, DirtyKind::Change));
    }
    None
}

impl DirtyPattern {
    pub fn from_columns(columns: Vec<(Sym, Type)>) -> Self {
        Self {
            columns,
            non_null_columns: Vec::new(),
            open: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
    fn merge_from(&mut self, other: &DirtyPattern) {
        self.open |= other.open;
        for (name, ty) in &other.columns {
            if !self.columns.iter().any(|(existing, _)| existing == name) {
                self.columns.push((*name, ty.clone()));
                if other.non_null_columns.contains(name) {
                    self.non_null_columns.push(*name);
                }
            }
        }
    }

    /// Reader type of a column: nilable unless the schema declares it non-null.
    fn column_accessor_type(&self, col: &str) -> Option<Type> {
        let base = self.column_type(col)?;
        let nullable = !self
            .non_null_columns
            .iter()
            .any(|name| name.as_str() == col);
        Some(crate::rails::nullable_column_accessor_type(base, nullable))
    }

    fn column_type(&self, col: &str) -> Option<&Type> {
        self.columns
            .iter()
            .find(|(name, _)| name.as_str() == col)
            .map(|(_, ty)| ty)
    }
    pub(crate) fn has_column(&self, name: &str) -> bool {
        self.columns.iter().any(|(col, _)| col.as_str() == name)
    }

    fn return_type_for(kind: DirtyKind, base_type: &Type) -> Type {
        // equivalent to `nullable_type(base, true)` (Untyped doesn't get `nil` added).
        let history_type = if matches!(base_type, Type::Untyped) {
            Type::Untyped
        } else {
            Type::Union(vec![base_type.clone(), Type::Nil])
        };
        match kind {
            DirtyKind::Bool => Type::Bool,
            DirtyKind::Change => Type::Tuple(vec![history_type.clone(), history_type]),
            DirtyKind::History => history_type,
            DirtyKind::MaybeChange => {
                let array = Type::Array(Some(Box::new(history_type)));
                Type::Union(vec![array, Type::Nil])
            }
            DirtyKind::Void => Type::Void,
        }
    }
    pub fn synthesize(&self, method_name: &str) -> Option<MethodDef> {
        let (col, kind) = split_dirty_method_name(method_name)?;
        let base_type = self.column_type(col)?;
        Some(Self::build_method_def(
            method_name,
            Self::return_type_for(kind, base_type),
        ))
    }

    fn build_method_def(method_name: &str, return_type: Type) -> MethodDef {
        MethodDef {
            name: Sym::new(method_name),
            param_infos: Vec::new(),
            raw_return_type: return_type,
            sorbet_modifier_comments: Vec::new(),
            rbs_annotated: true,
            origin: MethodOrigin::SyntheticDsl,
            attr_ivar: None,
            is_singleton: false,
            rbs_method_types: Default::default(),
            extra_overloads: Vec::new(),
            loc: None,
        }
    }
    pub fn enumerate_methods_by_column(
        &self,
        already_present: &dyn Fn(&str) -> bool,
    ) -> Vec<(Sym, Vec<MethodDef>)> {
        let mut out = Vec::with_capacity(self.columns.len());
        for (col, base_type) in &self.columns {
            let col_str = col.as_str();
            let mut methods = Vec::with_capacity(DIRTY_METHOD_ORDER.len());
            for &(name_rule, kind) in DIRTY_METHOD_ORDER {
                let name = name_rule.method_name(col_str);
                if already_present(&name) {
                    continue;
                }
                methods.push(Self::build_method_def(
                    &name,
                    Self::return_type_for(kind, base_type),
                ));
            }
            out.push((*col, methods));
        }
        out
    }
}
#[derive(Debug, Clone, Copy)]
enum DirtyNameRule {
    Suffix(&'static str),
    Prefix(&'static str),

    PrefixQuestion(&'static str),

    RestorePrefix,

    ClearWrap,
}

impl DirtyNameRule {
    fn method_name(self, col: &str) -> String {
        match self {
            DirtyNameRule::Suffix(s) => format!("{col}{s}"),
            DirtyNameRule::Prefix(p) => format!("{p}{col}"),
            DirtyNameRule::PrefixQuestion(p) => format!("{p}{col}?"),
            DirtyNameRule::RestorePrefix => format!("restore_{col}!"),
            DirtyNameRule::ClearWrap => format!("clear_{col}_change"),
        }
    }
}
const DIRTY_METHOD_ORDER: &[(DirtyNameRule, DirtyKind)] = &[
    (DirtyNameRule::Suffix("_changed?"), DirtyKind::Bool),
    (
        DirtyNameRule::Suffix("_previously_changed?"),
        DirtyKind::Bool,
    ),
    (
        DirtyNameRule::PrefixQuestion("saved_change_to_"),
        DirtyKind::Bool,
    ),
    (
        DirtyNameRule::PrefixQuestion("will_save_change_to_"),
        DirtyKind::Bool,
    ),
    (DirtyNameRule::Suffix("_change"), DirtyKind::Change),
    (DirtyNameRule::Suffix("_was"), DirtyKind::History),
    (DirtyNameRule::Suffix("_previously_was"), DirtyKind::History),
    (
        DirtyNameRule::Suffix("_before_last_save"),
        DirtyKind::History,
    ),
    (DirtyNameRule::Suffix("_in_database"), DirtyKind::History),
    (
        DirtyNameRule::Suffix("_previous_change"),
        DirtyKind::MaybeChange,
    ),
    (
        DirtyNameRule::Suffix("_change_to_be_saved"),
        DirtyKind::MaybeChange,
    ),
    (
        DirtyNameRule::Prefix("saved_change_to_"),
        DirtyKind::MaybeChange,
    ),
    (DirtyNameRule::Suffix("_will_change!"), DirtyKind::Void),
    (DirtyNameRule::RestorePrefix, DirtyKind::Void),
    (DirtyNameRule::ClearWrap, DirtyKind::Void),
];

#[derive(Debug, Clone)]
pub struct MethodCompletionCandidate {
    pub name: String,
    pub owner_class: String,
    pub is_singleton: bool,
    pub sig: MethodSig,
    /// Position of `owner_class` in method lookup order; lower is closer to the receiver.
    pub ancestor_rank: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstantCompletionKind {
    Class,
    Module,
    Constant,
}

#[derive(Debug, Clone)]
pub struct ConstantCompletionCandidate {
    pub name: String,
    pub full_name: String,
    pub kind: ConstantCompletionKind,
    pub const_type: Option<Type>,
}

impl MethodDef {
    pub fn has_annotation(&self) -> bool {
        self.rbs_annotated || self.origin.is_sig()
    }

    pub fn is_external_rbs_source(&self) -> bool {
        self.origin.is_external_rbs()
    }

    /// An `.rbs` return of `untyped` or `untyped | X`, which tells nothing about the value.
    pub fn has_untyped_rbs_return(&self) -> bool {
        self.is_external_rbs_source()
            && (self.raw_return_type == Type::Untyped || self.raw_return_type.has_untyped_member())
    }

    pub fn resolve_param_ref(&self, idx: usize) -> Option<Type> {
        let positional: Vec<&ParamInfo> = self
            .param_infos
            .iter()
            .filter(|param_info| {
                matches!(
                    param_info.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        positional
            .get(idx)
            .and_then(|param_info| param_info.default_type.clone())
            .or(Some(Type::Untyped))
    }

    pub fn resolve_keyword_param_ref(&self, name: &str) -> Option<Type> {
        self.param_infos
            .iter()
            .find(|param_info| {
                param_info.name == name
                    && matches!(
                        param_info.kind,
                        ParamKind::KeywordRequired | ParamKind::KeywordOptional
                    )
            })
            .and_then(|param_info| param_info.default_type.clone())
            .or(Some(Type::Untyped))
    }

    pub fn param_name_at(&self, idx: usize) -> Option<String> {
        self.param_infos
            .get(idx)
            .map(|param_info| param_info.name.clone())
    }

    pub fn effective_param_names(&self) -> Vec<String> {
        self.param_infos
            .iter()
            .map(|param_info| param_info.name.clone())
            .collect()
    }

    pub fn shrink_to_fit_after_collect(&mut self) {
        if self.param_infos.capacity() > self.param_infos.len() {
            self.param_infos.shrink_to_fit();
        }
        for info in &mut self.param_infos {
            info.name.shrink_to_fit();
        }
        if self.sorbet_modifier_comments.capacity() > self.sorbet_modifier_comments.len() {
            self.sorbet_modifier_comments.shrink_to_fit();
        }
        for comment in &mut self.sorbet_modifier_comments {
            comment.shrink_to_fit();
        }
        if self.extra_overloads.capacity() > self.extra_overloads.len() {
            self.extra_overloads.shrink_to_fit();
        }
        if let Some(ivar) = self.attr_ivar.as_mut() {
            ivar.shrink_to_fit();
        }
        if self.rbs_method_types.is_empty() {
            self.rbs_method_types = empty_rbs_method_types();
        }
    }
    pub fn needs_shrink(&self) -> bool {
        self.param_infos.capacity() > self.param_infos.len()
            || self
                .param_infos
                .iter()
                .any(|i| i.name.capacity() > i.name.len())
            || self.sorbet_modifier_comments.capacity() > self.sorbet_modifier_comments.len()
            || self
                .sorbet_modifier_comments
                .iter()
                .any(|c| c.capacity() > c.len())
            || self.extra_overloads.capacity() > self.extra_overloads.len()
            || self
                .attr_ivar
                .as_ref()
                .is_some_and(|ivar| ivar.capacity() > ivar.len())
            || (self.rbs_method_types.is_empty()
                && !Arc::ptr_eq(&self.rbs_method_types, &empty_rbs_method_types()))
    }

    pub fn deep_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<MethodDef>() + 16;
        bytes += self.param_infos.len() * std::mem::size_of::<ParamInfo>();
        for info in &self.param_infos {
            bytes += info.name.capacity();
            if let Some(default) = &info.default_type {
                bytes += default.deep_extra_bytes();
            }
        }
        bytes += self.raw_return_type.deep_extra_bytes();
        bytes += string_vec_bytes(&self.sorbet_modifier_comments);
        bytes += self.attr_ivar.as_ref().map(String::capacity).unwrap_or(0);
        for overload in &self.extra_overloads {
            bytes += std::mem::size_of::<OverloadDef>();
            bytes += overload.param_types.len() * std::mem::size_of::<(Type, ParamKind)>();
            bytes += overload
                .param_types
                .iter()
                .map(|(ty, _)| ty.deep_extra_bytes())
                .sum::<usize>();
            bytes += overload.return_type.deep_extra_bytes();
        }
        if !self.rbs_method_types.is_empty() {
            bytes += 16 + self.rbs_method_types.len() * std::mem::size_of::<rbs_ir::MethodType>();
            bytes += self
                .rbs_method_types
                .iter()
                .map(rbs_ir::method_type_extra_bytes)
                .sum::<usize>();
        }
        bytes
    }
}

impl CallSite {
    /// Every type the site records: arguments, keywords, and the block's parameters and return.
    pub(crate) fn for_each_type(&self, f: &mut impl FnMut(&Type)) {
        self.arg_types.iter().for_each(&mut *f);
        self.keyword_arg_types.iter().for_each(|(_, ty)| f(ty));
        if let Some(shape) = self.keyword_rest_shape.as_deref() {
            f(shape);
        }
        if let Some(block) = self.block.as_deref() {
            block.params.iter().for_each(|param| f(&param.param_type));
            f(&block.return_type);
        }
    }

    pub fn deep_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<CallSite>();
        bytes += self.arg_types.len() * std::mem::size_of::<Type>();
        bytes += self
            .arg_types
            .iter()
            .map(Type::deep_extra_bytes)
            .sum::<usize>();
        if !self.keyword_arg_types.is_empty() {
            bytes += self.keyword_arg_types.shell_bytes();
            bytes += self
                .keyword_arg_types
                .values()
                .map(Type::deep_extra_bytes)
                .sum::<usize>();
        }
        if let Some(shape) = &self.keyword_rest_shape {
            bytes += std::mem::size_of::<Type>() + shape.deep_extra_bytes();
        }
        if let Some(block) = &self.block {
            bytes += std::mem::size_of::<HoverBlockSig>();
            bytes += param_vec_bytes(&block.params) + block.return_type.deep_extra_bytes();
        }
        if self.caller_context.is_some() {
            bytes += std::mem::size_of::<CallSiteCallerContext>();
        }
        bytes
    }
}

// share an empty RBS overload vec process-wide to avoid allocating an `Arc` for tens of thousands of methods.
fn empty_rbs_method_types() -> Arc<Vec<rbs_ir::MethodType>> {
    use std::sync::OnceLock;
    static EMPTY: OnceLock<Arc<Vec<rbs_ir::MethodType>>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(Vec::new())))
}

#[derive(Debug, Clone, PartialEq)]
pub enum MixinKind {
    Include,
    Extend,
    Prepend,
}

impl MixinKind {
    fn hook_method_name(&self) -> &'static str {
        match self {
            Self::Include => "included",
            Self::Extend => "extended",
            Self::Prepend => "prepended",
        }
    }

    pub(crate) fn hook_bit(&self) -> u8 {
        match self {
            Self::Include => 1,
            Self::Extend => 2,
            Self::Prepend => 4,
        }
    }
}

/// RBS has no `protected`, so `Protected` degrades to `private`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Protected,
}

#[derive(Debug, Clone)]
pub struct Mixin {
    pub module_name: SharedName,
    pub type_args: Vec<rbs_ir::RbsType>,
    pub kind: MixinKind,
    pub external_source: bool,
    /// Type parameters of a generic module that the source names without arguments
    /// (`include Enumerable`). Inference leaves them open; the RBS output fills them with
    /// `untyped`, because RBS rejects a generic module without arguments.
    pub untyped_type_arity: u8,
}

#[derive(Debug, Clone)]
pub struct ConstantDef {
    pub name: Sym,
    pub const_type: Type,
    pub loc: Option<SourceLocation>,
    pub file_path: Option<SharedPath>,
    // lazy stdlib constants are lookup-only and are never emitted in RBS output.
    pub external_source: bool,
    pub alias: ConstantAlias,
}

/// `X = Foo` binds the class object itself, so RBS declares `X` as a class/module alias.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ConstantAlias {
    #[default]
    None,
    /// The target's kind is read from the output registry (it may be defined later).
    Namespace,
    /// Kind seen at the write; stdlib and gem targets are absent from the output registry.
    NamespaceOf(NamespaceAliasKind),
}

impl ConstantAlias {
    pub fn is_namespace(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MethodSlots {
    pub instance: Option<usize>,
    pub singleton: Option<usize>,
}

impl MethodSlots {
    fn get(self, is_singleton: bool) -> Option<usize> {
        if is_singleton {
            self.singleton
        } else {
            self.instance
        }
    }

    fn get_mut(&mut self, is_singleton: bool) -> &mut Option<usize> {
        if is_singleton {
            &mut self.singleton
        } else {
            &mut self.instance
        }
    }

    fn has(self, is_singleton: bool) -> bool {
        self.get(is_singleton).is_some()
    }
}

/// `u32::MAX` marks an unfilled slot, so a packed entry never needs an `Option`.
const FROZEN_SLOT_NONE: u32 = u32::MAX;

/// One `method_index` entry packed to 16B (`MethodSlots` alone is 32B).
#[derive(Debug, Clone, Copy)]
pub struct FrozenMethodSlots {
    name: Sym,
    /// First 8 name bytes, zero-padded, big-endian. Ordering by it agrees with
    /// `str` ordering (no identifier holds a NUL), so the probe resolves without
    /// dereferencing the interned name in the common case.
    prefix: u64,
    instance: u32,
    singleton: u32,
}

/// Ties (equal prefixes) fall through to the full name, so the total order is
/// exactly the `str` order the frozen array is built in.
#[inline]
fn name_prefix(name: &str) -> u64 {
    let mut acc = 0u64;
    let mut shift = 56u32;
    for byte in name.as_bytes().iter().take(8) {
        acc |= u64::from(*byte) << shift;
        shift = shift.wrapping_sub(8);
    }
    acc
}

impl FrozenMethodSlots {
    fn pack(name: Sym, slots: MethodSlots) -> Option<Self> {
        let pack = |slot: Option<usize>| match slot {
            None => Some(FROZEN_SLOT_NONE),
            Some(idx) => u32::try_from(idx).ok().filter(|i| *i != FROZEN_SLOT_NONE),
        };
        Some(Self {
            prefix: name_prefix(name.as_str()),
            name,
            instance: pack(slots.instance)?,
            singleton: pack(slots.singleton)?,
        })
    }

    #[inline]
    fn cmp_name(&self, prefix: u64, name: &str) -> std::cmp::Ordering {
        self.prefix
            .cmp(&prefix)
            .then_with(|| self.name.as_str().cmp(name))
    }

    fn slots(self) -> MethodSlots {
        let unpack = |slot: u32| (slot != FROZEN_SLOT_NONE).then_some(slot as usize);
        MethodSlots {
            instance: unpack(self.instance),
            singleton: unpack(self.singleton),
        }
    }

    fn slot_mut(&mut self, is_singleton: bool) -> &mut u32 {
        if is_singleton {
            &mut self.singleton
        } else {
            &mut self.instance
        }
    }
}

/// Method name -> slot indexes into `ClassData::methods`.
///
/// A frozen registry no longer gains method names, so `freeze()` packs the map into a
/// sorted array: 24B per entry against the ~2x-overprovisioned 41B of the map shell.
/// Slots of an existing name stay writable in place, and only a new name rematerializes
/// the map, so the encoding is behavior-identical.
#[derive(Debug, Default, Clone)]
pub enum MethodIndex {
    #[default]
    Empty,
    Frozen(Box<[FrozenMethodSlots]>),
    Live(Box<FxHashMap<Sym, MethodSlots>>),
}

pub enum MethodIndexIter<'a> {
    Empty,
    Frozen(std::slice::Iter<'a, FrozenMethodSlots>),
    Live(std::collections::hash_map::Iter<'a, Sym, MethodSlots>),
}

impl Iterator for MethodIndexIter<'_> {
    type Item = (Sym, MethodSlots);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::Frozen(iter) => iter.next().map(|entry| (entry.name, entry.slots())),
            Self::Live(iter) => iter.next().map(|(name, slots)| (*name, *slots)),
        }
    }
}

impl MethodIndex {
    pub fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Frozen(entries) => entries.len(),
            Self::Live(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, name: &str) -> Option<MethodSlots> {
        self.get_entry(name).map(|(_, slots)| slots)
    }

    /// The slots with the interned name they are stored under.
    pub fn get_entry(&self, name: &str) -> Option<(Sym, MethodSlots)> {
        match self {
            Self::Empty => None,
            Self::Frozen(entries) => {
                let prefix = name_prefix(name);
                entries
                    .binary_search_by(|probe| probe.cmp_name(prefix, name))
                    .ok()
                    .and_then(|idx| entries.get(idx))
                    .map(|entry| (entry.name, entry.slots()))
            }
            Self::Live(map) => map.get_key_value(name).map(|(name, slots)| (*name, *slots)),
        }
    }

    pub fn contains_key(&self, name: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Frozen(entries) => {
                let prefix = name_prefix(name);
                entries
                    .binary_search_by(|probe| probe.cmp_name(prefix, name))
                    .is_ok()
            }
            Self::Live(map) => map.contains_key(name),
        }
    }

    pub fn iter(&self) -> MethodIndexIter<'_> {
        match self {
            Self::Empty => MethodIndexIter::Empty,
            Self::Frozen(entries) => MethodIndexIter::Frozen(entries.iter()),
            Self::Live(map) => MethodIndexIter::Live(map.iter()),
        }
    }

    pub fn clear(&mut self) {
        *self = Self::Empty;
    }

    /// Write `idx` into the variant's slot, replacing whatever was there.
    pub fn set_slot(&mut self, name: Sym, is_singleton: bool, idx: usize) {
        if self.set_slot_in_place(name, is_singleton, idx, true) {
            return;
        }
        let mut map = self.take_map();
        *map.entry(name).or_default().get_mut(is_singleton) = Some(idx);
        *self = Self::Live(map);
    }

    /// Write `idx` only when the variant's slot is still empty.
    pub fn set_slot_if_absent(&mut self, name: Sym, is_singleton: bool, idx: usize) {
        if self.set_slot_in_place(name, is_singleton, idx, false) {
            return;
        }
        let mut map = self.take_map();
        let slot = map.entry(name).or_default().get_mut(is_singleton);
        if slot.is_none() {
            *slot = Some(idx);
        }
        *self = Self::Live(map);
    }

    /// Returns false when the write needs the map (unknown name, or an index too wide to pack).
    fn set_slot_in_place(
        &mut self,
        name: Sym,
        is_singleton: bool,
        idx: usize,
        overwrite: bool,
    ) -> bool {
        match self {
            Self::Empty => false,
            Self::Frozen(entries) => {
                let Ok(packed) = u32::try_from(idx) else {
                    return false;
                };
                if packed == FROZEN_SLOT_NONE {
                    return false;
                }
                let prefix = name_prefix(name.as_str());
                let Ok(pos) = entries.binary_search_by(|probe| probe.cmp_name(prefix, &name))
                else {
                    return false;
                };
                let Some(entry) = entries.get_mut(pos) else {
                    return false;
                };
                let slot = entry.slot_mut(is_singleton);
                if overwrite || *slot == FROZEN_SLOT_NONE {
                    *slot = packed;
                }
                true
            }
            Self::Live(map) => {
                let Some(slots) = map.get_mut(&name) else {
                    return false;
                };
                let slot = slots.get_mut(is_singleton);
                if overwrite || slot.is_none() {
                    *slot = Some(idx);
                }
                true
            }
        }
    }

    pub fn shrink_to_fit(&mut self) {
        if let Self::Live(map) = self {
            if map.is_empty() {
                *self = Self::Empty;
            } else {
                map.shrink_to_fit();
            }
        }
    }

    /// Pack the map into the sorted array read-only form.
    pub fn freeze(&mut self) {
        let Self::Live(map) = self else {
            return;
        };
        if map.is_empty() {
            *self = Self::Empty;
            return;
        }
        let mut entries: Vec<FrozenMethodSlots> = Vec::with_capacity(map.len());
        for (name, slots) in map.iter() {
            // an index too wide to pack keeps the whole class on the map.
            let Some(entry) = FrozenMethodSlots::pack(*name, *slots) else {
                return;
            };
            entries.push(entry);
        }
        entries.sort_unstable_by(|a, b| a.cmp_name(b.prefix, b.name.as_str()));
        *self = Self::Frozen(entries.into_boxed_slice());
    }

    fn take_map(&mut self) -> Box<FxHashMap<Sym, MethodSlots>> {
        match std::mem::take(self) {
            Self::Empty => Box::default(),
            Self::Frozen(entries) => Box::new(
                entries
                    .iter()
                    .map(|entry| (entry.name, entry.slots()))
                    .collect(),
            ),
            Self::Live(map) => map,
        }
    }

    pub(crate) fn container_bytes(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Frozen(entries) => entries.len() * std::mem::size_of::<FrozenMethodSlots>(),
            Self::Live(map) => {
                std::mem::size_of::<FxHashMap<Sym, MethodSlots>>()
                    + map_shell_bytes(map.len(), std::mem::size_of::<(Sym, MethodSlots)>())
            }
        }
    }
}

pub type MethodKey = (Sym, bool);

#[derive(Debug, Clone)]
pub struct UniformMethodFilePaths {
    path: SharedPath,
    // sorted, for binary search.
    keys: Box<[MethodKey]>,
}

/// Definition file path per method variant.
///
/// A class whose methods all come from one file (every per-file snapshot, and most
/// classes in the merged registry) stores that path once plus a packed key list; only
/// mixed-origin classes pay for the map. Both variants are boxed so the inline handle
/// stays 16B in the `ClassData` shell.
#[derive(Debug, Default, Clone)]
pub enum MethodFilePaths {
    #[default]
    Empty,
    Uniform(Box<UniformMethodFilePaths>),
    PerMethod(Box<FxHashMap<MethodKey, SharedPath>>),
}

pub enum MethodFilePathsIter<'a> {
    Empty,
    Uniform {
        path: &'a SharedPath,
        keys: std::slice::Iter<'a, MethodKey>,
    },
    PerMethod(std::collections::hash_map::Iter<'a, MethodKey, SharedPath>),
}

impl<'a> Iterator for MethodFilePathsIter<'a> {
    type Item = (MethodKey, &'a SharedPath);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::Uniform { path, keys } => keys.next().map(|key| (*key, &**path)),
            Self::PerMethod(iter) => iter.next().map(|(key, path)| (*key, path)),
        }
    }
}

fn method_key_cmp(a: &MethodKey, b: &MethodKey) -> std::cmp::Ordering {
    a.0.cmp(&b.0).then(a.1.cmp(&b.1))
}

impl MethodFilePaths {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Uniform(uniform) => uniform.keys.is_empty(),
            Self::PerMethod(map) => map.is_empty(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Uniform(uniform) => uniform.keys.len(),
            Self::PerMethod(map) => map.len(),
        }
    }

    pub fn get(&self, key: &MethodKey) -> Option<&SharedPath> {
        match self {
            Self::Empty => None,
            Self::Uniform(uniform) => uniform
                .keys
                .binary_search_by(|probe| method_key_cmp(probe, key))
                .ok()
                .map(|_| &uniform.path),
            Self::PerMethod(map) => map.get(key),
        }
    }

    pub fn iter(&self) -> MethodFilePathsIter<'_> {
        match self {
            Self::Empty => MethodFilePathsIter::Empty,
            Self::Uniform(uniform) => MethodFilePathsIter::Uniform {
                path: &uniform.path,
                keys: uniform.keys.iter(),
            },
            Self::PerMethod(map) => MethodFilePathsIter::PerMethod(map.iter()),
        }
    }

    pub fn values(&self) -> impl Iterator<Item = &SharedPath> + '_ {
        self.iter().map(|(_, path)| path)
    }

    pub fn insert(&mut self, key: MethodKey, path: SharedPath) {
        let mut map = self.take_map();
        map.insert(key, path);
        *self = Self::PerMethod(map);
    }

    pub fn insert_if_absent(&mut self, key: MethodKey, path: SharedPath) {
        if self.get(&key).is_some() {
            return;
        }
        self.insert(key, path);
    }

    pub fn remove(&mut self, key: &MethodKey) {
        if self.get(key).is_none() {
            return;
        }
        let mut map = self.take_map();
        map.remove(key);
        *self = if map.is_empty() {
            Self::Empty
        } else {
            Self::PerMethod(map)
        };
    }

    /// Keep only the entries whose path satisfies `keep` (the key is never inspected).
    pub fn retain_paths(&mut self, keep: impl Fn(&SharedPath) -> bool) {
        match self {
            Self::Empty => {}
            Self::Uniform(uniform) => {
                if !keep(&uniform.path) {
                    *self = Self::Empty;
                }
            }
            Self::PerMethod(map) => {
                map.retain(|_, path| keep(path));
                if map.is_empty() {
                    *self = Self::Empty;
                }
            }
        }
    }

    pub fn shrink_to_fit(&mut self) {
        if let Self::PerMethod(map) = self {
            if map.is_empty() {
                *self = Self::Empty;
            } else {
                map.shrink_to_fit();
            }
        }
    }

    /// Collapse a map whose entries all share one path into the packed representation.
    pub fn freeze(&mut self) {
        let Self::PerMethod(map) = self else {
            return;
        };
        let mut values = map.values();
        let Some(first) = values.next().cloned() else {
            *self = Self::Empty;
            return;
        };
        if !values.all(|path| Arc::ptr_eq(path, &first) || *path == first) {
            return;
        }
        let mut keys: Vec<MethodKey> = map.keys().copied().collect();
        keys.sort_unstable_by(method_key_cmp);
        *self = Self::Uniform(Box::new(UniformMethodFilePaths {
            path: first,
            keys: keys.into_boxed_slice(),
        }));
    }

    fn take_map(&mut self) -> Box<FxHashMap<MethodKey, SharedPath>> {
        match std::mem::take(self) {
            Self::Empty => Box::default(),
            Self::Uniform(uniform) => Box::new(
                uniform
                    .keys
                    .iter()
                    .map(|key| (*key, uniform.path.clone()))
                    .collect(),
            ),
            Self::PerMethod(map) => map,
        }
    }

    pub(crate) fn container_bytes(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Uniform(uniform) => {
                std::mem::size_of::<UniformMethodFilePaths>()
                    + uniform.keys.len() * std::mem::size_of::<MethodKey>()
            }
            Self::PerMethod(map) => {
                std::mem::size_of::<FxHashMap<MethodKey, SharedPath>>()
                    + map_shell_bytes(map.len(), std::mem::size_of::<(MethodKey, SharedPath)>())
            }
        }
    }
}

/// box out cold fields that are usually empty (reduces LSP footprint across tens of thousands of `ClassData`).
#[derive(Debug, Clone)]
pub enum DataConstructor {
    Unknown,
    Known(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Hash)]
pub struct PendingIvarAppend {
    pub ivar: Sym,
    /// The array the change would leave in an empty array (`[Proc]` for `<< hook`).
    pub appended: Type,
}

#[derive(Debug, Default, Clone)]
pub struct ClassDataCold {
    // `included do` / `extended do` / `prepended do` mixins; rare, so boxed.
    hook_mixins: Option<Box<HookMixins>>,
    pub undefined_methods: Vec<(SharedName, bool)>,
    // method aliases: call sites are consolidated to the canonical name, output uses an RBS alias.
    pub method_aliases: Vec<MethodAlias>,
    // visibility override (a cold map, so we don't touch the 130+ `MethodDef` construction sites).
    pub method_visibility: FxHashMap<(Sym, bool), Visibility>,
    pub singleton_ivars: FxHashMap<Sym, Vec<Type>>,
    /// In-place changes (`@hooks << hook`) in singleton methods to ivars the changing file did
    /// not know. They are applied once every file is merged, and only to an ivar that then holds
    /// an array.
    pub pending_singleton_ivar_appends: Vec<PendingIvarAppend>,
    pub class_variables: FxHashMap<Sym, Vec<Type>>,
    pub initialize_param_passthroughs: FxHashMap<SharedName, Vec<SharedName>>,
    // annotated params are keyed by (name, singleton) (prevents instance/singleton name collisions).
    pub annotated_params: FxHashMap<(Sym, bool), FxHashMap<usize, Type>>,

    pub superclass_type_args: Vec<rbs_ir::RbsType>,

    pub required_ancestors: Vec<SharedName>,

    pub required_ancestor_type_args: Vec<(SharedName, Vec<rbs_ir::RbsType>)>,

    pub sorbet_modifier_comments: Vec<String>,

    pub class_type_params: Vec<String>,
    pub class_type_param_bounds: Vec<(String, rbs_ir::RbsType)>,
    pub class_type_param_modifiers: Vec<(String, rbs_sys::TypeParamModifiers)>,
    /// Methods a preloaded user `.rbs` declares with method type parameters. A source `def`
    /// added later keeps that signature, as it does when the RBS merges after the source.
    pub user_rbs_generic_methods: Vec<(Sym, bool)>,
    /// RBS declarations embedded with `# @rbs!`, rendered as written.
    pub embedded_rbs: Vec<String>,
    /// Names that this class's annotations write by their last segment (`Inner` for
    /// `Outer::Inner`), so the rendered signature writes them the same way.
    pub scoped_annotation_names: Vec<Sym>,
    /// How each source method's required positional parameters flow to its return.
    pub param_flows: Vec<((Sym, bool), ParamFlows)>,
    /// `define_method` calls in this class's class methods, expanded where they are called.
    pub define_method_macros: Vec<DefineMethodMacro>,
    /// The calls on each lambda literal this class holds: argument types joined per
    /// position, and the joined result.
    pub proc_literal_calls: Vec<(crate::types::ProcLiteralId, Vec<Type>, Type)>,
    pub class_type_param_defaults: Vec<(String, Type)>,
    // dirty-family skeleton pattern (`ClassDataCold`).
    pub dirty_method_pattern: Option<DirtyPattern>,
    pub struct_constructor_allows_missing_members: bool,
    pub data_constructor: Option<DataConstructor>,
    // set of bare ivar readers (used only for self-fact narrowing).
    pub bare_ivar_readers: FxHashSet<(Sym, bool)>,
    // Readers explicitly memoized by a DSL and therefore stable across a flow branch.
    pub memoized_readers: FxHashSet<(Sym, bool)>,
    /// Methods a framework defines in a module the class includes (Active Record
    /// associations), with their returns. A `def` of the same name reaches them with `super`.
    pub generated_module_methods: Vec<((Sym, bool), Type)>,
    /// DSL recorded in a concern `included do` that must run against each includer
    /// (resource name / serializer owner), not the concern module itself.
    pub includer_bound_dsl: Vec<IncluderBoundDsl>,
    /// Attribute names whose methods are generated at runtime by macros Tyda does not model
    /// (`attr_encrypted :token` -> `token`, `token=`, `token_changed?`) or by `select` aliases.
    pub runtime_attributes: Vec<Sym>,
    /// Columns whose accessors a DSL replaced (`serialize :settings`). The schema can live in
    /// another registry, so a merge replays the replacement on the generated accessors there.
    pub replaced_column_accessors: Vec<Sym>,
    /// Class-body calls (macro name, literal symbol arguments) whose definition was not loaded
    /// yet; resolved against source-defined class methods once the ancestors are known.
    pub pending_class_macros: Vec<(Sym, Vec<MacroArg>)>,
    /// Class methods whose body passes parameters on to receiverless calls that may define
    /// accessors named by them (`mount_uploader(field, uploader)`).
    pub macro_forwarded_params: Vec<(Sym, Vec<ForwardedParam>)>,
    /// Methods the source does not name: an `include` / `extend` / `prepend` of a module computed
    /// at runtime (`include Routing.url_helpers`), or a `define_method` with a computed name.
    pub has_dynamic_method_surface: bool,
    /// Hook kinds (`MixinKind::hook_bit`) whose `included` / `extended` / `prepended` body
    /// changes its target in a way Tyda does not model (`base.class_eval do ... end`).
    pub opening_mixin_hooks: u8,
    /// What each source method does to the method surface of `self` when called as a
    /// class macro. Only methods with at least one fact are stored.
    pub macro_surface_facts: Vec<MacroSurfaceFacts>,
    /// Receiverless class-body calls with no definition known when the file was collected;
    /// one defined in another file can be a class macro with surface facts.
    pub unresolved_class_macro_calls: Vec<Sym>,
    /// Mixin calls written in this scope on a constant it could not resolve yet
    /// (`ApplicationRecord.include Helpers` in another file's method body), resolved once
    /// all files are merged.
    pub deferred_constant_mixins: Vec<DeferredConstantMixin>,
}

/// `Receiver.include Module` with the receiver and module as written. A module computed at
/// runtime is `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct DeferredConstantMixin {
    pub receiver: Sym,
    pub module: Option<Sym>,
    pub kind: MixinKind,
}

/// A class-method parameter its body passes on to receiverless calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedParam {
    pub name: Sym,
    /// Reaches a call that defines methods or replaces an accessor (`define_method`,
    /// `mount_uploader`).
    pub defines_accessor: bool,
    /// Other calls it reaches, resolved where the macro is called, with the argument
    /// position it is passed in.
    pub callees: Vec<MacroArg>,
    /// Calls it reaches that, as known library calls, define no accessor (`validates_each`).
    /// A class method of the same name written in source still counts by its own facts.
    pub library_callees: Vec<MacroArg>,
}

/// A name passed to a call with its positional argument index. `None` when the parameter it
/// binds is unknown: after a splat, or as a keyword value.
pub type MacroArg = (Sym, Option<u16>);

/// The method-surface effects of one source method body on its receiver.
#[derive(Debug, Clone, PartialEq)]
pub struct MacroSurfaceFacts {
    pub method: Sym,
    pub is_singleton: bool,
    /// Static `include` / `extend` / `prepend` on self that every call of the method runs,
    /// with module names as written.
    pub mixins: Box<[(Sym, MixinKind)]>,
    /// Receiverless calls written as statements, with whether every call of the method runs
    /// them; they can be other macros.
    pub calls: Box<[(Sym, bool)]>,
    /// The body calls something that defines methods on self that Tyda does not replay.
    pub defines_methods: bool,
}

/// Owner-dependent DSL collected on a concern and applied at each includer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncluderBoundDsl {
    Devise {
        loc: SourceLocation,
    },
    AmsModelAttributes {
        names: Vec<String>,
        loc: SourceLocation,
    },
    ActiveRecordEnumAttribute {
        name: String,
        loc: SourceLocation,
    },
    ActiveRecordSerializedAttribute {
        name: String,
        ty: Type,
        loc: SourceLocation,
    },
    ActiveRecordEnumStatuses {
        name: String,
        loc: SourceLocation,
    },
}

fn empty_class_data_cold() -> &'static ClassDataCold {
    use std::sync::OnceLock;
    static EMPTY: OnceLock<ClassDataCold> = OnceLock::new();
    EMPTY.get_or_init(ClassDataCold::default)
}
/// Mixins contributed by a module's `included` / `extended` / `prepended` hook block.
#[derive(Debug, Default, Clone)]
pub struct HookMixins {
    pub included: Vec<Mixin>,
    pub extended: Vec<Mixin>,
    pub prepended: Vec<Mixin>,
}

impl HookMixins {
    pub fn by_kind(&self, kind: &MixinKind) -> &Vec<Mixin> {
        match kind {
            MixinKind::Include => &self.included,
            MixinKind::Extend => &self.extended,
            MixinKind::Prepend => &self.prepended,
        }
    }

    pub fn by_kind_mut(&mut self, kind: &MixinKind) -> &mut Vec<Mixin> {
        match kind {
            MixinKind::Include => &mut self.included,
            MixinKind::Extend => &mut self.extended,
            MixinKind::Prepend => &mut self.prepended,
        }
    }

    fn iter_all(&self) -> impl Iterator<Item = &Mixin> {
        self.included
            .iter()
            .chain(&self.extended)
            .chain(&self.prepended)
    }

    fn iter_mut_all(&mut self) -> impl Iterator<Item = &mut Mixin> {
        self.included
            .iter_mut()
            .chain(&mut self.extended)
            .chain(&mut self.prepended)
    }
}

#[derive(Debug, Default, Clone)]
pub struct ClassData {
    // `MethodDef` is shared via `Arc`, only `make_mut` when needed.
    pub methods: Vec<Arc<MethodDef>>,
    pub method_index: MethodIndex,
    pub method_file_paths: MethodFilePaths,
    pub constants: FxHashMap<Sym, ConstantDef>,
    pub ivars: FxHashMap<Sym, Vec<Type>>,
    pub call_sites: CallSiteStore,
    pub(crate) call_sites_revision: u32,
    // boxed: only live during collection, and the 48B shell would otherwise sit in every
    // frozen `ClassData`.
    #[allow(clippy::box_collection)]
    pub(crate) call_site_fingerprints: Option<Box<std::collections::HashSet<u64>>>,
    pub has_pending_call_site_summary: bool,
    pub superclass: Option<SharedName>,
    pub superclass_is_absolute: bool,
    pub superclass_is_unknown: bool,
    pub mixins: Vec<Mixin>,
    pub is_module: bool,
    pub user_defined: bool,
    pub loc: Option<SourceLocation>,
    pub file_path: Option<SharedPath>,

    cold: Option<Box<ClassDataCold>>,
    derived: class_table::DerivedSlot<Box<ClassDerived>>,
}

/// Values computed from a class's content and kept with it until the class is written.
#[derive(Debug, Default)]
struct ClassDerived {
    dep_scan: std::sync::OnceLock<class_deps::ClassDepScan>,
    /// The class as merged from this declaration into a registry that lacks it.
    fresh_external_merge: std::sync::OnceLock<external_types::FreshClass>,
}

impl ClassData {
    /// Makes the generated reader and writer of a replaced column untyped. Accessors written
    /// in source keep their own types.
    pub(crate) fn replace_generated_column_accessor(&mut self, column: &str) {
        let writer = format!("{column}=");
        for (name, is_reader) in [(column, true), (writer.as_str(), false)] {
            let Some(method) = self
                .method_index
                .get(name)
                .and_then(|slots| slots.get(false))
                .and_then(|idx| self.methods.get_mut(idx))
                .filter(|method| method.origin.is_synthetic_dsl())
            else {
                continue;
            };
            let method = Arc::make_mut(method);
            method.raw_return_type = Type::Untyped;
            if is_reader {
                method.attr_ivar = Some(format!("@{column}"));
            } else {
                for param in &mut method.param_infos {
                    param.default_type = Some(Type::Untyped);
                }
            }
        }
    }

    /// Whether the method at `idx` is a reader, writer, or predicate generated for a column
    /// of this class's own table.
    fn is_generated_column_accessor(&self, idx: usize) -> bool {
        let Some(pattern) = self.cold().dirty_method_pattern.as_ref() else {
            return false;
        };
        let Some(method) = self.methods.get(idx) else {
            return false;
        };
        if method.is_singleton || method.origin != MethodOrigin::SyntheticDsl {
            return false;
        }
        let name = method.name.as_str();
        let column = name
            .strip_suffix('=')
            .or_else(|| name.strip_suffix('?'))
            .unwrap_or(name);
        pattern.has_column(column)
    }

    /// Whether `name` reads a column of this class's own table through the generated reader,
    /// with no `def` of its own that could do more.
    fn reads_column_through_generated_reader(&self, name: &str) -> bool {
        self.cold()
            .dirty_method_pattern
            .as_ref()
            .is_some_and(|pattern| pattern.has_column(name))
            && self
                .methods
                .iter()
                .filter(|method| !method.is_singleton && method.name == name)
                .all(|method| method.origin == MethodOrigin::SyntheticDsl)
    }

    fn derived(&self) -> &ClassDerived {
        self.derived.get_or_init(Default::default)
    }

    #[inline]
    pub fn cold(&self) -> &ClassDataCold {
        match &self.cold {
            Some(cold) => cold,
            None => empty_class_data_cold(),
        }
    }

    #[inline]
    pub fn cold_mut(&mut self) -> &mut ClassDataCold {
        self.cold.get_or_insert_with(Default::default)
    }

    #[inline]
    pub fn cold_opt(&self) -> Option<&ClassDataCold> {
        self.cold.as_deref()
    }

    // an empty stub for an undefined constant receiver won't shadow the lazy loader's real definition.
    pub fn has_type_substance(&self) -> bool {
        self.user_defined
            || self.loc.is_some()
            || self.file_path.is_some()
            || !self.methods.is_empty()
            || self.superclass.is_some()
            || !self.mixins.is_empty()
    }

    /// Like `has_type_substance`, but methods a framework generates (schema columns, DSLs)
    /// do not count: they say nothing about the class body, which can live in another file.
    pub fn has_declared_substance(&self) -> bool {
        self.user_defined
            || self.loc.is_some()
            || self.file_path.is_some()
            || self.superclass.is_some()
            || !self.mixins.is_empty()
            || self
                .methods
                .iter()
                .any(|method| method.origin != MethodOrigin::SyntheticDsl)
    }

    pub fn merge_dirty_pattern(&mut self, src: &DirtyPattern) {
        if src.is_empty() {
            return;
        }
        self.cold_mut()
            .dirty_method_pattern
            .get_or_insert_with(Default::default)
            .merge_from(src);
    }

    pub fn shrink_to_fit_after_compact(&mut self) {
        for method in &mut self.methods {
            // `make_mut` on a shared `Arc` deep-clones even for a no-op shrink, so check `needs_shrink` first.
            if method.needs_shrink() {
                Arc::make_mut(method).shrink_to_fit_after_collect();
            }
        }
        self.shrink_containers_after_freeze();
    }
    pub fn shrink_containers_after_freeze(&mut self) {
        self.methods.shrink_to_fit();
        self.method_index.freeze();
        self.method_index.shrink_to_fit();
        self.method_file_paths.freeze();
        self.method_file_paths.shrink_to_fit();
        self.constants.shrink_to_fit();
        self.ivars.shrink_to_fit();
        for types in self.ivars.values_mut() {
            types.shrink_to_fit();
        }
        self.call_sites.shrink_to_fit();
        for call_site in self.call_sites.owned_sites_mut() {
            call_site.arg_types.shrink_to_fit();
            call_site.keyword_arg_types.shrink_to_fit();
        }
        self.mixins.shrink_to_fit();
        if let Some(hooks) = self.hook_mixins_if_any_mut() {
            hooks.included.shrink_to_fit();
            hooks.extended.shrink_to_fit();
            hooks.prepended.shrink_to_fit();
        }
        let Some(cold) = self.cold.as_deref_mut() else {
            return;
        };
        cold.method_visibility.shrink_to_fit();
        cold.bare_ivar_readers.shrink_to_fit();
        cold.generated_module_methods.shrink_to_fit();
        cold.undefined_methods.shrink_to_fit();
        cold.singleton_ivars.shrink_to_fit();
        for types in cold.singleton_ivars.values_mut() {
            types.shrink_to_fit();
        }
        cold.class_variables.shrink_to_fit();
        for types in cold.class_variables.values_mut() {
            types.shrink_to_fit();
        }
        cold.initialize_param_passthroughs.shrink_to_fit();
        cold.annotated_params.shrink_to_fit();
        cold.superclass_type_args.shrink_to_fit();
        cold.required_ancestors.shrink_to_fit();
        cold.required_ancestor_type_args.shrink_to_fit();
        cold.sorbet_modifier_comments.shrink_to_fit();
        for comment in &mut cold.sorbet_modifier_comments {
            comment.shrink_to_fit();
        }
        cold.class_type_params.shrink_to_fit();
        cold.class_type_param_bounds.shrink_to_fit();
        cold.class_type_param_modifiers.shrink_to_fit();
        cold.user_rbs_generic_methods.shrink_to_fit();
        cold.embedded_rbs.shrink_to_fit();
        cold.scoped_annotation_names.shrink_to_fit();
        cold.param_flows.shrink_to_fit();
        cold.class_type_param_defaults.shrink_to_fit();
    }

    pub fn hook_mixins(&self) -> Option<&HookMixins> {
        self.cold().hook_mixins.as_deref()
    }

    pub fn hook_mixins_mut(&mut self) -> &mut HookMixins {
        self.cold_mut().hook_mixins.get_or_insert_default()
    }

    /// The hook mixins for writing, without creating them.
    fn hook_mixins_if_any_mut(&mut self) -> Option<&mut HookMixins> {
        self.cold.as_deref_mut()?.hook_mixins.as_deref_mut()
    }

    pub fn hook_mixins_by_kind(&self, kind: &MixinKind) -> &[Mixin] {
        self.hook_mixins()
            .map_or(&[][..], |hooks| hooks.by_kind(kind))
    }

    pub(crate) fn container_bytes(&self) -> usize {
        let mut bytes = self.methods.len() * std::mem::size_of::<Arc<MethodDef>>();
        bytes += self.method_index.container_bytes();
        bytes += self.method_file_paths.container_bytes();
        bytes += self
            .call_site_fingerprints
            .as_ref()
            .map_or(0, |fingerprints| {
                map_shell_bytes(fingerprints.len(), 8)
                    + std::mem::size_of::<std::collections::HashSet<u64>>()
            });
        bytes += self.call_sites.segment_count()
            * (std::mem::size_of::<CallSiteSegment>() + std::mem::size_of::<u32>());
        let mixin_bytes = |mixins: &[Mixin]| {
            std::mem::size_of_val(mixins)
                + mixins
                    .iter()
                    .map(|m| m.type_args.len() * std::mem::size_of::<rbs_ir::RbsType>())
                    .sum::<usize>()
        };
        bytes += mixin_bytes(&self.mixins);
        if let Some(hooks) = self.hook_mixins() {
            bytes += std::mem::size_of::<HookMixins>();
            bytes += mixin_bytes(&hooks.included);
            bytes += mixin_bytes(&hooks.extended);
            bytes += mixin_bytes(&hooks.prepended);
        }
        let Some(cold) = self.cold_opt() else {
            return bytes;
        };
        // once cold is boxed, the shell itself also lives on the heap.
        bytes += std::mem::size_of::<ClassDataCold>();
        bytes += cold.undefined_methods.len() * std::mem::size_of::<(SharedName, bool)>();
        bytes += cold.method_aliases.len() * std::mem::size_of::<MethodAlias>();
        bytes += cold
            .method_aliases
            .iter()
            .map(|a| a.new_name.capacity() + a.old_name.capacity())
            .sum::<usize>();
        bytes += map_shell_bytes(
            cold.method_visibility.len(),
            std::mem::size_of::<((Sym, bool), Visibility)>(),
        );
        bytes += map_shell_bytes(
            cold.bare_ivar_readers.len(),
            std::mem::size_of::<(Sym, bool)>(),
        );
        bytes += map_shell_bytes(
            cold.initialize_param_passthroughs.len(),
            std::mem::size_of::<(SharedName, Vec<SharedName>)>(),
        );
        bytes += map_shell_bytes(
            cold.annotated_params.len(),
            std::mem::size_of::<(SharedName, FxHashMap<usize, Type>)>(),
        );
        for params in cold.annotated_params.values() {
            bytes += map_shell_bytes(params.len(), std::mem::size_of::<(usize, Type)>());
            bytes += params.values().map(Type::deep_extra_bytes).sum::<usize>();
        }
        bytes += cold.required_ancestors.len() * std::mem::size_of::<SharedName>();
        bytes += cold.required_ancestor_type_args.len() * std::mem::size_of::<rbs_ir::RbsType>();
        bytes += string_vec_bytes(&cold.sorbet_modifier_comments);
        bytes += string_vec_bytes(&cold.class_type_params);
        bytes +=
            cold.class_type_param_bounds.len() * std::mem::size_of::<(String, rbs_ir::RbsType)>();
        bytes += cold.class_type_param_defaults.len() * std::mem::size_of::<(String, Type)>();
        bytes += cold.user_rbs_generic_methods.len() * std::mem::size_of::<(Sym, bool)>();
        bytes += string_vec_bytes(&cold.embedded_rbs);
        bytes += cold.scoped_annotation_names.len() * std::mem::size_of::<Sym>();
        bytes += cold
            .param_flows
            .iter()
            .map(|(_, flows)| {
                std::mem::size_of::<((Sym, bool), ParamFlows)>()
                    + std::mem::size_of_val(flows.params.as_ref())
                    + flows.return_type.deep_extra_bytes()
            })
            .sum::<usize>();
        bytes += cold.class_type_param_modifiers.len()
            * std::mem::size_of::<(String, rbs_sys::TypeParamModifiers)>();
        bytes
    }

    pub(crate) fn constant_ivar_bytes(&self) -> usize {
        let mut bytes = map_shell_bytes(
            self.constants.len(),
            std::mem::size_of::<(Sym, ConstantDef)>(),
        );
        for constant in self.constants.values() {
            bytes += constant.const_type.deep_extra_bytes();
        }
        let ivar_map_bytes = |map: &FxHashMap<Sym, Vec<Type>>| {
            let mut bytes = map_shell_bytes(map.len(), std::mem::size_of::<(Sym, Vec<Type>)>());
            for types in map.values() {
                bytes += types.len() * std::mem::size_of::<Type>();
                bytes += types.iter().map(Type::deep_extra_bytes).sum::<usize>();
            }
            bytes
        };
        bytes += ivar_map_bytes(&self.ivars);
        if let Some(cold) = self.cold_opt() {
            bytes += ivar_map_bytes(&cold.singleton_ivars);
            bytes += ivar_map_bytes(&cold.class_variables);
        }
        bytes
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RegistryDeepBytes {
    pub methods_walked: usize,

    pub methods_new: usize,

    pub methods_shared_prior: usize,
    pub method_body_bytes: usize,
    pub call_site_count: usize,
    pub call_site_bytes: usize,

    pub container_bytes: usize,
    pub constant_ivar_bytes: usize,
    pub total_bytes: usize,
}

impl RegistryDeepBytes {
    pub fn accumulate(&mut self, other: &RegistryDeepBytes) {
        self.methods_walked += other.methods_walked;
        self.methods_new += other.methods_new;
        self.methods_shared_prior += other.methods_shared_prior;
        self.method_body_bytes += other.method_body_bytes;
        self.call_site_count += other.call_site_count;
        self.call_site_bytes += other.call_site_bytes;
        self.container_bytes += other.container_bytes;
        self.constant_ivar_bytes += other.constant_ivar_bytes;
        self.total_bytes += other.total_bytes;
    }
}

/// Source class macros already checked for accessor-defining parameters, and those in progress.
#[derive(Default)]
struct MacroParamSearch {
    in_progress: Vec<(Sym, Sym)>,
    done: Vec<((Sym, Sym), Vec<Sym>)>,
    hit_cycle: bool,
}

/// The parameters an argument at positional index `position` may bind. An unknown position,
/// or a parameter list whose binding depends on the argument count (a required parameter
/// after an optional or rest one), may reach every parameter.
fn params_bound_at(params: &[ParamInfo], position: Option<u16>) -> Vec<&ParamInfo> {
    let positional: Vec<&ParamInfo> = params
        .iter()
        .filter(|param| {
            matches!(
                param.kind,
                ParamKind::Required | ParamKind::Optional | ParamKind::Rest
            )
        })
        .collect();
    let rest = positional
        .iter()
        .position(|param| param.kind == ParamKind::Rest);
    let leading = rest.unwrap_or(positional.len());
    let ordered = positional
        .iter()
        .skip_while(|param| param.kind == ParamKind::Required)
        .all(|param| param.kind != ParamKind::Required);
    let Some(position) = position.filter(|_| ordered).map(usize::from) else {
        return params.iter().collect();
    };
    if position < leading {
        positional.get(position).copied().into_iter().collect()
    } else {
        rest.and_then(|index| positional.get(index).copied())
            .into_iter()
            .collect()
    }
}

fn map_shell_bytes(len: usize, kv_size: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let capacity = (len * 8 / 7 + 1).next_power_of_two();
    capacity * (kv_size + 1) + 48
}

fn string_vec_bytes(strings: &[String]) -> usize {
    std::mem::size_of_val(strings) + strings.iter().map(String::capacity).sum::<usize>()
}

fn param_vec_bytes(params: &[Param]) -> usize {
    std::mem::size_of_val(params)
        + params
            .iter()
            .map(|p| p.name.capacity() + p.param_type.deep_extra_bytes())
            .sum::<usize>()
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RegistryMemoryBreakdown {
    pub classes: usize,
    pub methods_total: usize,
    pub methods_shared: usize,
    pub call_sites_total: usize,
    pub constants_total: usize,
    pub ivars_total: usize,
    pub param_cache_entries: usize,
    pub name_pool_entries: usize,
}

type ParamCacheKey = (SharedName, SharedName, bool);

// the param cache is sharded with lazy init (avoids mutex transport during prewarm and dead weight in per-file snapshots).
type ParamCacheShard = Mutex<FxHashMap<ParamCacheKey, Arc<Vec<Param>>>>;

#[derive(Debug, Default)]
struct ParamCache {
    shards: std::sync::OnceLock<Vec<ParamCacheShard>>,
}

impl ParamCache {
    fn len(&self) -> usize {
        self.shards
            .get()
            .map(|shards| {
                shards
                    .iter()
                    .map(|shard| shard.lock().map(|s| s.len()).unwrap_or(0))
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Estimated resident bytes for `TYDA_MEMORY_BREAKDOWN` reporting (off the hot path):
    /// key bytes (two interned names + the bool discriminant) plus each cached `Vec<Param>`
    /// via the same `deep_extra_bytes` convention as `param_vec_bytes`.
    fn deep_bytes(&self) -> usize {
        self.shards
            .get()
            .map(|shards| {
                shards
                    .iter()
                    .map(|shard| {
                        let Ok(guard) = shard.lock() else {
                            return 0;
                        };
                        let mut bytes = map_shell_bytes(
                            guard.len(),
                            std::mem::size_of::<(ParamCacheKey, Arc<Vec<Param>>)>(),
                        );
                        for (key, params) in guard.iter() {
                            bytes += key.0.len() + key.1.len();
                            bytes += param_vec_bytes(params);
                        }
                        bytes
                    })
                    .sum()
            })
            .unwrap_or(0)
    }

    fn shard_index(key: &ParamCacheKey) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        (hasher.finish() as usize) % 16
    }

    fn shard(&self, key: &ParamCacheKey) -> Option<&ParamCacheShard> {
        self.shards
            .get()
            .map(|shards| &shards[Self::shard_index(key)])
    }

    fn shard_or_init(&self, key: &ParamCacheKey) -> &ParamCacheShard {
        let shards = self
            .shards
            .get_or_init(|| (0..16).map(|_| Mutex::new(FxHashMap::default())).collect());
        &shards[Self::shard_index(key)]
    }

    fn get(&self, key: &ParamCacheKey) -> Option<Vec<Param>> {
        // deep-cloning inside the lock serializes prewarm workers via the shard mutex, so `Arc` clone happens inside the lock and Vec materialization happens outside.
        let shared = self.shard(key)?.lock().ok()?.get(key).cloned()?;
        Some((*shared).clone())
    }

    /// Whether `key` holds exactly `params`, compared in place instead of cloning the entry.
    fn holds(&self, key: &ParamCacheKey, params: &[Param]) -> bool {
        self.shard(key)
            .and_then(|shard| shard.lock().ok())
            .is_some_and(|shard| shard.get(key).is_some_and(|held| held.as_slice() == params))
    }

    // when a shard exceeds its limit, clear it per-shard (bounds long-lived LSP sessions).
    fn insert_capped(&self, key: ParamCacheKey, params: Vec<Param>, shard_cap: usize) {
        let params = Arc::new(params);
        if let Ok(mut shard) = self.shard_or_init(&key).lock() {
            if shard.len() >= shard_cap {
                shard.clear();
                shard.shrink_to_fit();
            }
            shard.insert(key, params);
        }
    }

    fn insert_uncapped(&self, key: ParamCacheKey, params: Vec<Param>) {
        let params = Arc::new(params);
        if let Ok(mut shard) = self.shard_or_init(&key).lock() {
            shard.insert(key, params);
        }
    }

    fn clear(&self) {
        if let Some(shards) = self.shards.get() {
            for shard in shards {
                if let Ok(mut guard) = shard.lock() {
                    guard.clear();
                    guard.shrink_to_fit();
                }
            }
        }
    }

    fn deallocate(&mut self) {
        self.shards.take();
    }
}

type CallSiteIndexEntry = std::sync::Arc<(u32, FxHashMap<(SharedName, bool), Vec<u32>>)>;

// call site index: avoids linear scans for popular classes (revision prevents staleness).
#[derive(Debug, Default)]
struct CallSiteIndexCache {
    shards: std::sync::OnceLock<Vec<std::sync::RwLock<FxHashMap<SharedName, CallSiteIndexEntry>>>>,
}

impl CallSiteIndexCache {
    const LINEAR_SCAN_THRESHOLD: usize = 256;

    fn shard(&self, key: &str) -> &std::sync::RwLock<FxHashMap<SharedName, CallSiteIndexEntry>> {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        let shards = self.shards.get_or_init(|| {
            (0..16)
                .map(|_| std::sync::RwLock::new(FxHashMap::default()))
                .collect()
        });
        &shards[(hasher.finish() as usize) % shards.len()]
    }
}

type FirstOwnerEntry = Option<(SharedName, bool)>;
type OwnerWalkMemo = FxHashMap<(Sym, Sym, bool), Option<(Sym, bool)>>;

/// first-owner memo: without it, re-running ancestor DFS dominates prewarm cost (only while `owner_lookup_cache_enabled`).
type FirstOwnerShard =
    std::sync::RwLock<FxHashMap<(SharedName, SharedName, bool), FirstOwnerEntry>>;

#[derive(Debug, Default)]
struct FirstOwnerCache {
    shards: std::sync::OnceLock<Vec<FirstOwnerShard>>,
}

impl FirstOwnerCache {
    fn shard(&self, key: &(SharedName, SharedName, bool)) -> &FirstOwnerShard {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        let shards = self.shards.get_or_init(|| {
            (0..16)
                .map(|_| std::sync::RwLock::new(FxHashMap::default()))
                .collect()
        });
        &shards[(hasher.finish() as usize) % shards.len()]
    }

    fn clear(&self) {
        if let Some(shards) = self.shards.get() {
            for shard in shards {
                if let Ok(mut guard) = shard.write() {
                    guard.clear();
                    guard.shrink_to_fit();
                }
            }
        }
    }
}

/// a context-free `resolve_attr_reader_return_type` outcome plus the return-type
/// reads it performed; a cache hit replays the reads so slot wake-sets stay identical.
#[derive(Debug)]
struct AttrReaderReturn {
    ty: Option<Type>,
    reads: Vec<(Sym, Sym)>,
}

type AttrReaderReturnKey = (Sym, Sym, bool);
type AttrReaderReturnShard =
    std::sync::RwLock<FxHashMap<AttrReaderReturnKey, Arc<AttrReaderReturn>>>;

/// attr-reader return memo (sharded): recomputing it dominates the method-return-ref
/// fixpoint, where one round asks the same handful of keys thousands of times.
#[derive(Debug, Default)]
struct AttrReaderReturnCache {
    shards: std::sync::OnceLock<Vec<AttrReaderReturnShard>>,
}

impl AttrReaderReturnCache {
    fn shards(&self) -> &Vec<AttrReaderReturnShard> {
        self.shards.get_or_init(|| {
            (0..16)
                .map(|_| std::sync::RwLock::new(FxHashMap::default()))
                .collect()
        })
    }

    fn shard_index(key: &AttrReaderReturnKey) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        (hasher.finish() as usize) % 16
    }

    fn get(&self, key: &AttrReaderReturnKey) -> Option<Arc<AttrReaderReturn>> {
        let shards = self.shards.get()?;
        shards[Self::shard_index(key)]
            .read()
            .ok()?
            .get(key)
            .cloned()
    }

    fn insert(&self, key: AttrReaderReturnKey, entry: Arc<AttrReaderReturn>) {
        if let Ok(mut shard) = self.shards()[Self::shard_index(&key)].write() {
            shard.insert(key, entry);
        }
    }

    fn clear(&self) {
        if let Some(shards) = self.shards.get() {
            for shard in shards {
                if let Ok(mut guard) = shard.write() {
                    guard.clear();
                    guard.shrink_to_fit();
                }
            }
        }
    }
}

/// how owner cache hits are returned: a single owner is `Direct`, subclass/includer fallback is `Union`.
#[derive(Debug, Clone, Copy)]
enum OwnerListKind {
    Direct,
    Union,
}

type OwnerListEntry = Option<(OwnerListKind, Arc<[(Sym, bool)]>)>;
type OwnerLookupKey = (SharedName, SharedName, bool);

/// method-owner cache (sharded): memoizes ownership after structure freeze (including negative results). Avoids lock contention during parallel prewarm.
#[derive(Debug, Default)]
struct OwnerLookupCache {
    shards: std::sync::OnceLock<Vec<std::sync::RwLock<FxHashMap<OwnerLookupKey, OwnerListEntry>>>>,
}

impl OwnerLookupCache {
    fn shard_index(key: &OwnerLookupKey) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        (hasher.finish() as usize) % 16
    }

    fn get(&self, key: &OwnerLookupKey) -> Option<OwnerListEntry> {
        let shards = self.shards.get()?;
        shards[Self::shard_index(key)]
            .read()
            .ok()?
            .get(key)
            .cloned()
    }

    fn insert(&self, key: OwnerLookupKey, entry: OwnerListEntry) {
        let shards = self.shards.get_or_init(|| {
            (0..16)
                .map(|_| std::sync::RwLock::new(FxHashMap::default()))
                .collect()
        });
        if let Ok(mut shard) = shards[Self::shard_index(&key)].write() {
            shard.insert(key, entry);
        }
    }

    fn clear(&self) {
        if let Some(shards) = self.shards.get() {
            for shard in shards {
                if let Ok(mut guard) = shard.write() {
                    guard.clear();
                    guard.shrink_to_fit();
                }
            }
        }
    }
}

/// Names other source files declare, read before their bodies are analyzed.
#[derive(Debug, Clone, Default)]
pub(crate) struct SourceDeclarationIndex {
    namespaces: FxHashSet<Box<str>>,
    /// `Owner.method` -> the keys of the literal Hash its body is.
    literal_hash_methods: FxHashMap<Box<str>, Box<[Box<str>]>>,
    /// Class -> instance methods its body may define over a column accessor.
    accessor_overrides: FxHashMap<Sym, FxHashSet<Sym>>,
    /// Every method name in `accessor_overrides`, to rule a name out without a class lookup.
    accessor_override_names: FxHashSet<Box<str>>,
}

impl SourceDeclarationIndex {
    fn is_empty(&self) -> bool {
        self.namespaces.is_empty()
            && self.literal_hash_methods.is_empty()
            && self.accessor_overrides.is_empty()
    }

    fn extend(&mut self, other: &Self) {
        self.namespaces.extend(other.namespaces.iter().cloned());
        for (method, keys) in &other.literal_hash_methods {
            self.literal_hash_methods
                .insert(method.clone(), keys.clone());
        }
        for (class, names) in &other.accessor_overrides {
            self.accessor_overrides
                .entry(*class)
                .or_default()
                .extend(names.iter().copied());
        }
        self.accessor_override_names
            .extend(other.accessor_override_names.iter().cloned());
    }
}

/// A fact about one definition: its class, its name, and where it is defined, since a later
/// `def` of the same name may or may not be the one calls find.
pub(crate) type MethodFactKey = (Sym, Sym, SourceLocation);

/// What a source `def` tells the registry beyond its signature (see `set_convention_facts`).
#[derive(Debug, Default)]
pub(crate) struct ConventionFacts {
    /// The body is only `raise NotImplementedError`.
    pub(crate) is_abstract: bool,
    /// The method of a module ends in a self call to this method.
    pub(crate) tail_self_call: Option<String>,
    /// The name makes the method `void` by convention, and its return still waits on a call.
    pub(crate) void_when_unknown: bool,
}

impl ConventionFacts {
    pub(crate) fn any(&self) -> bool {
        self.is_abstract || self.void_when_unknown || self.tail_self_call.is_some()
    }
}

#[derive(Debug, Default)]
pub struct TypeRegistry {
    // boxed: a 392-byte `ClassData` inline makes the map shell dominate per-file snapshots.
    class_data: class_table::ClassTable,
    /// boxed: none of these are populated in a per-file snapshot, and their empty map
    /// headers would otherwise add 336B to every one of them.
    cold_tail: Option<Box<RegistryColdTail>>,
    // Classes this engine defined or extended during the current analysis pass
    // (not copied by workspace preload). Used to scope Full resolution to the
    // file being analyzed; `ClassData.file_path` is first-writer-wins so Object
    // keeps the stdlib path.
    file_contribution_names: HashSet<String>,
    file_contribution_method_names: HashSet<Sym>,
    name_pool_enabled: bool,
    has_mixin_hook_mixins: bool,
    has_mixin_hook_methods: bool,
    mixin_hook_mixins_applied: bool,
    has_includer_bound_dsl: bool,
    includer_bound_dsl_applied: bool,
    has_source_base_case_equality_override: bool,
    has_source_numeric_case_equality_override: bool,
    has_source_block_given_override: bool,
    /// Classes and modules the workspace's sources declare under a namespace (`Core::Ctx`). A
    /// file analyzed alone names them before the other files are merged.
    /// What each source file declares, for the CLI's one-file analyses to read before the merge.
    source_declarations: Arc<SourceDeclarationIndex>,
    /// Lazy RBI declarations exist, so a method surface is complete only when they back it.
    generated_artifacts_present: bool,
    /// skip the dirty-synthesis path entirely for registries with no dirty patterns (avoids per-miss matching cost for non-Rails).
    has_dirty_patterns: bool,
    /// Returns that read their own parameters, kept before the callers' merged argument types
    /// replace those parameters, so a caller whose argument is unknown can read them again.
    param_dependent_returns: FxHashMap<(Sym, Sym, bool), Type>,
    /// Instance methods whose names make them `void` by convention, but whose returns were still
    /// deferred when collected. Each is `void` only if its return stays unknown.
    void_when_unknown_returns: FxHashSet<MethodFactKey>,
    /// Instance methods whose body is only `raise NotImplementedError`: a definition to replace.
    abstract_methods: FxHashSet<MethodFactKey>,
    /// Instance methods of modules whose last statement is a self call, with the method called.
    tail_self_calls: FxHashMap<MethodFactKey, Sym>,
    /// The names in `tail_self_calls`, to pass over other calls quickly.
    tail_self_call_names: FxHashSet<Sym>,
    /// Module methods whose return `settle_abstract_self_call_returns` replaced with the union of
    /// the includers' definitions: a call on one includer still reads only that includer's.
    settled_abstract_returns: FxHashSet<(Sym, Sym)>,
    /// resolved-param cache: valid because the registry is immutable during resolution. Call `invalidate_resolve_cache` after mutation.
    resolve_params_cache: ParamCache,
    /// frozen param cache: write-locked to make parallel render deterministic. Inserting under the degraded guard would leak scheduling-dependent signatures.
    resolve_params_cache_frozen: std::sync::atomic::AtomicBool,
    /// owner lookup cache: only consulted after structural mutation completes (`owner_lookup_cache_enabled`).
    owner_lookup_cache: OwnerLookupCache,
    owner_lookup_cache_enabled: std::sync::atomic::AtomicBool,
    /// attr-reader return cache: only consulted while `attr_reader_return_cache_enabled`,
    /// i.e. inside one method-return-ref fixpoint round, where the registry is frozen.
    attr_reader_return_cache: AttrReaderReturnCache,
    attr_reader_return_cache_enabled: std::sync::atomic::AtomicBool,
    first_owner_cache: FirstOwnerCache,
    /// Ancestor walks during inference; every change to methods, mixins or classes clears it.
    owner_walk_memo: std::sync::RwLock<OwnerWalkMemo>,
    call_site_index: CallSiteIndexCache,
    /// method aliases unresolved during merge are re-resolved by `finalize_pending_method_aliases` after full load.
    pending_method_aliases: Vec<PendingMethodAlias>,
    /// forward references inside scoped types are resolved in lexical order by `finalize_pending_scoped_type_refs` after merge.
    pending_scoped_type_refs: Vec<PendingScopedTypeRef>,
    /// Source methods whose bodies are being inferred, so they are not registered yet.
    inferring_method_bodies: Vec<(Sym, Sym)>,
    /// The project's Rails version; `None` means the latest stable release, as in the engine.
    rails_version: Option<crate::project::RailsVersion>,
    /// ActiveSupport's String inflections answer on the deferred path, where no engine runs.
    rails_string_inflections: bool,
    /// Rails mixes view helper modules into the view, so their methods run there too.
    rails_view_helpers: bool,
}

/// Registry state a per-file snapshot never populates, kept behind one box.
#[derive(Debug, Default, Clone)]
struct RegistryColdTail {
    type_aliases: HashMap<String, Type>,
    global_variables: HashMap<String, Type>,
    method_block_meta: FxHashMap<SharedName, ClassMethodBlockMeta>,
    body_fact_class_names: HashSet<String>,
    name_pool: HashSet<SharedName>,
    /// Reverse index: superclass name -> list of direct subclass names.
    /// Built lazily by `build_subclass_index` and invalidated on class mutations.
    subclass_index: Option<FxHashMap<SharedName, Vec<SharedName>>>,
    /// reverse lookup of module includers (built together with `build_subclass_index`): turns the including-classes fallback from an O(N) scan into O(1).
    module_includer_index: Option<FxHashMap<SharedName, Vec<SharedName>>>,
    /// known gem/Rails namespaces: suppress `unresolved_constant` even without bundled types.
    known_constant_namespaces: HashSet<String>,
    /// Library classes this registry does not hold, with their type parameter counts, so
    /// rendering knows the names and writes `Set` as `Set[untyped]`.
    external_type_param_counts: FxHashMap<String, usize>,
}

fn empty_registry_cold_tail() -> &'static RegistryColdTail {
    use std::sync::OnceLock;
    static EMPTY: OnceLock<RegistryColdTail> = OnceLock::new();
    EMPTY.get_or_init(RegistryColdTail::default)
}

/// Bounds one method-return slot's deferred-reference expansion without
/// imposing a low fixed depth on normal recursive inference.
struct GlobalResolveBudget {
    remaining_nodes: usize,
    exhausted: bool,
    /// The slot being resolved. A return-position cycle back to it adds nothing to its least fixpoint.
    cycle_root: Option<(Sym, Sym)>,
    /// Whether the slot being resolved is a singleton method; receiver calls tell the two apart.
    cycle_root_singleton: Option<bool>,
    /// How many non-union type constructors enclose the current node. Only `0` is return position.
    nesting: usize,
    /// Methods entered through a receiver call and still being resolved.
    receiver_hops: FxHashSet<(Sym, Sym, bool)>,
    /// Counts cut cycles: a result computed without one does not depend on where it was asked.
    cycle_cuts: usize,
}

impl GlobalResolveBudget {
    const NODE_LIMIT: usize = 100_000;

    fn new() -> Self {
        Self {
            remaining_nodes: Self::NODE_LIMIT,
            exhausted: false,
            cycle_root: None,
            cycle_root_singleton: None,
            nesting: 0,
            receiver_hops: FxHashSet::default(),
            cycle_cuts: 0,
        }
    }

    fn is_cycle_root(&self, hop: (Sym, Sym, bool)) -> bool {
        self.cycle_root == Some((hop.0, hop.1)) && self.cycle_root_singleton == Some(hop.2)
    }

    fn consume(&mut self) -> bool {
        if self.remaining_nodes == 0 {
            crate::guard_stats::hit(crate::guard_stats::Guard::GlobalRefBudget);
            self.exhausted = true;
            return false;
        }
        self.remaining_nodes -= 1;
        true
    }

    fn is_exhausted(&self) -> bool {
        self.exhausted
    }
}

impl Clone for TypeRegistry {
    fn clone(&self) -> Self {
        Self {
            class_data: self.class_data.clone(),
            cold_tail: self.cold_tail.clone(),
            file_contribution_names: self.file_contribution_names.clone(),
            file_contribution_method_names: self.file_contribution_method_names.clone(),
            name_pool_enabled: self.name_pool_enabled,
            has_mixin_hook_mixins: self.has_mixin_hook_mixins,
            has_mixin_hook_methods: self.has_mixin_hook_methods,
            mixin_hook_mixins_applied: self.mixin_hook_mixins_applied,
            has_includer_bound_dsl: self.has_includer_bound_dsl,
            includer_bound_dsl_applied: self.includer_bound_dsl_applied,
            has_source_base_case_equality_override: self.has_source_base_case_equality_override,
            has_source_numeric_case_equality_override: self
                .has_source_numeric_case_equality_override,
            has_source_block_given_override: self.has_source_block_given_override,
            source_declarations: self.source_declarations.clone(),
            generated_artifacts_present: self.generated_artifacts_present,
            has_dirty_patterns: self.has_dirty_patterns,
            param_dependent_returns: self.param_dependent_returns.clone(),
            void_when_unknown_returns: self.void_when_unknown_returns.clone(),
            abstract_methods: self.abstract_methods.clone(),
            tail_self_calls: self.tail_self_calls.clone(),
            tail_self_call_names: self.tail_self_call_names.clone(),
            settled_abstract_returns: self.settled_abstract_returns.clone(),
            resolve_params_cache: ParamCache::default(),
            resolve_params_cache_frozen: std::sync::atomic::AtomicBool::new(false),
            owner_lookup_cache: OwnerLookupCache::default(),
            owner_lookup_cache_enabled: std::sync::atomic::AtomicBool::new(false),
            attr_reader_return_cache: AttrReaderReturnCache::default(),
            attr_reader_return_cache_enabled: std::sync::atomic::AtomicBool::new(false),
            first_owner_cache: FirstOwnerCache::default(),
            owner_walk_memo: Default::default(),
            call_site_index: CallSiteIndexCache::default(),
            pending_method_aliases: self.pending_method_aliases.clone(),
            pending_scoped_type_refs: self.pending_scoped_type_refs.clone(),
            inferring_method_bodies: Vec::new(),
            rails_version: self.rails_version,
            rails_string_inflections: self.rails_string_inflections,
            rails_view_helpers: self.rails_view_helpers,
        }
    }
}

/// a single method alias (`alias hi hello`). `new_name` is an alias for `old_name`.
#[derive(Debug, Clone, PartialEq)]
pub struct MethodAlias {
    pub new_name: String,
    pub old_name: String,
    pub is_singleton: bool,
    pub loc: Option<SourceLocation>,
}

/// pending info for a method alias that couldn't be resolved at merge time. Pushed when the class/
/// module holding the target hasn't been merged yet; re-resolved during finalize after full load.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PendingMethodAlias {
    pub(crate) class_name: String,
    pub(crate) old_name: String,
    pub(crate) new_name: String,
    pub(crate) is_singleton: bool,
}

/// pending nominal forward reference inside a type: per-file only has the bare name; finalize writes it back in lexical order after merge.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PendingScopedTypeRef {
    /// the owner class that holds the method (where the reader/writer gets registered).
    pub(crate) owner_class: String,
    /// the method name to write back (`memcache` for the reader, `memcache=` for the writer).
    pub(crate) method_name: String,
    pub(crate) is_singleton: bool,
    pub(crate) declaration_scope: String,
    /// the type keeps the nominal name (`Memcache` / `::Foo::Bar`) exactly as written in source.
    /// a bare nominal is `Class(name)`, a compound type is e.g. `Array[Class(name)]`.
    pub(crate) raw_type: Type,
}

impl TypeRegistry {
    #[doc(hidden)]
    pub fn record_source_case_equality_overrides(
        &mut self,
        base_class_dispatch: bool,
        numeric_dispatch: bool,
        block_given_override: bool,
    ) {
        self.has_source_base_case_equality_override |= base_class_dispatch;
        self.has_source_numeric_case_equality_override |= numeric_dispatch;
        self.has_source_block_given_override |= block_given_override;
    }

    pub(crate) fn has_source_base_case_equality_override(&self) -> bool {
        self.has_source_base_case_equality_override
    }

    pub(crate) fn has_source_numeric_case_equality_override(&self) -> bool {
        self.has_source_numeric_case_equality_override
    }

    pub(crate) fn has_source_block_given_override(&self) -> bool {
        self.has_source_block_given_override
    }

    pub fn record_source_declarations(
        &mut self,
        declarations: crate::analysis::SourceDeclarations,
    ) {
        let index = Arc::make_mut(&mut self.source_declarations);
        index.namespaces.extend(
            declarations
                .namespaces
                .into_iter()
                .map(String::into_boxed_str),
        );
        for (method, keys) in declarations.literal_hash_methods {
            let keys: Box<[Box<str>]> = keys.into_iter().map(String::into_boxed_str).collect();
            index
                .literal_hash_methods
                .insert(method.into_boxed_str(), keys);
        }
        // Only a column of some table has a generated accessor to replace.
        let columns: FxHashSet<&str> = self
            .class_data
            .values()
            .filter_map(|data| data.cold().dirty_method_pattern.as_ref())
            .flat_map(|pattern| pattern.columns.iter().map(|(column, _)| column.as_str()))
            .collect();
        let index = Arc::make_mut(&mut self.source_declarations);
        for (class, names) in declarations.accessor_overrides.names {
            let names: Vec<&String> = names
                .iter()
                .filter(|name| columns.contains(name.as_str()))
                .collect();
            if names.is_empty() {
                continue;
            }
            index
                .accessor_override_names
                .extend(names.iter().map(|name| name.as_str().into()));
            index
                .accessor_overrides
                .entry(Sym::new(&class))
                .or_default()
                .extend(names.into_iter().map(Sym::new));
        }
    }

    pub(crate) fn source_declares_namespace(&self, name: &str) -> bool {
        self.source_declarations.namespaces.contains(name)
    }

    pub(crate) fn has_source_accessor_overrides(&self) -> bool {
        !self.source_declarations.accessor_overrides.is_empty()
    }

    /// The instance methods the body of `class_name` in some source may define over a column
    /// accessor (see `analysis::source_accessor_overrides`).
    pub(crate) fn source_accessor_overrides(&self, class_name: &str) -> Option<&FxHashSet<Sym>> {
        self.source_declarations
            .accessor_overrides
            .get(&Sym::new(class_name))
    }

    /// The keys of the literal Hash `owner.method` returns in some source file.
    pub(crate) fn source_literal_hash_keys(
        &self,
        owner: &str,
        method: &str,
    ) -> Option<Vec<String>> {
        self.source_declarations
            .literal_hash_methods
            .get(format!("{owner}.{method}").as_str())
            .map(|keys| keys.iter().map(|key| key.to_string()).collect())
    }

    fn carry_source_namespaces(&mut self, other: &TypeRegistry) {
        if self.source_declarations.is_empty() {
            self.source_declarations = other.source_declarations.clone();
        } else if !Arc::ptr_eq(&self.source_declarations, &other.source_declarations) {
            Arc::make_mut(&mut self.source_declarations).extend(&other.source_declarations);
        }
    }

    pub(crate) fn push_pending_method_alias(&mut self, pending: PendingMethodAlias) {
        // don't duplicate the same entry (so pending entries don't grow unbounded when
        // the same per-file registry gets merged in multiple times via lazy merge).
        if !self.pending_method_aliases.contains(&pending) {
            self.pending_method_aliases.push(pending);
        }
    }

    pub(crate) fn take_pending_method_aliases(&mut self) -> Vec<PendingMethodAlias> {
        std::mem::take(&mut self.pending_method_aliases)
    }

    pub(crate) fn push_pending_scoped_type_ref(&mut self, pending: PendingScopedTypeRef) {
        // same as method aliases: reject duplicates so pending entries don't grow unbounded
        // even if the same per-file registry gets merged in multiple times via lazy merge.
        if !self.pending_scoped_type_refs.contains(&pending) {
            self.pending_scoped_type_refs.push(pending);
        }
    }

    pub(crate) fn take_pending_scoped_type_refs(&mut self) -> Vec<PendingScopedTypeRef> {
        std::mem::take(&mut self.pending_scoped_type_refs)
    }

    /// record a method alias (`alias new old`). An alias with the same (new, is_singleton)
    /// is overwritten by the later one (last-write-wins, respecting re-aliasing).
    pub(crate) fn record_method_alias(
        &mut self,
        class_name: &str,
        new_name: String,
        old_name: String,
        is_singleton: bool,
        loc: Option<SourceLocation>,
    ) {
        if new_name == old_name {
            return;
        }
        let cold = self.class_data_mut(class_name).cold_mut();
        cold.method_aliases
            .retain(|a| !(a.new_name == new_name && a.is_singleton == is_singleton));
        cold.method_aliases.push(MethodAlias {
            new_name,
            old_name,
            is_singleton,
            loc,
        });
    }

    pub(crate) fn method_is_aliased(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        self.class_data.get(class_name).is_some_and(|data| {
            data.cold().method_aliases.iter().any(|alias| {
                alias.is_singleton == is_singleton
                    && (alias.old_name == method_name || alias.new_name == method_name)
            })
        })
    }

    /// `alias_method` captures the definition visible when it runs. An alias whose target was not
    /// visible yet stays bound to `class#name` by name; once the class itself defines `name`
    /// afterwards, that binding would wrongly see the new body, so rebind it above the class.
    pub(crate) fn rebind_aliases_before_redefinition(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        let Some(data) = self.class_data.get(class_name) else {
            return;
        };
        let late_binding = Type::MethodReturnRef(class_name.into(), method_name.into());
        let late_aliases: Vec<Sym> = data
            .cold()
            .method_aliases
            .iter()
            .filter(|alias| alias.old_name == method_name && alias.is_singleton == is_singleton)
            .map(|alias| Sym::new(&alias.new_name))
            .filter(|new_name| {
                Self::method_for_lookup_kind(data, new_name, Some(is_singleton))
                    .is_some_and(|method| method.raw_return_type == late_binding)
            })
            .collect();
        if late_aliases.is_empty() {
            return;
        }
        // Without a visible definition above the class, the captured body is unknown. A bare
        // superclass ref would not do: its subclass fallback finds this redefinition again.
        let captured = self
            .super_method_targets(class_name, method_name, is_singleton)
            .into_iter()
            .next()
            .map_or(Type::Untyped, |(owner, _)| {
                Type::MethodReturnRef(owner.as_str().into(), method_name.into())
            });
        for new_name in late_aliases {
            self.update_method_return_type_variant(
                class_name,
                new_name.as_str(),
                is_singleton,
                captured.clone(),
            );
        }
    }

    /// follow aliases within a class to resolve to the canonical (non-alias) method name. Cycles
    /// are cut off by `MAX_RESOLVE_DEPTH`.
    pub(crate) fn canonical_method_name(
        &self,
        class_name: &str,
        name: &str,
        is_singleton: bool,
    ) -> String {
        let Some(data) = self.class_data.get(class_name) else {
            return name.to_string();
        };
        let mut current = name.to_string();
        for _ in 0..MAX_RESOLVE_DEPTH {
            let Some(alias) = data
                .cold()
                .method_aliases
                .iter()
                .find(|a| a.new_name == current && a.is_singleton == is_singleton)
            else {
                return current;
            };
            if alias.old_name == current {
                return current;
            }
            current = alias.old_name.clone();
        }
        current
    }

    /// union call sites within an alias group (Ruby aliases share the same body). Done once, after recording and before param resolution.
    pub fn merge_alias_call_sites(&mut self) {
        let class_names: Vec<String> = self
            .class_data
            .iter()
            .filter(|(_, d)| !d.cold().method_aliases.is_empty())
            .map(|(n, _)| n.to_string())
            .collect();
        for class_name in class_names {
            let Some(data) = self.class_data.get(class_name.as_str()) else {
                continue;
            };
            // collect all names involved in aliasing and group them by canonical name.
            let mut names: Vec<(String, bool)> = Vec::new();
            for a in &data.cold().method_aliases {
                names.push((a.new_name.clone(), a.is_singleton));
                names.push((a.old_name.clone(), a.is_singleton));
            }
            names.sort();
            names.dedup();
            let mut groups: FxHashMap<(String, bool), Vec<String>> = FxHashMap::default();
            for (name, is_singleton) in names {
                let canon = self.canonical_method_name(&class_name, &name, is_singleton);
                groups.entry((canon, is_singleton)).or_default().push(name);
            }

            let mut additions: Vec<CallSite> = Vec::new();
            {
                let data = &self.class_data[class_name.as_str()];
                for ((_canon, is_singleton), members) in &groups {
                    if members.len() < 2 {
                        // skip standalone names (no need to aggregate call sites).
                        continue;
                    }
                    let member_set: std::collections::HashSet<&str> =
                        members.iter().map(String::as_str).collect();
                    let union: Vec<CallSite> = data
                        .call_sites
                        .iter()
                        .filter(|cs| {
                            cs.method_is_singleton == *is_singleton
                                && member_set.contains(cs.method_name.as_ref())
                        })
                        .cloned()
                        .collect();
                    for member in members {
                        for cs in &union {
                            if cs.method_name.as_ref() != member.as_str() {
                                let mut copy = cs.clone();
                                copy.method_name = Arc::from(member.as_str());
                                additions.push(copy);
                            }
                        }
                    }
                }
            }
            if !additions.is_empty() {
                let data = self
                    .class_data
                    .get_mut(class_name.as_str())
                    .expect("class exists");
                data.call_sites.extend(additions);
                data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
            }
        }
    }
}

impl TypeRegistry {
    /// Guards pathological nesting. Each call in a chain takes a few levels, so ordinary code
    /// (gitlab reaches 65) must stay well below it; cycles are cut by `DeferredVisiting`.
    const DEFERRED_REF_MAX_DEPTH: usize = 256;
    const GLOBAL_REF_MAX_DEPTH: usize = 12;
    /// exceeding the `resolve_params_cache` limit drops the whole map (coarser than LRU but O(1) cap, avoids `Vec<Param>` bloat in long-lived LSP sessions).
    const RESOLVE_PARAMS_CACHE_CAP: usize = 8192;

    fn intern_name(&mut self, name: &str) -> SharedName {
        if !self.name_pool_enabled {
            return Arc::<str>::from(name);
        }
        if let Some(existing) = self.tail().name_pool.get(name) {
            return existing.clone();
        }
        let shared = Arc::<str>::from(name);
        self.tail_mut().name_pool.insert(shared.clone());
        shared
    }

    fn intern_shared_name(&mut self, name: &SharedName) -> SharedName {
        if !self.name_pool_enabled {
            return name.clone();
        }
        if let Some(existing) = self.tail().name_pool.get(name.as_ref()) {
            return existing.clone();
        }
        self.tail_mut().name_pool.insert(name.clone());
        name.clone()
    }

    fn shared_name(&self, name: &str) -> SharedName {
        if !self.name_pool_enabled {
            return Arc::<str>::from(name);
        }
        self.tail()
            .name_pool
            .get(name)
            .cloned()
            .unwrap_or_else(|| Arc::<str>::from(name))
    }

    // after freezing, only drop the collection-only scaffolding (`fingerprints` / `body_fact` / `name_pool`).
    pub fn drop_transient_collection_state(&mut self) {
        for mut data in self.class_data.values_mut() {
            if data.call_site_fingerprints.is_some() {
                data.write().call_site_fingerprints = None;
            }
        }
        if let Some(tail) = self.tail_opt_mut() {
            tail.body_fact_class_names.clear();
            tail.body_fact_class_names.shrink_to_fit();
            tail.name_pool.clear();
            tail.name_pool.shrink_to_fit();
        }
    }
    pub fn mark_mixins_external(&mut self) {
        for mut data in self.class_data.values_mut() {
            let all_external = data.mixins.iter().all(|mixin| mixin.external_source)
                && data
                    .hook_mixins()
                    .is_none_or(|hooks| hooks.iter_all().all(|mixin| mixin.external_source));
            if all_external {
                continue;
            }
            let data = data.write();
            for mixin in &mut data.mixins {
                mixin.external_source = true;
            }
            if let Some(hooks) = data.hook_mixins_if_any_mut() {
                for mixin in hooks.iter_mut_all() {
                    mixin.external_source = true;
                }
            }
        }
    }

    pub fn shrink_to_fit_after_compact(&mut self) {
        self.class_data.shrink_to_fit();
        for mut data in self.class_data.values_mut() {
            data.write().shrink_to_fit_after_compact();
        }
        let name_pool_enabled = self.name_pool_enabled;
        if let Some(tail) = self.tail_opt_mut() {
            tail.type_aliases.shrink_to_fit();
            tail.global_variables.shrink_to_fit();
            tail.method_block_meta.shrink_to_fit();
            tail.body_fact_class_names.shrink_to_fit();
            // drop unreferenced name pool entries after compaction (don't keep every analyzed name pinned).
            if name_pool_enabled {
                tail.name_pool.shrink_to_fit();
            }
        }
        // bulk-drop the lookup cache: avoids shard/memo dead weight across thousands of per-file snapshots.
        self.resolve_params_cache.deallocate();
        self.owner_lookup_cache = OwnerLookupCache::default();
        self.first_owner_cache = FirstOwnerCache::default();
        self.call_site_index = CallSiteIndexCache::default();
    }

    // compact after batch freeze: keep the param cache to avoid breaking `Arc` sharing via `make_mut`.
    pub fn compact_after_batch_freeze(&mut self) {
        self.drop_transient_collection_state();
        // `call_sites` can't be dropped because render references it for attr-reader/block return types (pruning would change render output).
        self.class_data.shrink_to_fit();
        for mut data in self.class_data.values_mut() {
            data.write().shrink_containers_after_freeze();
        }
        if let Some(tail) = self.tail_opt_mut() {
            tail.type_aliases.shrink_to_fit();
            tail.global_variables.shrink_to_fit();
            tail.method_block_meta.shrink_to_fit();
        }
    }

    pub fn deep_breakdown(&self, seen: &mut FxHashSet<usize>) -> RegistryDeepBytes {
        let mut b = RegistryDeepBytes::default();
        b.container_bytes += map_shell_bytes(
            self.class_data.len(),
            std::mem::size_of::<Sym>() + std::mem::size_of::<Box<ClassData>>(),
        );
        b.container_bytes += self.class_data.len() * std::mem::size_of::<ClassData>();
        for data in self.class_data.values() {
            // key name bytes live in the global interner, attributed separately.
            b.container_bytes += data.container_bytes();
            b.constant_ivar_bytes += data.constant_ivar_bytes();
            // shared chunks are only charged to the first walk that reaches them (dedup via `Arc`
            // pointer). Shares the same seen-set with the snapshot-side summary.
            data.call_sites.for_each_attribution(|unit| match unit {
                CallSiteAttribution::SharedChunk(ptr, sites) => {
                    if !seen.insert(ptr) {
                        return;
                    }
                    for call_site in sites {
                        b.call_site_count += 1;
                        b.call_site_bytes += call_site.deep_bytes();
                    }
                }
                CallSiteAttribution::OwnedSite(call_site) => {
                    b.call_site_count += 1;
                    b.call_site_bytes += call_site.deep_bytes();
                }
            });
            for method in &data.methods {
                b.methods_walked += 1;
                if seen.insert(Arc::as_ptr(method) as usize) {
                    b.methods_new += 1;
                    b.method_body_bytes += method.deep_bytes();
                } else {
                    b.methods_shared_prior += 1;
                }
            }
        }
        b.container_bytes += map_shell_bytes(
            self.tail().method_block_meta.len(),
            std::mem::size_of::<(SharedName, ClassMethodBlockMeta)>(),
        );
        for meta in self.tail().method_block_meta.values() {
            b.container_bytes += meta.deep_bytes();
        }
        b.container_bytes += map_shell_bytes(self.tail().name_pool.len(), 16);
        b.container_bytes += self
            .tail()
            .name_pool
            .iter()
            .map(|name| name.len() + 16)
            .sum::<usize>();
        b.container_bytes += map_shell_bytes(
            self.tail().body_fact_class_names.len(),
            std::mem::size_of::<String>(),
        );
        b.total_bytes =
            b.container_bytes + b.constant_ivar_bytes + b.call_site_bytes + b.method_body_bytes;
        b
    }

    /// holder aggregation for `TYDA_MEMORY_BREAKDOWN` (off the hot path).
    pub fn memory_breakdown(&self) -> RegistryMemoryBreakdown {
        let mut b = RegistryMemoryBreakdown {
            classes: self.class_data.len(),
            ..Default::default()
        };
        for data in self.class_data.values() {
            b.methods_total += data.methods.len();
            for method in &data.methods {
                if Arc::strong_count(method) > 1 {
                    b.methods_shared += 1;
                }
            }
            b.call_sites_total += data.call_sites.len();
            b.constants_total += data.constants.len();
            b.ivars_total += data.ivars.len()
                + data.cold().singleton_ivars.len()
                + data.cold().class_variables.len();
        }
        b.param_cache_entries = self.resolve_params_cache.len();
        b.name_pool_entries = self.tail().name_pool.len();
        b
    }

    /// Estimated resident bytes of `resolve_params_cache`, for `TYDA_MEMORY_BREAKDOWN` reporting.
    pub fn resolve_params_cache_deep_bytes(&self) -> usize {
        self.resolve_params_cache.deep_bytes()
    }

    fn intern_method_block_meta_inner(&mut self, meta: &mut MethodBlockMeta) {
        if let Some((name, is_singleton)) = meta.forwarded_block.take() {
            meta.forwarded_block = Some((self.intern_shared_name(&name), is_singleton));
        }
    }

    fn intern_call_site(&mut self, call_site: &mut CallSite) {
        call_site.method_name = self.intern_shared_name(&call_site.method_name);
        let keyword_arg_types = std::mem::take(&mut call_site.keyword_arg_types);
        call_site.keyword_arg_types = keyword_arg_types
            .into_iter()
            .map(|(name, ty)| (self.intern_shared_name(&name), ty))
            .collect();
        if let Some(context) = &mut call_site.caller_context {
            context.class_name = self.intern_shared_name(&context.class_name);
            context.method_name = self.intern_shared_name(&context.method_name);
        }
    }

    fn intern_passthroughs(
        &mut self,
        passthroughs: HashMap<String, Vec<String>>,
    ) -> FxHashMap<SharedName, Vec<SharedName>> {
        passthroughs
            .into_iter()
            .map(|(param_name, targets)| {
                (
                    self.intern_name(&param_name),
                    targets
                        .into_iter()
                        .map(|target| self.intern_name(&target))
                        .collect(),
                )
            })
            .collect()
    }

    fn mark_class_has_method_body_facts(&mut self, class_name: &str) {
        let names = &mut self.tail_mut().body_fact_class_names;
        if !names.contains(class_name) {
            names.insert(class_name.to_string());
        }
    }

    fn call_site_summary_key(call_site: &CallSite) -> CallSiteSummaryKey {
        (
            call_site.method_name.clone(),
            call_site.method_is_singleton,
            call_site.caller_context.as_ref().map(|context| {
                (
                    context.class_name.clone(),
                    context.method_name.clone(),
                    context.method_is_singleton,
                )
            }),
        )
    }

    fn push_or_merge_call_site(grouped: &mut GroupedCallSites, call_site: CallSite) {
        let key = Self::call_site_summary_key(&call_site);
        grouped.push(key, call_site);
    }

    fn merge_summarized_call_sites(
        data: &mut ClassData,
        new_sites: impl IntoIterator<Item = CallSite>,
    ) {
        let mut grouped = GroupedCallSites::default();
        for site in data.call_sites.take_all() {
            Self::push_or_merge_call_site(&mut grouped, site);
        }
        for site in new_sites {
            Self::push_or_merge_call_site(&mut grouped, site);
        }
        data.call_sites.replace_with(grouped.into_sites().collect());
        data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
        data.has_pending_call_site_summary = false;
    }

    fn positional_param_count(param_infos: &[ParamInfo]) -> usize {
        param_infos
            .iter()
            .filter(|pi| {
                matches!(
                    pi.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .count()
    }

    pub(crate) fn synthesize_keyword_hash_arg(
        call_site: &CallSite,
        param_infos: &[ParamInfo],
    ) -> Vec<Type> {
        let mut arg_types = call_site.arg_types.clone();
        if call_site.keyword_arg_types.is_empty() || argument_binding::accepts_keywords(param_infos)
        {
            return arg_types;
        }
        arg_types.push(argument_binding::keyword_hash_argument(
            call_site
                .keyword_arg_types
                .iter()
                .map(|(name, ty)| (name.as_ref(), ty)),
        ));
        arg_types
    }

    /// The positional arguments of a call site as evidence for the parameters.
    fn call_site_argument_evidence(
        &self,
        call_site: &CallSite,
        param_infos: &[ParamInfo],
    ) -> Vec<Type> {
        let mut arg_types = Self::synthesize_keyword_hash_arg(call_site, param_infos);
        for arg_type in &mut arg_types {
            if arg_type.contains_block_yield_ref() {
                *arg_type = self.without_unanswered_block_yields(arg_type);
            }
        }
        arg_types
    }

    /// A keyword argument of a call site as evidence for the parameter.
    fn keyword_argument_evidence<'t>(&self, ty: &'t Type) -> std::borrow::Cow<'t, Type> {
        if ty.contains_block_yield_ref() {
            std::borrow::Cow::Owned(self.without_unanswered_block_yields(ty))
        } else {
            std::borrow::Cow::Borrowed(ty)
        }
    }

    pub(crate) fn merge_call_site_positional_types(
        &self,
        param_types: &mut [Vec<Type>],
        call_site: &CallSite,
        param_infos: &[ParamInfo],
    ) {
        let arg_types = self.call_site_argument_evidence(call_site, param_infos);
        Self::merge_resolved_positional_arg_types(
            param_types,
            &arg_types,
            call_site.open_splat,
            param_infos,
        );
    }

    fn merge_resolved_positional_arg_types(
        param_types: &mut [Vec<Type>],
        arg_types: &[Type],
        open_splat: Option<u16>,
        param_infos: &[ParamInfo],
    ) {
        let positional_infos: Vec<&ParamInfo> = param_infos
            .iter()
            .filter(|pi| {
                matches!(
                    pi.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        let bound = match open_splat {
            Some(index) => argument_binding::bind_positional_arguments_with_open_splat(
                &positional_infos,
                arg_types,
                usize::from(index),
            ),
            None => argument_binding::bind_positional_arguments(&positional_infos, arg_types),
        };
        for ((slot, arg_types), info) in param_types.iter_mut().zip(bound).zip(&positional_infos) {
            // An omitted optional argument takes its default value.
            if arg_types.is_empty()
                && open_splat.is_none()
                && info.kind == ParamKind::Optional
                && let Some(default_type) = &info.default_type
                && !Self::type_contains_param_ref_static(default_type)
            {
                Type::append_argument_parts(slot, default_type.clone());
            }
            for arg_type in arg_types {
                Type::append_argument_parts(slot, arg_type);
            }
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn begin_method_body(&mut self, class_name: &str, method_name: &str) {
        self.inferring_method_bodies
            .push((Sym::new(class_name), Sym::new(method_name)));
    }

    pub(crate) fn end_method_body(&mut self) {
        self.inferring_method_bodies.pop();
    }

    fn is_inferring_method_body(&self, class_name: Sym, method_name: Sym) -> bool {
        self.inferring_method_bodies
            .contains(&(class_name, method_name))
    }

    #[inline]
    fn tail(&self) -> &RegistryColdTail {
        match &self.cold_tail {
            Some(tail) => tail,
            None => empty_registry_cold_tail(),
        }
    }

    #[inline]
    fn tail_mut(&mut self) -> &mut RegistryColdTail {
        self.cold_tail.get_or_insert_with(Default::default)
    }

    /// `&mut` access that stays a no-op (and keeps the box unallocated) when the tail is empty.
    #[inline]
    fn tail_opt_mut(&mut self) -> Option<&mut RegistryColdTail> {
        self.cold_tail.as_deref_mut()
    }

    #[inline]
    fn invalidate_reverse_indexes(&mut self) {
        self.invalidate_owner_walks();
        if let Some(tail) = self.tail_opt_mut() {
            tail.subclass_index = None;
            tail.module_includer_index = None;
        }
    }

    pub fn add_external_type_param_counts<I: IntoIterator<Item = (String, usize)>>(
        &mut self,
        counts: I,
    ) {
        self.tail_mut().external_type_param_counts.extend(counts);
    }

    /// Whether a library's RBS that was read declares the class.
    pub fn is_external_class_name(&self, class_name: &str) -> bool {
        self.cold_tail
            .as_deref()
            .is_some_and(|tail| tail.external_type_param_counts.contains_key(class_name))
    }

    /// How many type parameters the class declares, from its own data or a library's RBS.
    pub fn class_type_param_count(&self, class_name: &str) -> usize {
        let own = self.get_class_type_params(class_name).len();
        if own > 0 {
            return own;
        }
        self.cold_tail
            .as_deref()
            .and_then(|tail| tail.external_type_param_counts.get(class_name))
            .copied()
            .unwrap_or(0)
    }

    /// framework (see field docs). Merges into any existing set.
    pub fn add_known_constant_namespaces<I: IntoIterator<Item = String>>(&mut self, names: I) {
        self.tail_mut().known_constant_namespaces.extend(names);
    }
    pub fn is_known_constant_namespace(&self, name: &str) -> bool {
        if self.tail().known_constant_namespaces.is_empty() {
            return false;
        }
        let root = name.trim_scope_prefix().split("::").next().unwrap_or(name);
        self.tail().known_constant_namespaces.contains(root)
    }

    pub fn new_pooled() -> Self {
        Self {
            name_pool_enabled: true,
            ..Self::default()
        }
    }
    /// Destructive holder-bisection for the memory-breakdown bench only.
    #[cfg(test)]
    pub fn debug_drop_alias_maps(&mut self) {
        if let Some(tail) = self.tail_opt_mut() {
            tail.type_aliases = HashMap::new();
            tail.global_variables = HashMap::new();
            tail.known_constant_namespaces = HashSet::new();
            tail.body_fact_class_names = HashSet::new();
        }
        self.pending_method_aliases = Vec::new();
        self.pending_scoped_type_refs = Vec::new();
    }
    /// Destructive holder-bisection for the memory-breakdown bench only.
    #[cfg(test)]
    pub fn debug_drop_lookup_caches(&mut self) {
        self.resolve_params_cache = ParamCache::default();
        self.owner_lookup_cache = OwnerLookupCache::default();
        self.first_owner_cache = FirstOwnerCache::default();
        self.call_site_index = CallSiteIndexCache::default();
        self.invalidate_reverse_indexes();
        if let Some(tail) = self.tail_opt_mut() {
            tail.name_pool = HashSet::new();
        }
    }
    /// Destructive holder-bisection for the memory-breakdown bench only.
    #[cfg(test)]
    pub fn debug_drop_annotated_params(&mut self) {
        for mut data in self.class_data.values_mut() {
            data.write().cold_mut().annotated_params = FxHashMap::default();
        }
    }
    /// Destructive holder-bisection for the memory-breakdown bench only.
    #[cfg(test)]
    pub fn debug_drop_method_bodies(&mut self) {
        for mut data in self.class_data.values_mut() {
            let data = data.write();
            data.methods = Vec::new();
            data.method_index = MethodIndex::default();
        }
    }
    /// Destructive holder-bisection for the memory-breakdown bench only.
    #[cfg(test)]
    pub fn debug_drop_constants_ivars(&mut self) {
        for mut data in self.class_data.values_mut() {
            let data = data.write();
            data.constants = FxHashMap::default();
            data.ivars = FxHashMap::default();
            data.cold_mut().singleton_ivars = FxHashMap::default();
            data.cold_mut().class_variables = FxHashMap::default();
        }
    }

    pub fn iter_class_data(&self) -> impl Iterator<Item = (&Sym, &ClassData)> {
        self.class_data.iter().map(|(name, data)| (name, &**data))
    }

    pub fn get_superclass(&self, class_name: &str) -> Option<&str> {
        let data = self.class_data.get(class_name)?;
        let superclass = data.superclass.as_deref()?;
        Some(self.resolve_superclass_ref_borrow(class_name, superclass))
    }

    /// Return the statically known runtime ancestor chain in Ruby's lookup order.
    ///
    /// `None` means that an edge in the chain is unknown or the bounded walk was
    /// not able to prove a complete result. Required ancestors are intentionally
    /// excluded: they affect type requirements, not `Module#ancestors`.
    pub fn ordered_ancestor_names(&self, class_name: &str) -> Option<Vec<SharedName>> {
        let mut names = Vec::with_capacity(16);
        let mut seen = FxHashSet::default();
        let mut active = FxHashSet::default();
        self.collect_ordered_ancestor_names(class_name, &mut seen, &mut active, &mut names)
            .then_some(names)
    }

    fn collect_ordered_ancestor_names(
        &self,
        class_name: &str,
        seen: &mut FxHashSet<SharedName>,
        active: &mut FxHashSet<SharedName>,
        names: &mut Vec<SharedName>,
    ) -> bool {
        let class_name = self.resolve_scoped_class_ref_borrow("", class_name);
        let name = self.shared_name(class_name);
        if seen.contains(&name) {
            return !active.contains(&name);
        }
        if names.len() >= MAX_EXACT_ANCESTOR_CHAIN_LENGTH {
            return false;
        }

        let Some(data) = self.class_data.get(class_name) else {
            return false;
        };
        if !data.has_type_substance() {
            return false;
        }

        let is_module = data.is_module;
        let superclass = data.superclass.clone();
        let superclass_is_unknown = data.superclass_is_unknown;
        seen.insert(name.clone());
        active.insert(name.clone());

        for mixin in data.mixins.iter().rev() {
            if mixin.kind != MixinKind::Prepend {
                continue;
            }
            let mixin_name =
                self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
            if !self.collect_ordered_ancestor_names(mixin_name, seen, active, names) {
                return false;
            }
        }

        names.push(name.clone());

        for mixin in data.mixins.iter().rev() {
            if mixin.kind != MixinKind::Include {
                continue;
            }
            let mixin_name =
                self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
            if !self.collect_ordered_ancestor_names(mixin_name, seen, active, names) {
                return false;
            }
        }

        let complete = if superclass_is_unknown {
            false
        } else if let Some(superclass) = superclass.as_deref() {
            let superclass_name = self.resolve_superclass_ref_borrow(class_name, superclass);
            self.collect_ordered_ancestor_names(superclass_name, seen, active, names)
        } else if is_module {
            true
        } else if class_name == "Object" {
            // Object's implicit BasicObject edge is supplied by the stdlib RBS.
            false
        } else if class_name == "BasicObject" {
            true
        } else {
            self.collect_ordered_ancestor_names("Object", seen, active, names)
        };

        active.remove(&name);
        complete
    }

    pub fn get_required_ancestors(&self, class_name: &str) -> &[SharedName] {
        self.class_data
            .get(class_name)
            .map(|d| d.cold().required_ancestors.as_slice())
            .unwrap_or(&[])
    }

    pub fn mark_user_defined(&mut self, class_name: &str) {
        let data = self.class_data_mut(class_name);
        data.user_defined = true;
    }

    /// A value of a class may be an instance of a subclass, so a method defined there is not
    /// provably missing on the class itself.
    pub(crate) fn subclass_defines_method(&self, class_name: &str, method_name: &str) -> bool {
        self.any_subclass(class_name, |candidate| {
            self.first_method_call_owner_cached(candidate, method_name, false)
                .is_some()
        })
    }

    /// Whether every known subclass dispatches the instance method to `owner`.
    pub(crate) fn subclasses_inherit_method_from(
        &self,
        class_name: &str,
        method_name: &str,
        owner: &str,
    ) -> bool {
        !self.any_subclass(class_name, |candidate| {
            self.first_method_call_owner_cached(candidate, method_name, false)
                .is_none_or(|(found, singleton)| singleton || found.as_ref() != owner)
        })
    }

    fn any_subclass(&self, class_name: &str, matches: impl Fn(&str) -> bool) -> bool {
        let class_name = class_name.trim_scope_prefix();
        if let Some(index) = &self.tail().subclass_index {
            let mut pending: Vec<&SharedName> = index
                .get(class_name)
                .map(|subclasses| subclasses.iter().collect())
                .unwrap_or_default();
            let mut visited = FxHashSet::default();
            while let Some(candidate) = pending.pop() {
                if !visited.insert(candidate.as_ref()) {
                    continue;
                }
                if matches(candidate) {
                    return true;
                }
                if let Some(subclasses) = index.get(candidate.as_ref()) {
                    pending.extend(subclasses);
                }
            }
            return false;
        }
        self.class_data.iter().any(|(candidate, data)| {
            data.superclass.is_some()
                && candidate.as_ref() != class_name
                && self.class_is_descendant_of(candidate, class_name)
                && matches(candidate)
        })
    }

    fn class_is_descendant_of(&self, class_name: &str, ancestor: &str) -> bool {
        let mut current = class_name.to_string();
        for _ in 0..MAX_RESOLVE_DEPTH {
            let Some(superclass) = self
                .class_data
                .get(current.as_str())
                .and_then(|data| data.superclass.as_ref())
            else {
                return false;
            };
            let superclass = self
                .resolve_superclass_ref_borrow(&current, superclass.as_ref())
                .to_string();
            if superclass == ancestor {
                return true;
            }
            current = superclass;
        }
        false
    }

    /// The stdlib class that a `Struct.new` or `Data.define` class inherits its methods from.
    pub(crate) fn constructor_base_class(&self, class_name: &str) -> Option<&'static str> {
        let cold = self.class_data_for(class_name)?.cold();
        if cold.struct_constructor_allows_missing_members {
            Some("Struct")
        } else if cold.data_constructor.is_some() {
            Some("Data")
        } else {
            None
        }
    }

    pub fn mark_struct_constructor(&mut self, class_name: &str) {
        self.class_data_mut(class_name)
            .cold_mut()
            .struct_constructor_allows_missing_members = true;
    }

    pub fn mark_data_constructor(&mut self, class_name: &str, members: Option<Vec<String>>) {
        self.class_data_mut(class_name).cold_mut().data_constructor = Some(match members {
            Some(members) => DataConstructor::Known(members),
            None => DataConstructor::Unknown,
        });
    }

    pub fn method_defs_len(&self, class_name: &str) -> usize {
        self.class_data
            .get(class_name)
            .map_or(0, |data| data.methods.len())
    }
    pub fn mark_methods_synthetic_dsl_from(&mut self, class_name: &str, start: usize) {
        let Some(data) = self.class_data.get_mut(class_name) else {
            return;
        };
        for method in data.methods.iter_mut().skip(start) {
            if method.origin != MethodOrigin::SyntheticDsl {
                Arc::make_mut(method).origin = MethodOrigin::SyntheticDsl;
            }
        }
    }

    pub fn add_method_def(&mut self, class_name: &str, method: MethodDef) {
        self.add_method_def_with_file_path(class_name, method, None);
    }

    pub fn add_method_def_with_file_path(
        &mut self,
        class_name: &str,
        mut method: MethodDef,
        file_path: Option<&str>,
    ) {
        self.invalidate_owner_walks();
        self.forget_param_dependent_return(class_name, method.name, method.is_singleton);
        method.shrink_to_fit_after_collect();
        if Self::method_needs_mixin_hook_call_site(&method) {
            self.has_mixin_hook_methods = true;
            self.mixin_hook_mixins_applied = false;
        }
        let is_user = method.origin.is_user_source();
        // A real definition replaces a method that a DSL call in the source generated.
        if is_user
            && self
                .lookup_method_def(class_name, method.name.as_str(), method.is_singleton)
                .is_some_and(|existing| existing.origin == MethodOrigin::SourceDsl)
            && self.class_data.get(class_name).is_some_and(|data| {
                !data
                    .cold()
                    .generated_module_methods
                    .iter()
                    .any(|(key, _)| *key == (method.name, method.is_singleton))
            })
        {
            self.remove_method_variant(class_name, method.name.as_str(), method.is_singleton);
        }
        // A `def` of a generated column accessor takes its parameters from itself. Calls keep
        // resolving to the generated accessor, which now carries the `def`'s parameters.
        if is_user
            && let Some(idx) = self.generated_column_accessor_slot(
                class_name,
                method.name.as_str(),
                method.is_singleton,
            )
            && let Some(data) = self.class_data.get_mut(class_name)
        {
            Arc::make_mut(&mut data.methods[idx]).param_infos = method.param_infos.clone();
        }
        if is_user {
            self.file_contribution_names.insert(class_name.to_string());
            self.file_contribution_method_names.insert(method.name);
        }
        let data = self.class_data_mut(class_name);
        if is_user {
            data.cold_mut()
                .memoized_readers
                .remove(&(method.name, method.is_singleton));
        }
        let method_file_path = method.loc.and_then(|_| {
            file_path
                .filter(|path| Some(*path) != data.file_path.as_deref())
                .map(SharedPath::from)
                .or_else(|| data.file_path.clone())
        });
        if is_user {
            data.user_defined = true;
        }
        if let Some(existing_idx) = data.methods.iter().position(|existing| {
            existing.name == method.name && existing.is_singleton == method.is_singleton
        }) {
            // The class's own `def` comes before the module that holds a generated method,
            // whose return stays in `generated_module_methods` for `super`.
            if is_user
                && data
                    .cold()
                    .generated_module_methods
                    .iter()
                    .any(|(key, _)| *key == (method.name, method.is_singleton))
            {
                data.methods[existing_idx] = Arc::new(method);
                if let Some(file_path) = method_file_path {
                    let method = &data.methods[existing_idx];
                    data.method_file_paths
                        .insert((method.name, method.is_singleton), file_path);
                }
                return;
            }
            let existing = &data.methods[existing_idx];
            if existing.origin.is_rbs_file_source() && !method.origin.is_rbs_file_source() {
                if data
                    .cold()
                    .user_rbs_generic_methods
                    .contains(&(method.name, method.is_singleton))
                {
                    method.raw_return_type = existing.raw_return_type.clone();
                    method.rbs_annotated = true;
                    method.rbs_method_types = existing.rbs_method_types.clone();
                    method.extra_overloads = existing.extra_overloads.clone();
                }
                let next_idx = data.methods.len();
                data.methods.push(Arc::new(method));
                let method_name = data.methods[next_idx].name;
                let is_singleton = data.methods[next_idx].is_singleton;
                Self::set_method_slot(data, method_name, is_singleton, next_idx);
                if let Some(file_path) = method_file_path {
                    data.method_file_paths
                        .insert((method_name, is_singleton), file_path);
                }
                return;
            }
        }

        Self::index_method_if_absent(data, method.name, method.is_singleton, data.methods.len());
        if let Some(file_path) = method_file_path {
            data.method_file_paths
                .insert((method.name, method.is_singleton), file_path);
        }
        data.methods.push(Arc::new(method));
    }

    pub fn add_method_def_if_missing(&mut self, class_name: &str, method: MethodDef) -> bool {
        if self.has_method_variant(class_name, &method.name, method.is_singleton) {
            return false;
        }
        // skip materializing if the dirty skeleton pattern can synthesize a method with the same name (old first-wins behavior = byte-compatible render).
        if !method.is_singleton
            && let Some(pattern) = self
                .class_data
                .get(class_name)
                .and_then(|d| d.cold().dirty_method_pattern.as_ref())
            && pattern.synthesize(method.name.as_str()).is_some()
        {
            return false;
        }
        self.add_method_def(class_name, method);
        true
    }

    /// Let DSL semantics replace generated methods without replacing source
    /// definitions or user-provided RBS declarations.
    pub fn add_method_def_overriding_synthetic_if_missing(
        &mut self,
        class_name: &str,
        method: MethodDef,
    ) -> bool {
        let existing = self
            .lookup_method_def(class_name, method.name.as_str(), method.is_singleton)
            .map(|existing| existing.origin.is_synthetic_dsl());
        if existing == Some(false) {
            return false;
        }
        if existing == Some(true) {
            self.update_method_return_type_variant(
                class_name,
                method.name.as_str(),
                method.is_singleton,
                method.raw_return_type.clone(),
            );
            self.add_method_def(class_name, method);
            self.clear_owner_lookup_cache_after_method_change();
            return true;
        }
        self.add_method_def(class_name, method);
        self.clear_owner_lookup_cache_after_method_change();
        true
    }

    pub(crate) fn clear_owner_lookup_cache_after_method_change(&self) {
        if self
            .owner_lookup_cache_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            self.first_owner_cache.clear();
            self.owner_lookup_cache.clear();
        }
    }

    /// register dirty pattern: only add unknown columns (avoids duplicates from `table_name` override), sets `has_dirty_patterns`.
    pub(crate) fn mark_has_dirty_patterns(&mut self) {
        self.has_dirty_patterns = true;
    }

    /// static evaluation of `column_names`: dirty pattern column order, and STI inherits via the superclass chain.
    /// `None` when the table may have columns that are not listed.
    pub fn schema_column_names(&self, class_name: &str) -> Option<Vec<String>> {
        let pattern = self.schema_columns(class_name)?;
        (!pattern.open).then(|| {
            pattern
                .columns
                .iter()
                .map(|(name, _)| name.as_str().to_string())
                .collect()
        })
    }

    fn schema_columns(&self, class_name: &str) -> Option<&DirtyPattern> {
        let mut current = Some(class_name.to_string());
        let mut depth = 0;
        while let Some(cls) = current {
            if depth >= MAX_RESOLVE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::ResolveDepth);
                break;
            }
            depth += 1;
            let data = self.class_data.get(cls.as_str())?;
            if let Some(pattern) = data.cold().dirty_method_pattern.as_ref() {
                return Some(pattern);
            }
            current = data.superclass.as_ref().map(|sc| {
                self.resolve_superclass_ref_borrow(&cls, sc.as_ref())
                    .to_string()
            });
        }
        None
    }

    /// Column accessor type from schema/`DirtyPattern`, walking the superclass
    /// chain the same way as `schema_column_names`. Used when `attribute :x`
    /// (and other column-backed DSL) omits a type keyword.
    /// What the generated attribute method `method_name` (`col`, `col?`, `col=`) of a schema
    /// column returns. Rails defines these in a module the model includes, so `super` from a
    /// source override reaches them.
    pub(crate) fn generated_column_method_type(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        let (column, is_predicate) = match method_name.strip_suffix('?') {
            Some(column) => (column, true),
            None => (method_name.strip_suffix('=').unwrap_or(method_name), false),
        };
        let mut current = Some(class_name.to_string());
        let mut depth = 0;
        while let Some(cls) = current {
            if depth >= MAX_RESOLVE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::ResolveDepth);
                break;
            }
            depth += 1;
            let data = self.class_data.get(cls.as_str())?;
            if let Some(pattern) = data.cold().dirty_method_pattern.as_ref()
                && let Some(accessor) = pattern.column_accessor_type(column)
            {
                if is_predicate {
                    return Some(Type::Bool);
                }
                let generated = Self::method_for_lookup_kind(data, column, Some(false))
                    .filter(|method| method.origin == MethodOrigin::SyntheticDsl)
                    .map(|method| method.raw_return_type.clone());
                return Some(generated.unwrap_or(accessor));
            }
            current = data.superclass.as_ref().map(|sc| {
                self.resolve_superclass_ref_borrow(&cls, sc.as_ref())
                    .to_string()
            });
        }
        None
    }

    pub fn schema_column_accessor_type(&self, class_name: &str, column: &str) -> Option<Type> {
        let mut current = Some(class_name.to_string());
        let mut depth = 0;
        while let Some(cls) = current {
            if depth >= MAX_RESOLVE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::ResolveDepth);
                break;
            }
            depth += 1;
            let Some(data) = self.class_data.get(cls.as_str()) else {
                break;
            };
            if let Some(pattern) = data.cold().dirty_method_pattern.as_ref()
                && let Some(accessor) = pattern.column_accessor_type(column)
            {
                // A reader declared by a DSL (`belongs_to`, `validates presence:`) describes the
                // stored value; a `def` body does not.
                if let Some(method) = Self::method_for_lookup_kind(data, column, Some(false))
                    && (method.origin.is_synthetic_dsl() || method.has_annotation())
                    && !matches!(method.raw_return_type, Type::Untyped)
                {
                    return Some(method.raw_return_type.clone());
                }
                // A DSL that retyped the column (`serialize`) still says what is stored.
                let retyped = self.generated_module_method_return(cls.as_str(), column, false);
                return Some(retyped.unwrap_or(accessor));
            }
            current = data.superclass.as_ref().map(|sc| {
                self.resolve_superclass_ref_borrow(&cls, sc.as_ref())
                    .to_string()
            });
        }
        None
    }

    /// Whether `class_name` itself resolves `method_name` to a generated column accessor.
    pub(crate) fn is_generated_column_accessor(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        self.generated_column_accessor_slot(class_name, method_name, is_singleton)
            .is_some()
    }

    /// Whether `owner`'s instance method `name` is still the column accessor generated from the
    /// schema, which no DSL or definition known here has replaced.
    pub(crate) fn is_schema_column_accessor(&self, owner: &str, name: &str) -> bool {
        let Some(data) = self.class_data.get(owner) else {
            return false;
        };
        let Some(idx) = self.generated_column_accessor_slot(owner, name, false) else {
            return false;
        };
        let column = name
            .strip_suffix('=')
            .or_else(|| name.strip_suffix('?'))
            .unwrap_or(name);
        let cold = data.cold();
        data.methods[idx].attr_ivar.is_none()
            && !cold
                .replaced_column_accessors
                .iter()
                .any(|replaced| replaced.as_str() == column)
            && !cold
                .generated_module_methods
                .iter()
                .any(|((method, is_singleton), _)| !*is_singleton && method.as_str() == name)
    }

    /// The column's schema type when every class `class_name` reaches (a module reaches its
    /// includers) has the generated reader and writer of one table, so the reader returns what
    /// the writer stored. Mixins this registry lacks are read from `external`.
    pub(crate) fn generated_column_pair_type(
        &self,
        class_name: &str,
        column: &str,
        external: Option<&TypeRegistry>,
    ) -> Option<Type> {
        let writer = format!("{column}=");
        let (_, owners) = self.owner_list_entry(class_name, &writer, false)?;
        let (_, reader_owners) = self.owner_list_entry(class_name, column, false)?;
        if owners != reader_owners {
            return None;
        }
        let mut types: Vec<Type> = Vec::new();
        for &(owner, is_singleton) in owners.iter() {
            let paired = !is_singleton
                && self.is_generated_column_accessor(owner.as_str(), &writer, false)
                && self.is_generated_column_accessor(owner.as_str(), column, false)
                && self.class_data.get(owner.as_str()).is_some_and(|data| {
                    !data
                        .cold()
                        .replaced_column_accessors
                        .iter()
                        .any(|name| name.as_str() == column)
                })
                // Active Record defines the accessors in a module that later mixins override.
                && ![column, writer.as_str()].iter().any(|name| {
                    self.mixin_defines_instance_method(external, owner.as_str(), name, &mut Vec::new())
                });
            if !paired {
                return None;
            }
            let ty = self.schema_column_accessor_type(owner.as_str(), column)?;
            if !types.contains(&ty) {
                types.push(ty);
            }
        }
        (!types.is_empty()).then(|| Type::from_type_vec(types))
    }

    fn generated_column_accessor_slot(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<usize> {
        let data = self.class_data.get(class_name)?;
        data.cold().dirty_method_pattern.as_ref()?;
        data.method_index
            .get(method_name)
            .and_then(|slots| slots.get(is_singleton))
            .filter(|&idx| data.is_generated_column_accessor(idx))
    }

    /// Whether a module mixed into `class_name`, directly or through another module, defines
    /// the instance method `name`. A module this registry lacks is read from `external`; one
    /// neither has counts as not defining it, as in method lookup.
    fn mixin_defines_instance_method(
        &self,
        external: Option<&TypeRegistry>,
        class_name: &str,
        name: &str,
        seen: &mut Vec<String>,
    ) -> bool {
        if seen.iter().any(|seen| seen == class_name) {
            return false;
        }
        seen.push(class_name.to_string());
        let data = self
            .class_data
            .get(class_name)
            .or_else(|| external.and_then(|registry| registry.class_data.get(class_name)));
        let Some(data) = data else {
            return false;
        };
        data.mixins
            .iter()
            .filter(|mixin| mixin.kind != MixinKind::Extend)
            .any(|mixin| {
                let module = self
                    .resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref())
                    .to_string();
                let module_data = self.class_data.get(module.as_str()).or_else(|| {
                    external.and_then(|registry| registry.class_data.get(module.as_str()))
                });
                module_data.is_some_and(|module_data| {
                    Self::method_for_lookup_kind(module_data, name, Some(false)).is_some()
                }) || self.mixin_defines_instance_method(external, &module, name, seen)
            })
    }

    /// A DSL replaced this column's accessor, so the schema type no longer describes its value.
    pub(crate) fn mark_column_accessor_replaced(&mut self, class_name: &str, column: &str) {
        let name = Sym::new(column);
        let data = self.class_data_mut(class_name);
        let cold = data.cold_mut();
        if !cold.replaced_column_accessors.contains(&name) {
            cold.replaced_column_accessors.push(name);
        }
        if data
            .method_index
            .get(column)
            .is_some_and(|slots| slots.has(false))
        {
            data.replace_generated_column_accessor(column);
            return;
        }
        let mut method = DirtyPattern::build_method_def(column, Type::Untyped);
        method.attr_ivar = Some(format!("@{column}"));
        self.add_method_def(class_name, method);
    }

    /// Removes the reader and writer a schema column generated, for a DSL that defines its own.
    pub(crate) fn remove_generated_accessors(&mut self, class_name: &str, attr_name: &str) {
        for name in [attr_name.to_string(), format!("{attr_name}=")] {
            let is_generated = self.class_data.get(class_name).is_some_and(|data| {
                data.method_index
                    .get(name.as_str())
                    .and_then(|slots| slots.get(false))
                    .and_then(|idx| data.methods.get(idx))
                    .is_some_and(|method| method.origin == MethodOrigin::SyntheticDsl)
            });
            if is_generated {
                self.remove_method_variant(class_name, &name, false);
            }
        }
    }

    pub(crate) fn mark_dynamic_method_surface(&mut self, class_name: &str) {
        self.class_data_mut(class_name)
            .cold_mut()
            .has_dynamic_method_surface = true;
    }

    fn walked_closure_has_dynamic_method_surface(&self, classes: &[String]) -> bool {
        classes
            .iter()
            .filter_map(|name| self.class_data.get(name.as_str()))
            .any(|data| {
                data.cold_opt()
                    .is_some_and(|cold| cold.has_dynamic_method_surface)
            })
    }

    pub(crate) fn mark_runtime_attribute(&mut self, class_name: &str, name: &str) {
        let name = Sym::new(name);
        let names = &mut self
            .class_data_mut(class_name)
            .cold_mut()
            .runtime_attributes;
        if !names.contains(&name) {
            names.push(name);
        }
    }

    pub(crate) fn record_macro_forwarded_params(
        &mut self,
        class_name: &str,
        method_name: &str,
        params: Vec<ForwardedParam>,
    ) {
        let method_name = Sym::new(method_name);
        let entries = &mut self
            .class_data_mut(class_name)
            .cold_mut()
            .macro_forwarded_params;
        entries.retain(|(name, _)| *name != method_name);
        if !params.is_empty() {
            entries.push((method_name, params));
        }
    }

    /// The columns a source-defined class macro replaces when `class_name` calls it with the
    /// literal symbol `args`: only names bound to a parameter its body passes on to a call that
    /// may define an accessor, and symbol defaults of such parameters. A macro that stores the
    /// names (`self.attributes_to_nullify += attributes`) or only validates them leaves the
    /// columns alone.
    pub(crate) fn names_replaced_by_source_macro(
        &self,
        class_name: &str,
        owner: &str,
        method: &MethodDef,
        args: &[MacroArg],
    ) -> Vec<Sym> {
        let replacing = self.accessor_defining_macro_params(
            class_name,
            owner,
            method.name,
            &mut MacroParamSearch::default(),
        );
        if replacing.is_empty() {
            return Vec::new();
        }
        let is_replacing =
            |param: &ParamInfo| replacing.iter().any(|name| name.as_str() == param.name);
        let mut names: Vec<Sym> = args
            .iter()
            .filter(|(_, position)| {
                params_bound_at(&method.param_infos, *position)
                    .into_iter()
                    .any(is_replacing)
            })
            .map(|(name, _)| *name)
            .collect();
        names.extend(method.param_infos.iter().filter_map(|param| {
            match (&param.default_type, is_replacing(param)) {
                (Some(Type::LiteralSymbol(name)), true) => Some(*name),
                _ => None,
            }
        }));
        names
    }

    /// The parameters of a source class macro that reach a call which may define an accessor
    /// named by them.
    fn accessor_defining_macro_params(
        &self,
        class_name: &str,
        owner: &str,
        method_name: Sym,
        search: &mut MacroParamSearch,
    ) -> Vec<Sym> {
        let key = (Sym::new(owner), method_name);
        if let Some((_, params)) = search.done.iter().find(|(done, _)| *done == key) {
            return params.clone();
        }
        if search.in_progress.contains(&key) {
            search.hit_cycle = true;
            return Vec::new();
        }
        let Some(forwarded) = self.class_data.get(owner).and_then(|data| {
            data.cold_opt()?
                .macro_forwarded_params
                .iter()
                .find(|(name, _)| *name == method_name)
                .map(|(_, params)| params)
        }) else {
            return Vec::new();
        };
        search.in_progress.push(key);
        let outer_hit_cycle = std::mem::take(&mut search.hit_cycle);
        let params: Vec<Sym> = forwarded
            .iter()
            .filter(|param| {
                param.defines_accessor
                    || param.callees.iter().any(|callee| {
                        self.callee_may_define_accessor(class_name, callee, true, search)
                    })
                    || param.library_callees.iter().any(|callee| {
                        self.callee_may_define_accessor(class_name, callee, false, search)
                    })
            })
            .map(|param| param.name)
            .collect();
        search.in_progress.pop();
        // A result that met a macro still in progress is partial, so it is not reused.
        if !search.hit_cycle {
            search.done.push((key, params.clone()));
        }
        search.hit_cycle |= outer_hit_cycle;
        params
    }

    /// A source class macro may define an accessor when the parameter the argument binds is
    /// passed on to such a call in turn. Any other call counts as `unresolved_defines` says: a
    /// call Tyda knows nothing about may define anything, a known library call defines nothing.
    fn callee_may_define_accessor(
        &self,
        class_name: &str,
        &(callee, position): &MacroArg,
        unresolved_defines: bool,
        search: &mut MacroParamSearch,
    ) -> bool {
        let Some((owner, true)) =
            self.first_method_call_owner_cached(class_name, callee.as_str(), true)
        else {
            return unresolved_defines;
        };
        let Some(method) = self
            .lookup_method_def(&owner, callee.as_str(), true)
            .filter(|method| !method.origin.is_rbs_file_source() && method.loc.is_some())
        else {
            return unresolved_defines;
        };
        let replacing = self.accessor_defining_macro_params(class_name, &owner, callee, search);
        params_bound_at(&method.param_infos, position)
            .into_iter()
            .any(|param| replacing.iter().any(|name| name.as_str() == param.name))
    }

    /// Whether a runtime attribute on the class or its ancestors may have generated
    /// `method_name`: the attribute itself, its writer / predicate, a dirty-family method, or
    /// a name that contains it as a word (`remove_avatar!` for `mount_uploader :avatar`).
    pub fn method_may_be_runtime_attribute(&self, class_name: &str, method_name: &str) -> bool {
        let attribute = split_dirty_method_name(method_name)
            .map(|(column, _)| column)
            .unwrap_or_else(|| method_name.trim_end_matches(['=', '?', '!']));
        // Generated names wrap the attribute in words (`remove_avatar!`, `can_start?`).
        let wrapped = format!("_{attribute}_");
        let mut visited: Vec<String> = Vec::new();
        let mut touched_framework_base = false;
        self.ancestor_knowledge_complete_inner(
            class_name.trim_scope_prefix(),
            &mut visited,
            &mut touched_framework_base,
        );
        visited.iter().any(|name| {
            self.class_data
                .get(name.as_str())
                .and_then(|data| data.cold_opt())
                .is_some_and(|cold| {
                    cold.runtime_attributes.iter().any(|macro_name| {
                        macro_name.as_str() == attribute
                            || wrapped.contains(&format!("_{}_", macro_name.as_str()))
                    })
                })
        })
    }

    pub fn register_non_null_columns(&mut self, class_name: &str, columns: Vec<Sym>) {
        let Some(pattern) = self
            .class_data_mut(class_name)
            .cold_mut()
            .dirty_method_pattern
            .as_mut()
        else {
            return;
        };
        for name in columns {
            if !pattern.non_null_columns.contains(&name) {
                pattern.non_null_columns.push(name);
            }
        }
    }

    /// The class's table may have columns that were not registered.
    pub fn mark_schema_columns_open(&mut self, class_name: &str) {
        if let Some(pattern) = self
            .class_data_mut(class_name)
            .cold_mut()
            .dirty_method_pattern
            .as_mut()
        {
            pattern.open = true;
        }
    }

    pub fn register_dirty_pattern_columns(&mut self, class_name: &str, columns: Vec<(Sym, Type)>) {
        if columns.is_empty() {
            return;
        }
        self.has_dirty_patterns = true;
        let pattern = self
            .class_data_mut(class_name)
            .cold_mut()
            .dirty_method_pattern
            .get_or_insert_with(Default::default);
        for (name, ty) in columns {
            if !pattern
                .columns
                .iter()
                .any(|(existing, _)| *existing == name)
            {
                pattern.columns.push((name, ty));
            }
        }
    }

    pub fn set_method_block_meta(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        meta: MethodBlockMeta,
    ) {
        self.mark_class_has_method_body_facts(class_name);
        let class_name = self.intern_name(class_name);
        let method_name = self.intern_name(method_name);
        let mut meta = meta;
        self.intern_method_block_meta_inner(&mut meta);
        self.tail_mut()
            .method_block_meta
            .entry(class_name)
            .or_default()
            .insert(method_name, is_singleton, meta);
    }

    /// Copies what the methods of `class_name` give their blocks from `other`, for a class
    /// that was copied from it without them.
    pub(crate) fn copy_class_block_meta_from(&mut self, other: &TypeRegistry, class_name: &str) {
        let Some(meta) = other.tail().method_block_meta.get(class_name) else {
            return;
        };
        let class_name = self.intern_name(class_name);
        self.tail_mut()
            .method_block_meta
            .entry(class_name)
            .or_insert_with(|| meta.clone());
    }

    pub fn set_initialize_param_passthroughs(
        &mut self,
        class_name: &str,
        passthroughs: HashMap<String, Vec<String>>,
    ) {
        let passthroughs = self.intern_passthroughs(passthroughs);
        self.class_data_mut(class_name)
            .cold_mut()
            .initialize_param_passthroughs = passthroughs;
    }

    pub fn lookup_method_block_meta(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<&MethodBlockMeta> {
        self.tail()
            .method_block_meta
            .get(class_name)
            .and_then(|meta| meta.get(method_name, is_singleton))
    }

    /// What a source method gives its block: its own yields, or those of the method it passes
    /// its block on to. Also names the definition that yields, whose context the types read.
    pub(crate) fn source_method_yield_types(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        depth: usize,
    ) -> Option<SourceMethodYields> {
        if depth > 8 {
            crate::guard_stats::hit(crate::guard_stats::Guard::BlockParamDepth);
            return None;
        }
        let (owner, is_singleton) = self
            .resolve_method_call_owner_ref(owner_class, method_name, method_is_singleton)
            .filter(|(owner, is_singleton)| {
                self.lookup_method_block_meta(owner, method_name, *is_singleton)
                    .is_some()
            })
            .unwrap_or((owner_class, method_is_singleton));
        self.lookup_method_def(owner, method_name, is_singleton)?;
        let meta = self.lookup_method_block_meta(owner, method_name, is_singleton)?;
        if meta.yield_param_types.is_empty()
            && let Some((forwarded_name, forwarded_singleton)) = &meta.forwarded_block
        {
            return self.source_method_yield_types(
                owner,
                forwarded_name,
                *forwarded_singleton,
                depth + 1,
            );
        }
        (meta.yields || !meta.yield_param_types.is_empty()).then(|| SourceMethodYields {
            owner: owner.to_string(),
            is_singleton,
            types: meta.yield_param_types.clone(),
        })
    }

    pub fn set_type_alias(&mut self, alias_name: &str, ty: Type) {
        self.tail_mut()
            .type_aliases
            .insert(alias_name.to_string(), ty);
    }

    pub fn type_aliases(&self) -> &HashMap<String, Type> {
        &self.tail().type_aliases
    }

    pub fn set_global_variable_type(&mut self, name: &str, ty: Type) {
        self.tail_mut()
            .global_variables
            .insert(name.to_string(), ty);
    }

    /// global `$g` is a flow-insensitive union for cross-method reads (intra-method reads prefer the engine side).
    pub fn add_global_variable_type(&mut self, name: &str, ty: Type) {
        match self.tail().global_variables.get(name) {
            Some(existing) if existing == &ty => {}
            Some(existing) => {
                let merged = Type::from_type_vec(vec![existing.clone(), ty]);
                self.tail_mut()
                    .global_variables
                    .insert(name.to_string(), merged);
            }
            None => {
                self.tail_mut()
                    .global_variables
                    .insert(name.to_string(), ty);
            }
        }
    }

    pub fn lookup_global_variable_type(&self, name: &str) -> Option<Type> {
        self.tail().global_variables.get(name).cloned()
    }

    pub fn remove_method_variant(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        self.forget_param_dependent_return(class_name, Sym::new(method_name), is_singleton);
        if !is_singleton {
            let (class_key, method_key) = (Sym::new(class_name), Sym::new(method_name));
            let other = |key: &MethodFactKey| key.0 != class_key || key.1 != method_key;
            self.void_when_unknown_returns.retain(other);
            self.abstract_methods.retain(other);
            self.tail_self_calls.retain(|key, _| other(key));
            self.settled_abstract_returns
                .remove(&(class_key, method_key));
        }
        let mut removed = false;
        if let Some(data) = self.class_data.get_mut(class_name)
            && let Some(idx) = data.methods.iter().position(|method| {
                method.name == method_name && method.is_singleton == is_singleton
            })
        {
            let removed_name = data.methods[idx].name;
            data.methods.remove(idx);
            data.method_file_paths.remove(&(removed_name, is_singleton));
            data.method_index.clear();
            let names: Vec<Sym> = data.methods.iter().map(|method| method.name).collect();
            for (new_idx, name) in names.into_iter().enumerate() {
                let is_singleton = data.methods[new_idx].is_singleton;
                Self::index_method_if_absent(data, name, is_singleton, new_idx);
            }
            removed = true;
        }
        if removed {
            self.refresh_mixin_hook_method_flag();
            self.mixin_hook_mixins_applied = false;
            self.invalidate_owner_walks();
            self.clear_owner_lookup_cache_after_method_change();
        }
    }

    pub fn strip_methods_defined_in(&mut self, file_path: &str) {
        let mut removed = false;
        for mut data in self.class_data.values_mut() {
            let drop_all = matches!(
                &data.method_file_paths,
                MethodFilePaths::Uniform(uniform) if uniform.path.as_ref() == file_path
            );
            if drop_all {
                let data = data.write();
                removed |= !data.methods.is_empty();
                data.methods.clear();
                data.method_index.clear();
                data.method_file_paths = MethodFilePaths::Empty;
                continue;
            }
            let MethodFilePaths::PerMethod(map) = &data.method_file_paths else {
                continue;
            };
            let drop_keys: HashSet<MethodKey> = map
                .iter()
                .filter(|(_, path)| path.as_ref() == file_path)
                .map(|(key, _)| *key)
                .collect();
            if drop_keys.is_empty() {
                continue;
            }
            removed = true;
            let data = data.write();
            data.methods
                .retain(|method| !drop_keys.contains(&(method.name, method.is_singleton)));
            data.method_file_paths
                .retain_paths(|path| path.as_ref() != file_path);
            data.method_index.clear();
            let names: Vec<(Sym, bool)> = data
                .methods
                .iter()
                .map(|method| (method.name, method.is_singleton))
                .collect();
            for (idx, (name, is_singleton)) in names.into_iter().enumerate() {
                Self::index_method_if_absent(data, name, is_singleton, idx);
            }
        }
        if removed {
            self.refresh_mixin_hook_method_flag();
            self.mixin_hook_mixins_applied = false;
            let mut returns = std::mem::take(&mut self.param_dependent_returns);
            returns.retain(|(class_name, method_name, is_singleton), _| {
                self.has_method_variant(class_name.as_str(), method_name, *is_singleton)
            });
            self.param_dependent_returns = returns;
        }
    }

    /// The unmerged return belongs to one definition, so it goes when that definition changes.
    fn forget_param_dependent_return(
        &mut self,
        class_name: &str,
        method_name: Sym,
        singleton: bool,
    ) {
        if !self.param_dependent_returns.is_empty() {
            self.param_dependent_returns
                .remove(&(Sym::new(class_name), method_name, singleton));
        }
    }

    pub fn undef_method_variant(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        self.invalidate_owner_walks();
        self.remove_method_variant(class_name, method_name, is_singleton);
        let method_name = self.intern_name(method_name);
        let cold = self.class_data_mut(class_name).cold_mut();
        if !cold
            .undefined_methods
            .iter()
            .any(|(name, singleton)| name == &method_name && *singleton == is_singleton)
        {
            cold.undefined_methods.push((method_name, is_singleton));
        }
    }

    /// A body replay knows more about a block than the first pass that recorded it as unknown
    /// or as waiting for a block value. A site that still waits knows no more than the other.
    pub(crate) fn drop_superseded_block_call_sites(&mut self, class_name: &str, site: &CallSite) {
        let Some(block) = site.block.as_deref() else {
            return;
        };
        if block.return_type.is_unknown_call_result() {
            return;
        }
        let still_waits = block.return_type.contains_block_yield_ref();
        let Some(data) = self.class_data.get_mut(class_name) else {
            return;
        };
        let superseded = |existing: &CallSite| {
            existing.method_name == site.method_name
                && existing.method_is_singleton == site.method_is_singleton
                && existing.arg_types == site.arg_types
                && existing.keyword_arg_types == site.keyword_arg_types
                && existing.block.as_deref().is_some_and(|existing| {
                    existing.return_type.is_unknown_call_result()
                        || (!still_waits && existing.return_type.contains_block_yield_ref())
                })
        };
        if !data.call_sites.iter().any(superseded) {
            return;
        }
        let kept: Vec<CallSite> = data
            .call_sites
            .take_all()
            .into_iter()
            .filter(|existing| !superseded(existing))
            .collect();
        for site in kept {
            data.call_sites.push(site);
        }
        data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
    }

    /// Gives the facts a body recorded with a block value that waited for a definition the
    /// types a replay of the body found at the same source sites. Only a part that waited
    /// takes the replay's type, and only when the replay settled it: for the rest the replay
    /// reads its file with less than the merged registry knows.
    pub(crate) fn replace_block_value_facts(
        &mut self,
        body: &ParamDependentBody,
        replayed: &[BodyFact],
    ) {
        let settled = |ty: &Type| {
            Self::is_concrete_for_global_resolve(ty) && !Self::type_contains_untyped_member(ty)
        };
        let take = |first_pass: &Type, replayed: &Type| {
            (first_pass.contains_block_yield_ref() && settled(replayed)).then(|| replayed.clone())
        };
        for fact in &body.block_value_facts {
            let Some(found) = replayed.iter().rfind(|other| other.is_same_site(fact)) else {
                continue;
            };
            match (&fact.record, &found.record) {
                (
                    BodyFactRecord::CallSite { class_name, site },
                    BodyFactRecord::CallSite { site: found, .. },
                ) => {
                    let Some(settled_site) = Self::call_site_with_settled_parts(site, found, &take)
                    else {
                        continue;
                    };
                    let owner = self
                        .resolve_method_call_owner_ref(
                            class_name.as_str(),
                            site.method_name.as_ref(),
                            site.method_is_singleton,
                        )
                        .map(|(owner, owner_is_singleton)| (Sym::new(owner), owner_is_singleton))
                        .filter(|owner| *owner != (*class_name, site.method_is_singleton));
                    let recorders =
                        std::iter::once((*class_name, site.method_is_singleton)).chain(owner);
                    for (recorder, is_singleton) in recorders {
                        let mut first_pass = site.clone();
                        first_pass.method_is_singleton = is_singleton;
                        if !self.drop_call_site(recorder, &first_pass) {
                            continue;
                        }
                        let mut settled_site = settled_site.clone();
                        settled_site.method_is_singleton = is_singleton;
                        self.add_call_site(recorder.as_str(), settled_site);
                    }
                }
                (
                    BodyFactRecord::IvarWrite {
                        class_name,
                        ivar,
                        value,
                    },
                    BodyFactRecord::IvarWrite { value: found, .. },
                ) => {
                    let Some(settled_value) = take(value, found) else {
                        continue;
                    };
                    if self.drop_block_value_ivar_types(*class_name, *ivar, value) {
                        self.add_ivar_type(class_name.as_str(), ivar.as_str(), settled_value);
                    }
                }
                _ => {}
            }
        }
    }

    /// `first_pass` with each part `take` gives a type for, read from the same part of
    /// `replayed`. `None` when the two sites differ in shape or no part changes.
    fn call_site_with_settled_parts(
        first_pass: &CallSite,
        replayed: &CallSite,
        take: &impl Fn(&Type, &Type) -> Option<Type>,
    ) -> Option<CallSite> {
        if first_pass.arg_types.len() != replayed.arg_types.len()
            || first_pass.open_splat != replayed.open_splat
        {
            return None;
        }
        let mut site = first_pass.clone();
        let mut changed = false;
        let mut settle = |part: &mut Type, replayed: &Type| {
            if let Some(ty) = take(part, replayed) {
                *part = ty;
                changed = true;
            }
        };
        for (part, replayed) in site.arg_types.iter_mut().zip(&replayed.arg_types) {
            settle(part, replayed);
        }
        site.keyword_arg_types = site
            .keyword_arg_types
            .drain()
            .map(|(name, mut part)| {
                if let Some(replayed) = replayed.keyword_arg_types.get(name.as_ref()) {
                    settle(&mut part, replayed);
                }
                (name, part)
            })
            .collect();
        if let (Some(part), Some(replayed)) = (
            site.keyword_rest_shape.as_deref_mut(),
            replayed.keyword_rest_shape.as_deref(),
        ) {
            settle(part, replayed);
        }
        if let (Some(block), Some(replayed)) =
            (site.block.as_deref_mut(), replayed.block.as_deref())
        {
            if block.params.len() == replayed.params.len() {
                for (param, replayed) in block.params.iter_mut().zip(&replayed.params) {
                    settle(&mut param.param_type, &replayed.param_type);
                }
            }
            settle(&mut block.return_type, &replayed.return_type);
        }
        if !changed {
            return None;
        }
        // A part read from the replay may name an ivar of the caller.
        if site.caller_context.is_none() {
            site.caller_context = replayed.caller_context.clone();
        }
        Some(site)
    }

    /// Drops the call site equal to `site`. `false` when the class holds none.
    fn drop_call_site(&mut self, class_name: Sym, site: &CallSite) -> bool {
        let Some(data) = self.class_data.get_mut(&class_name) else {
            return false;
        };
        if !data.call_sites.iter().any(|existing| existing == site) {
            return false;
        }
        let kept: Vec<CallSite> = data
            .call_sites
            .take_all()
            .into_iter()
            .filter(|existing| existing != site)
            .collect();
        if let Some(fingerprints) = data.call_site_fingerprints.as_mut() {
            fingerprints.remove(&call_site_fingerprint(site));
        }
        for site in kept {
            data.call_sites.push(site);
        }
        data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
        true
    }

    /// Drops the types an ivar holds from the write of `value` that hold a block value
    /// waiting for a definition. `false` when the ivar holds none of them.
    fn drop_block_value_ivar_types(&mut self, class_name: Sym, ivar: Sym, value: &Type) -> bool {
        let Some(value) = Self::without_ivar_back_edges(value.clone(), ivar.as_str()) else {
            return false;
        };
        let waited: Vec<&Type> = value
            .union_member_slice()
            .iter()
            .filter(|member| member.contains_block_yield_ref())
            .collect();
        let Some(types) = self
            .class_data
            .get_mut(&class_name)
            .and_then(|data| data.ivars.get_mut(&ivar))
        else {
            return false;
        };
        let before = types.len();
        types.retain(|ty| *ty != value && !waited.contains(&ty));
        types.len() != before
    }

    /// Makes `call_site` the only call site of its method.
    pub(crate) fn replace_method_call_sites(&mut self, class_name: &str, call_site: CallSite) {
        let mut call_site = call_site;
        self.intern_call_site(&mut call_site);
        self.mark_class_has_method_body_facts(class_name);
        let data = self.class_data_mut(class_name);
        let kept: Vec<CallSite> = data
            .call_sites
            .take_all()
            .into_iter()
            .filter(|existing| {
                existing.method_name != call_site.method_name
                    || existing.method_is_singleton != call_site.method_is_singleton
            })
            .collect();
        for site in kept {
            data.call_sites.push(site);
        }
        data.call_site_fingerprints
            .get_or_insert_default()
            .insert(call_site_fingerprint(&call_site));
        data.has_pending_call_site_summary = true;
        data.call_sites.push(call_site);
        data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
    }

    pub fn add_call_site(&mut self, class_name: &str, call_site: CallSite) {
        if crate::trace::enabled() {
            crate::trace::record_call_site(class_name, &call_site);
        }
        let mut call_site = call_site;
        self.intern_call_site(&mut call_site);
        self.mark_class_has_method_body_facts(class_name);
        // Call sites are not part of the class shape that generation readers compare.
        let data = if self.class_data.contains_key(class_name) {
            if self.name_pool_enabled {
                self.intern_name(class_name);
            }
            self.class_data
                .get_mut_for_call_sites(class_name)
                .expect("class is present")
        } else {
            self.class_data_mut(class_name)
        };
        if !data
            .call_site_fingerprints
            .get_or_insert_default()
            .insert(call_site_fingerprint(&call_site))
        {
            return;
        }
        data.has_pending_call_site_summary = true;
        data.call_sites.push(call_site);
        data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
    }
    pub fn finalize_pending_call_site_summaries(&mut self) {
        let mut had_pending_call_site_summaries = false;
        for mut data in self.class_data.values_mut() {
            if !data.has_pending_call_site_summary {
                continue;
            }
            had_pending_call_site_summaries = true;
            let data = data.write();
            if data.call_sites.len() <= 1 {
                data.has_pending_call_site_summary = false;
                continue;
            }
            let mut grouped = GroupedCallSites::default();
            for site in data.call_sites.take_all() {
                Self::push_or_merge_call_site(&mut grouped, site);
            }
            data.call_sites.replace_with(grouped.into_sites().collect());
            data.call_sites_revision = data.call_sites_revision.wrapping_add(1);
            data.has_pending_call_site_summary = false;
        }
        if had_pending_call_site_summaries {
            self.invalidate_resolve_cache();
        }
    }

    /// Drop parameter signatures cached before the registry's call sites settled.
    pub(crate) fn invalidate_resolve_cache(&mut self) {
        self.resolve_params_cache.clear();
    }

    pub fn set_constant(
        &mut self,
        class_name: &str,
        constant_name: &str,
        const_type: Type,
        loc: Option<SourceLocation>,
        file_path: Option<&str>,
    ) {
        self.set_constant_entry(
            class_name,
            constant_name,
            const_type,
            loc,
            file_path,
            ConstantAlias::None,
        );
    }

    pub fn set_constant_entry(
        &mut self,
        class_name: &str,
        constant_name: &str,
        const_type: Type,
        loc: Option<SourceLocation>,
        file_path: Option<&str>,
        alias: ConstantAlias,
    ) {
        // An `.rbs` declaration of the constant keeps its declared type.
        let (const_type, alias) = match self
            .class_data
            .get(class_name)
            .and_then(|data| data.constants.get(constant_name))
        {
            Some(declared) if declared.external_source => {
                (declared.const_type.clone(), declared.alias)
            }
            _ => (const_type, alias),
        };
        self.insert_constant_entry(
            class_name,
            constant_name,
            ConstantDef {
                name: Sym::new(constant_name),
                const_type,
                loc,
                file_path: file_path.map(SharedPath::from),
                external_source: false,
                alias,
            },
        );
    }

    /// A constant declared in an `.rbs` file: used for lookup, never emitted in the output.
    pub fn set_rbs_constant_entry(
        &mut self,
        class_name: &str,
        constant_name: &str,
        const_type: Type,
        alias: ConstantAlias,
    ) {
        self.insert_constant_entry(
            class_name,
            constant_name,
            ConstantDef {
                name: Sym::new(constant_name),
                const_type,
                loc: None,
                file_path: None,
                external_source: true,
                alias,
            },
        );
    }

    fn insert_constant_entry(&mut self, class_name: &str, constant_name: &str, def: ConstantDef) {
        let data = self.class_data_mut(class_name);
        data.user_defined = true;
        data.constants.insert(Sym::new(constant_name), def);
    }

    pub fn constant_is_namespace_alias(
        &self,
        class_name: &str,
        constant_name: &str,
    ) -> Option<bool> {
        let data = self.class_data.get(class_name)?;
        data.constants
            .get(constant_name)
            .map(|def| def.alias.is_namespace())
    }

    pub fn lookup_constant_type(&self, class_name: &str, constant_name: &str) -> Option<Type> {
        let data = self.class_data.get(class_name)?;
        data.constants
            .get(constant_name)
            .map(|def| def.const_type.clone())
    }

    pub fn lookup_constant_definition_location(
        &self,
        class_name: &str,
        constant_name: &str,
    ) -> Option<(String, SourceLocation)> {
        let data = self.class_data.get(class_name)?;
        let def = data.constants.get(constant_name)?;
        let file_path = def.file_path.as_deref()?;
        let loc = def.loc?;
        Some((file_path.to_string(), loc))
    }

    pub fn lookup_constant_definition_location_through_ancestors(
        &self,
        class_name: &str,
        constant_name: &str,
    ) -> Option<(String, SourceLocation)> {
        let mut seen = Vec::new();
        self.lookup_constant_definition_location_through_ancestors_inner(
            class_name,
            constant_name,
            &mut seen,
        )
    }

    fn lookup_constant_definition_location_through_ancestors_inner<'a>(
        &'a self,
        class_name: &'a str,
        constant_name: &str,
        seen: &mut Vec<&'a str>,
    ) -> Option<(String, SourceLocation)> {
        if seen.contains(&class_name) {
            return None;
        }
        seen.push(class_name);
        if let Some(location) = self.lookup_constant_definition_location(class_name, constant_name)
        {
            return Some(location);
        }
        let data = self.class_data.get(class_name)?;
        for mixin in data.mixins.iter().rev() {
            if matches!(mixin.kind, MixinKind::Include | MixinKind::Prepend)
                && let Some(location) = self
                    .lookup_constant_definition_location_through_ancestors_inner(
                        mixin.module_name.as_ref(),
                        constant_name,
                        seen,
                    )
            {
                return Some(location);
            }
        }
        if let Some(superclass) = &data.superclass
            && let Some(location) = self
                .lookup_constant_definition_location_through_ancestors_inner(
                    self.resolve_superclass_ref_borrow(class_name, superclass.as_ref()),
                    constant_name,
                    seen,
                )
        {
            return Some(location);
        }
        None
    }

    /// constant lookup that also walks the ancestor chain (mixins/superclass) -- Ruby bare constant resolution.
    pub fn lookup_constant_through_ancestors(
        &self,
        class_name: &str,
        constant_name: &str,
    ) -> Option<Type> {
        let mut seen = Vec::new();
        self.lookup_constant_through_ancestors_inner(class_name, constant_name, &mut seen)
    }

    pub fn constant_completion_candidates_for_namespace(
        &self,
        namespace: &str,
        class_context: &str,
    ) -> Vec<ConstantCompletionCandidate> {
        let mut items = BTreeMap::new();
        let mut seen_owners = HashSet::new();
        for owner_path in self.constant_completion_owner_paths(namespace, class_context) {
            if !seen_owners.insert(owner_path.clone()) {
                continue;
            }
            self.collect_constant_completion_candidates_from_owner(&owner_path, &mut items);
        }
        items.into_values().collect()
    }

    pub fn resolve_class_name_for_type_name(
        &self,
        type_name: &str,
        class_context: &str,
    ) -> Option<String> {
        let type_name = type_name.trim();
        if type_name.is_empty() {
            return None;
        }
        let bare = type_name.strip_prefix("::").unwrap_or(type_name);
        if bare.is_empty() {
            return None;
        }

        let candidates = if type_name.starts_with("::") {
            vec![bare.to_string()]
        } else {
            Self::scoped_constant_candidates_for_context(bare, class_context)
        };

        for candidate in candidates {
            if let Some(target) =
                self.resolve_constant_alias_target_for_completion(&candidate, class_context)
            {
                return Some(target);
            }
        }
        None
    }

    fn constant_completion_owner_paths(&self, namespace: &str, class_context: &str) -> Vec<String> {
        let namespace = namespace.trim();
        if namespace.is_empty() || namespace == "::" {
            return vec![String::new()];
        }

        let bare = namespace.strip_prefix("::").unwrap_or(namespace);
        if bare.is_empty() {
            return vec![String::new()];
        }

        let mut owners = Vec::new();
        let candidates = if namespace.starts_with("::") {
            vec![bare.to_string()]
        } else {
            Self::scoped_constant_candidates_for_context(bare, class_context)
        };

        for candidate in candidates {
            self.push_constant_completion_owner_candidate(&candidate, class_context, &mut owners);
        }
        owners
    }

    fn push_constant_completion_owner_candidate(
        &self,
        candidate: &str,
        class_context: &str,
        owners: &mut Vec<String>,
    ) {
        if self.has_class(candidate) {
            owners.push(candidate.to_string());
        }
        if let Some(target) =
            self.resolve_constant_alias_target_for_completion(candidate, class_context)
        {
            owners.push(target);
        }
        if let Some((prefix, last)) = candidate.rsplit_once("::")
            && let Some(target_prefix) =
                self.resolve_constant_alias_target_for_completion(prefix, class_context)
        {
            let aliased = crate::sym::join_scope(&target_prefix, last);
            if self.has_class(&aliased) {
                owners.push(aliased.clone());
            }
            if let Some(target) = self.resolve_constant_alias_target_for_completion(&aliased, "") {
                owners.push(target);
            }
        }
    }

    fn resolve_constant_alias_target_for_completion(
        &self,
        path: &str,
        class_context: &str,
    ) -> Option<String> {
        let mut current = path.trim_scope_prefix().to_string();
        let mut seen = HashSet::new();
        for _ in 0..16 {
            if current.is_empty() {
                return Some(String::new());
            }
            if self.has_class(&current) {
                return Some(current);
            }
            if !seen.insert(current.clone()) {
                return None;
            }
            let ty = self.constant_type_for_path_without_alias(&current, class_context)?;
            match ty {
                Type::Singleton(target) | Type::Class(target) => {
                    let target = Self::strip_type_arguments(&target).to_string();
                    if target == current {
                        return self.has_class(&target).then_some(target);
                    }
                    current = target;
                }
                _ => return None,
            }
        }
        None
    }

    fn constant_type_for_path_without_alias(
        &self,
        path: &str,
        class_context: &str,
    ) -> Option<Type> {
        let bare = path.strip_prefix("::").unwrap_or(path);
        if bare.is_empty() {
            return None;
        }

        if path.starts_with("::") {
            return self.constant_type_for_absolute_path(bare);
        }

        if let Some((prefix, const_name)) = bare.rsplit_once("::") {
            for owner in Self::scoped_constant_candidates_for_context(prefix, class_context) {
                if let Some(ty) = self.lookup_constant_through_ancestors(&owner, const_name) {
                    return Some(ty);
                }
            }
            return self.lookup_constant_through_ancestors(prefix, const_name);
        }

        for candidate in Self::scoped_constant_candidates_for_context(bare, class_context) {
            if let Some((owner, const_name)) = candidate.rsplit_once("::")
                && let Some(ty) = self.lookup_constant_type(owner, const_name)
            {
                return Some(ty);
            }
        }
        if !class_context.is_empty()
            && let Some(ty) = self.lookup_constant_through_ancestors(class_context, bare)
        {
            return Some(ty);
        }
        self.lookup_constant_through_ancestors("Object", bare)
    }

    fn constant_type_for_absolute_path(&self, bare: &str) -> Option<Type> {
        if let Some((owner, const_name)) = bare.rsplit_once("::") {
            self.lookup_constant_through_ancestors(owner, const_name)
        } else {
            self.lookup_constant_through_ancestors("Object", bare)
        }
    }

    fn scoped_constant_candidates_for_context(bare: &str, class_context: &str) -> Vec<String> {
        let mut candidates = Vec::new();
        if !class_context.is_empty() {
            let mut scope: Option<&str> = Some(class_context);
            while let Some(s) = scope {
                candidates.push(crate::sym::join_scope(s, bare));
                scope = s.rsplit_once("::").map(|(parent, _)| parent);
            }
        }
        candidates.push(bare.to_string());
        candidates
    }

    fn collect_constant_completion_candidates_from_owner(
        &self,
        owner_path: &str,
        items: &mut BTreeMap<String, ConstantCompletionCandidate>,
    ) {
        // `items` keeps names sorted, so the class map is scanned without sorting a copy.
        for (class_name, data) in &self.class_data {
            let class_name = class_name.as_str();
            let Some(name) = Self::direct_nested_constant_name(owner_path, class_name) else {
                continue;
            };
            let kind = if data.is_module {
                ConstantCompletionKind::Module
            } else {
                ConstantCompletionKind::Class
            };
            items.insert(
                name.clone(),
                ConstantCompletionCandidate {
                    name,
                    full_name: class_name.to_string(),
                    kind,
                    const_type: Some(Type::Singleton(Sym::new(class_name))),
                },
            );
        }

        let owner_class = if owner_path.is_empty() {
            "Object"
        } else {
            owner_path
        };
        if let Some(data) = self.class_data_for(owner_class) {
            for (name, constant) in &data.constants {
                let full_name = Self::constant_full_name(owner_path, name.as_str());
                items
                    .entry(name.to_string())
                    .or_insert_with(|| ConstantCompletionCandidate {
                        name: name.to_string(),
                        full_name,
                        kind: ConstantCompletionKind::Constant,
                        const_type: Some(constant.const_type.clone()),
                    });
            }
        }
    }

    fn direct_nested_constant_name(owner_path: &str, class_name: &str) -> Option<String> {
        let rest = if owner_path.is_empty() {
            class_name
        } else {
            class_name.strip_prefix(owner_path)?.strip_prefix("::")?
        };
        (!rest.is_empty() && !rest.contains("::")).then(|| rest.to_string())
    }

    fn constant_full_name(owner_path: &str, constant_name: &str) -> String {
        if owner_path.is_empty() {
            constant_name.to_string()
        } else {
            crate::sym::join_scope(owner_path, constant_name)
        }
    }

    fn strip_type_arguments(class_name: &str) -> &str {
        class_name
            .find('[')
            .map(|idx| &class_name[..idx])
            .unwrap_or(class_name)
    }

    /// bare nested-namespace reference from an includer: resolves the FQN `{ancestor}::{name}` up the ancestor chain.
    pub fn resolve_nested_namespace_through_ancestors(
        &self,
        class_name: &str,
        name: &str,
    ) -> Option<String> {
        let mut seen = Vec::new();
        self.resolve_nested_namespace_through_ancestors_inner(class_name, name, &mut seen)
    }

    fn resolve_nested_namespace_through_ancestors_inner<'a>(
        &'a self,
        class_name: &'a str,
        name: &str,
        seen: &mut Vec<&'a str>,
    ) -> Option<String> {
        if seen.contains(&class_name) {
            return None;
        }
        seen.push(class_name);
        let data = self.class_data.get(class_name)?;
        let nested = crate::sym::join_scope(class_name, name);
        if self.class_data.contains_key(nested.as_str()) {
            return Some(nested);
        }
        // mixin/superclass names are first resolved to an FQN in the enclosing scope, just like
        // `lookup_constant_through_ancestors_inner`, then walked (supports nested includes).
        for mixin in data.mixins.iter().rev() {
            if matches!(mixin.kind, MixinKind::Include | MixinKind::Prepend) {
                let resolved =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if let Some(found) =
                    self.resolve_nested_namespace_through_ancestors_inner(resolved, name, seen)
                {
                    return Some(found);
                }
            }
        }
        if let Some(superclass) = &data.superclass {
            let resolved = self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
            if let Some(found) =
                self.resolve_nested_namespace_through_ancestors_inner(resolved, name, seen)
            {
                return Some(found);
            }
        }
        None
    }

    fn lookup_constant_through_ancestors_inner<'a>(
        &'a self,
        class_name: &'a str,
        constant_name: &str,
        seen: &mut Vec<&'a str>,
    ) -> Option<Type> {
        if seen.contains(&class_name) {
            return None;
        }
        seen.push(class_name);
        let data = self.class_data.get(class_name)?;
        if let Some(def) = data.constants.get(constant_name) {
            return Some(def.const_type.clone());
        }
        // shortened mixin/superclass names are resolved to an FQN in the enclosing scope before being walked.
        for mixin in data.mixins.iter().rev() {
            if matches!(mixin.kind, MixinKind::Include | MixinKind::Prepend) {
                let resolved =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if let Some(ty) =
                    self.lookup_constant_through_ancestors_inner(resolved, constant_name, seen)
                {
                    return Some(ty);
                }
            }
        }
        if let Some(superclass) = &data.superclass {
            let resolved = self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
            if let Some(ty) =
                self.lookup_constant_through_ancestors_inner(resolved, constant_name, seen)
            {
                return Some(ty);
            }
        }
        None
    }

    /// for `attr_reader`, return the ivar's type if the backing ivar is concrete, even when the raw type is Untyped.
    pub(crate) fn resolve_attr_reader_return_type(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        if !self
            .attr_reader_return_cache_enabled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return self.resolve_attr_reader_return_type_inner(
                class_name,
                method_name,
                is_singleton,
            );
        }
        // only a call entered with the full depth budget and no attr-reader guard held is
        // context-free; a nested one can be cut short by either guard, so its result is
        // not a function of the key alone.
        let context_free = RESOLVE_DEPTH.with(|depth| depth.get()) == 0
            && ATTR_READER_VISITING.with(|cell| cell.borrow().is_empty());
        if !context_free {
            return self.resolve_attr_reader_return_type_inner(
                class_name,
                method_name,
                is_singleton,
            );
        }
        let key = (Sym::new(class_name), Sym::new(method_name), is_singleton);
        if let Some(entry) = self.attr_reader_return_cache.get(&key) {
            for &(owner, method) in &entry.reads {
                note_return_type_read(owner, method);
            }
            return entry.ty.clone();
        }
        let outer = RETURN_TYPE_READS.with(|cell| cell.borrow_mut().replace(FxHashSet::default()));
        let ty = self.resolve_attr_reader_return_type_inner(class_name, method_name, is_singleton);
        let inner = RETURN_TYPE_READS.with(|cell| {
            let mut slot = cell.borrow_mut();
            let inner = slot.take().unwrap_or_default();
            *slot = outer;
            if let Some(set) = slot.as_mut() {
                set.extend(inner.iter().copied());
            }
            inner
        });
        self.attr_reader_return_cache.insert(
            key,
            Arc::new(AttrReaderReturn {
                ty: ty.clone(),
                reads: inner.into_iter().collect(),
            }),
        );
        ty
    }

    fn resolve_attr_reader_return_type_inner(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        // the ivar name comes from the class supplying the method, but ivar state is looked up on the receiver class (it gets assigned where included).
        let ivar = self.attr_ivar_name_through_ancestors(class_name, method_name, is_singleton)?;
        // the attr-reader->initialize->param->attr-reader mutual recursion is cut off via `visiting`.
        let _attr_guard = AttrReaderVisitGuard::enter(class_name, &ivar, is_singleton)?;
        let data = self.class_data.get(class_name)?;
        let types = if is_singleton {
            data.cold().singleton_ivars.get(ivar.as_str())
        } else {
            data.ivars.get(ivar.as_str())
        };
        if let Some(types) = types
            && !types.is_empty()
        {
            let ivar_ty = if types.len() == 1 {
                types[0].clone()
            } else {
                Type::from_type_vec(types.clone())
            };
            if matches!(ivar_ty, Type::Union(_)) && Self::holds_deferred_ivar_value(&ivar_ty) {
                let resolved =
                    self.resolve_deferred_ivar_value(class_name, is_singleton, &ivar, &ivar_ty);
                if resolved != Type::Untyped && Self::is_resolved_attr_return_type(&resolved) {
                    return Some(resolved);
                }
                // `@h = h.dup` makes the value `X | f(h)`. Handing that out for `h` puts the
                // whole value inside the next write, and each writer nests it once more. Such
                // a value has no finite expansion, so the reader stays a reference.
                if self.ivar_value_nests_own_reader(class_name, is_singleton, &ivar, &ivar_ty) {
                    return None;
                }
                return Some(ivar_ty);
            } else if !matches!(
                ivar_ty,
                Type::Untyped
                    | Type::ParamRef(_)
                    | Type::KeywordParamRef(_)
                    | Type::IvarRef(_)
                    | Type::MethodReturnRef(..)
                    | Type::BlockYieldRef(..)
                    | Type::BlockCallRef(..)
                    | Type::ReceiverMethodRef(..)
            ) {
                return Some(ivar_ty);
            } else if matches!(
                ivar_ty,
                Type::IvarRef(_)
                    | Type::MethodReturnRef(..)
                    | Type::BlockCallRef(..)
                    | Type::ReceiverMethodRef(..)
            ) {
                let resolved =
                    self.resolve_deferred_refs_for_context(class_name, is_singleton, &ivar_ty);
                if resolved != Type::Untyped && Self::is_resolved_attr_return_type(&resolved) {
                    return Some(resolved);
                }
            }
        }
        if !is_singleton
            && let Some(ty) = self.infer_attr_type_from_initialize(class_name, &ivar)
            && ty != Type::Untyped
            && Self::is_resolved_attr_return_type(&ty)
        {
            return Some(ty);
        }
        None
    }

    pub(crate) fn attr_reader_ivar_type(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        let ivar = self.attr_ivar_name_through_ancestors(class_name, method_name, is_singleton)?;
        if is_singleton {
            self.lookup_singleton_ivar_type(class_name, &ivar)
        } else {
            self.lookup_ivar_type(class_name, &ivar)
        }
    }

    fn attr_ivar_name_through_ancestors(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<String> {
        let (owner, owner_is_singleton) =
            self.resolve_method_call_owner_ref(class_name, method_name, is_singleton)?;
        let data = self.class_data.get(owner)?;
        Self::method_for_lookup_kind(data, method_name, Some(owner_is_singleton))
            .and_then(|method| method.attr_ivar.clone())
    }

    /// determines whether a method is a pure reader (attr/ivar/AR column reader, excluding associations): used for self-fact narrowing. Also walks the mixin chain.
    pub(crate) fn is_pure_ivar_reader_method(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        let mut seen = Vec::new();
        self.is_pure_ivar_reader_through_ancestors(class_name, method_name, is_singleton, &mut seen)
            .unwrap_or(false)
    }

    fn is_pure_ivar_reader_through_ancestors<'a>(
        &'a self,
        class_name: &'a str,
        method_name: &str,
        is_singleton: bool,
        seen: &mut Vec<&'a str>,
    ) -> Option<bool> {
        if seen.contains(&class_name) {
            return None;
        }
        seen.push(class_name);
        let data = self.class_data.get(class_name)?;

        if !is_singleton {
            for mixin in data.mixins.iter().rev() {
                if mixin.kind != MixinKind::Prepend {
                    continue;
                }
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if let Some(result) =
                    self.is_pure_ivar_reader_through_ancestors(mixin_ref, method_name, false, seen)
                {
                    return Some(result);
                }
            }
        }

        // a hand-written bare ivar reader (`def x = @x` / `def x; @x; end`).
        if !is_singleton
            && data
                .cold()
                .bare_ivar_readers
                .contains(&(Sym::new(method_name), false))
        {
            return Some(true);
        }
        if data
            .cold()
            .memoized_readers
            .contains(&(Sym::new(method_name), is_singleton))
        {
            return Some(true);
        }
        // comes from `attr_reader` / `attr_accessor` (holds a backing ivar).
        if let Some(method) = Self::method_for_lookup_kind(data, method_name, Some(is_singleton)) {
            return Some(
                method.attr_ivar.is_some()
                    || data.reads_column_through_generated_reader(method_name),
            );
        }
        // a DB column reader from the AR schema (matches a column name; excludes associations/writers/predicates).
        if !is_singleton
            && let Some(pattern) = data.cold().dirty_method_pattern.as_ref()
            && pattern.has_column(method_name)
        {
            return Some(true);
        }

        if !is_singleton {
            for mixin in data.mixins.iter().rev() {
                if mixin.kind != MixinKind::Include {
                    continue;
                }
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if let Some(result) =
                    self.is_pure_ivar_reader_through_ancestors(mixin_ref, method_name, false, seen)
                {
                    return Some(result);
                }
            }
        }
        if let Some(superclass) = &data.superclass
            && let Some(result) = self.is_pure_ivar_reader_through_ancestors(
                self.resolve_superclass_ref_borrow(class_name, superclass.as_ref()),
                method_name,
                is_singleton,
                seen,
            )
        {
            return Some(result);
        }
        None
    }

    fn enable_owner_lookup_cache(&self) {
        // A lookup that found no owner before declarations were merged must not answer now.
        self.first_owner_cache.clear();
        self.owner_lookup_cache.clear();
        self.owner_lookup_cache_enabled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn apply_global_resolution(&mut self) {
        self.apply_pending_ivar_appends();
        self.apply_mixin_hook_mixins();
        self.expand_define_method_macro_call_sites();
        self.propagate_call_sites_for_hover();
        self.build_subclass_index();
        self.finalize_pending_scoped_type_refs();
        self.enable_owner_lookup_cache();
        self.resolve_subclass_method_refs_global();
        self.resolve_method_param_refs_from_call_sites();
        self.resolve_param_refs_global();
        self.resolve_method_return_refs_global();
        self.apply_void_when_unknown_returns(None);
    }

    pub fn apply_display_resolution_for_targets(&mut self, target_classes: &HashSet<String>) {
        if target_classes.is_empty() {
            self.apply_global_resolution();
            return;
        }
        let timing = std::env::var_os("TYDA_RESOLUTION_TIMING").is_some();
        let mut stamp = std::time::Instant::now();
        let report = |label: &str, stamp: &mut std::time::Instant| {
            if timing {
                eprintln!(
                    "display-resolution {label}: {:.3}s",
                    stamp.elapsed().as_secs_f64()
                );
            }
            *stamp = std::time::Instant::now();
        };
        self.apply_pending_ivar_appends();
        self.apply_mixin_hook_mixins();
        report("apply_mixin_hook_mixins", &mut stamp);
        self.propagate_call_sites_for_target_classes(target_classes);
        report("propagate_call_sites_for_target_classes", &mut stamp);
        self.build_subclass_index();
        report("build_subclass_index", &mut stamp);
        self.finalize_pending_scoped_type_refs();
        report("finalize_pending_scoped_type_refs", &mut stamp);
        self.enable_owner_lookup_cache();
        report("enable_owner_lookup_cache", &mut stamp);
        self.resolve_subclass_method_refs_global();
        report("resolve_subclass_method_refs_global", &mut stamp);
        let target_class_names: Vec<Sym> = self
            .user_defined_class_names_unsorted()
            .into_iter()
            .filter(|class_name| target_classes.contains(class_name.as_str()))
            .collect();
        self.resolve_method_param_refs_from_call_sites_for_classes(&target_class_names);
        report(
            "resolve_method_param_refs_from_call_sites_for_classes",
            &mut stamp,
        );
        self.resolve_param_refs_for_classes(&target_class_names);
        report("resolve_param_refs_for_classes", &mut stamp);
        let return_ref_class_names: Vec<Sym> = self
            .source_method_class_names_unsorted()
            .into_iter()
            .filter(|class_name| target_classes.contains(class_name.as_str()))
            .collect();
        self.resolve_method_return_refs_for_classes(&return_ref_class_names);
        report("resolve_method_return_refs_for_classes", &mut stamp);
    }

    /// CLI rendering keeps propagated user-defined call sites so rendered
    /// signatures can still show project-derived parameter types.
    pub fn apply_cli_resolution(&mut self) {
        self.apply_cli_call_site_resolution();
        self.apply_cli_return_resolution();
    }

    /// The part of `apply_cli_resolution` up to the point where every call site is in place,
    /// so the callers' argument types for a method are known.
    pub fn apply_cli_call_site_resolution(&mut self) {
        if crate::trace::enabled() {
            self.record_trace_bodies();
        }
        let mut report = cli_resolution_reporter();
        self.apply_pending_ivar_appends();
        self.apply_mixin_hook_mixins();
        self.expand_define_method_macro_call_sites();
        report("mixin-hooks");
        self.build_subclass_index();
        self.finalize_pending_scoped_type_refs();
        self.enable_owner_lookup_cache();
        report("subclass-index");
        self.resolve_subclass_method_refs_global();
        report("subclass-method-refs");
        let target_classes: HashSet<String> = self
            .user_defined_class_names_unsorted()
            .into_iter()
            .map(|name| name.to_string())
            .collect();
        self.propagate_call_sites_for_target_classes(&target_classes);
        report("call-site-propagation");
    }

    /// The rest of `apply_cli_resolution`: parameter types from the call sites, then returns.
    pub fn apply_cli_return_resolution(&mut self) {
        let mut report = cli_resolution_reporter();
        self.resolve_method_param_refs_from_call_sites();
        report("method-param-refs");
        self.resolve_param_refs_global();
        report("param-refs");
        self.resolve_method_return_refs_global();
        report("method-return-refs");
    }

    /// Whether the method a call reaches returns something its arguments or block decide: a
    /// source return that holds a parameter, or an RBS method with overloads, type parameters,
    /// or a block. `None` when the receiver's class has no such method here, which a
    /// declaration not loaded yet may still add.
    fn call_result_depends_on_arguments(&self, receiver: &Type, method_name: Sym) -> Option<bool> {
        let class_name = Self::type_to_class_name(receiver)?;
        let is_singleton = matches!(receiver, Type::Singleton(_));
        let method = self
            .first_method_call_owner_cached(&class_name, &method_name, is_singleton)
            .and_then(|(owner, owner_singleton)| {
                self.lookup_method_def(&owner, &method_name, owner_singleton)
            })?;
        // Inference refines a generic receiver's type arguments from arguments that take
        // them (`set + other`).
        let refines_type_arguments = matches!(receiver, Type::Generic { .. })
            && method.rbs_method_types.iter().any(|method_type| {
                method_type
                    .function_type
                    .param_types()
                    .any(rbs_ir::RbsType::mentions_variable)
            });
        Some(
            refines_type_arguments
                || !method.extra_overloads.is_empty()
                || method.rbs_method_types.len() > 1
                || method.rbs_method_types.iter().any(|method_type| {
                    !method_type.type_params.is_empty() || method_type.block.is_some()
                })
                || Self::type_contains_matching(&method.raw_return_type, &|leaf| {
                    matches!(
                        leaf,
                        Type::ParamRef(_) | Type::KeywordParamRef(_) | Type::BlockReturnRef
                    )
                }),
        )
    }

    /// The callers' merged argument types for a parameter-dependent body, with their
    /// references resolved, or `None` when no caller passes a known type.
    pub fn param_replay_request(&self, body: &ParamDependentBody) -> Option<ParamReplayRequest> {
        self.param_replay_request_noting_receivers(body, &mut Vec::new())
    }

    /// `param_replay_request`, also adding to `undeclared` the class of each typed receiver
    /// that has no such method here. Its declaration may not be loaded yet, and the answer
    /// can change once it is.
    pub fn param_replay_request_noting_receivers(
        &self,
        body: &ParamDependentBody,
        undeclared: &mut Vec<String>,
    ) -> Option<ParamReplayRequest> {
        let data = self.class_data.get(&body.owner)?;
        let method = data.methods.iter().find(|method| {
            method.name == body.method && method.is_singleton == body.is_singleton
        })?;
        if method.origin.is_synthetic_dsl() {
            return None;
        }
        let settled = |ty: &Type| {
            Self::is_concrete_for_global_resolve(ty) && !Self::type_contains_untyped_member(ty)
        };
        // A block value the merged files answer lets the replay type what the body gave to
        // other methods and ivars.
        let mut block_values_resolve = false;
        for fact in &body.block_value_facts {
            fact.for_each_type(&mut |ty| {
                ty.for_each_block_yield_ref(&mut |block_value| {
                    if block_values_resolve {
                        return;
                    }
                    let resolved = self.resolve_deferred_refs_for_context(
                        &body.owner,
                        body.is_singleton,
                        block_value,
                    );
                    block_values_resolve =
                        resolved != Type::Untyped && !resolved.contains_block_yield_ref();
                });
            });
        }
        // Apart from that, only an unsettled return or yield can take the replay's result.
        let yields_settled = self
            .lookup_method_block_meta(body.owner.as_str(), body.method.as_str(), body.is_singleton)
            .is_none_or(|meta| meta.yield_param_types.iter().all(settled));
        if settled(&method.raw_return_type) && yields_settled && !block_values_resolve {
            return None;
        }
        let mut sites: Vec<&CallSite> = data
            .call_sites
            .iter()
            .filter(|site| {
                site.method_name.as_ref() == body.method.as_str()
                    && site.method_is_singleton == body.is_singleton
            })
            .collect();
        sites.extend(self.ancestor_self_call_sites(
            &body.owner,
            body.method.as_str(),
            body.is_singleton,
        ));
        let _caller_ctx_memo_scope = CallerCtxMemoScope::enter();
        let _hop_memo = DeferredHopMemoScope::enter();
        // The replay helps a call on a reference once the merged files type the receiver.
        let references_resolve = body.reference_calls.iter().any(|call| {
            let receiver = self.resolve_deferred_refs_for_context(
                &body.owner,
                body.is_singleton,
                &call.receiver,
            );
            // A receiver with a known class (`Array[untyped]`) picks the method, even when its
            // type arguments are unknown.
            let has_class = Self::is_concrete_for_global_resolve(&receiver)
                && Self::type_to_class_name(&receiver).is_some();
            if !settled(&receiver) && !has_class {
                return false;
            }
            if call.untyped {
                return true;
            }
            match self.call_result_depends_on_arguments(&receiver, call.method) {
                Some(depends) => depends,
                None => {
                    let class_name = Self::type_to_class_name(&receiver);
                    let unloaded = class_name
                        .as_deref()
                        .is_some_and(|name| self.class_data_for(name).is_none());
                    undeclared.extend(class_name);
                    // A generic receiver's class that is not loaded yet may still have a
                    // method that takes its type arguments.
                    unloaded && matches!(receiver, Type::Generic { .. })
                }
            }
        });
        if sites.is_empty() {
            return (references_resolve || block_values_resolve).then(|| ParamReplayRequest {
                body: body.clone(),
                positional: Vec::new(),
                keywords: Vec::new(),
                reads_other_files: true,
                records_block_value_facts: block_values_resolve,
            });
        }
        let (positional, keywords) = self.merged_call_site_param_types(method, &sites);
        // A parameter whose callers pass a type that still holds references keeps its own
        // reference, so the replay types that part as the first pass did. Resolving those
        // references here, before returns resolve, would repeat that work for every body.
        // The replay helps only when a parameter whose call lost its shape gets a type.
        let mut known = references_resolve || block_values_resolve;
        let mut settle = |ty: Type, unsettled: Type, lost_shape: bool| {
            if ty != Type::Untyped && Self::is_concrete_for_global_resolve(&ty) {
                known |= lost_shape;
                ty
            } else {
                unsettled
            }
        };
        let positional: Vec<Type> = positional
            .into_iter()
            .enumerate()
            .map(|(index, ty)| settle(ty, Type::ParamRef(index), body.positional.contains(&index)))
            .collect();
        let keywords: Vec<(SharedName, Type)> = keywords
            .into_iter()
            .map(|(name, ty)| {
                let name = Sym::new(&name);
                let lost_shape = body.keywords.contains(&name);
                let settled = settle(ty, Type::KeywordParamRef(name), lost_shape);
                (SharedName::from(name.as_str()), settled)
            })
            .collect();
        known.then(|| ParamReplayRequest {
            body: body.clone(),
            positional,
            keywords,
            reads_other_files: references_resolve || block_values_resolve,
            records_block_value_facts: block_values_resolve,
        })
    }

    pub fn propagate_call_sites_for_hover(&mut self) {
        self.apply_mixin_hook_mixins();
        let class_names = self.class_names_unsorted();
        let class_index: HashMap<&str, usize> = class_names
            .iter()
            .enumerate()
            .map(|(idx, name)| (name.as_str(), idx))
            .collect();
        let mut propagated_to_owners: Vec<GroupedCallSites> =
            std::iter::repeat_with(GroupedCallSites::default)
                .take(class_names.len())
                .collect();
        let mut propagated_to_object = GroupedCallSites::default();
        let mut mro_cache: FxHashMap<(usize, SharedName, bool), Vec<(usize, bool)>> =
            FxHashMap::default();

        for (class_idx, class_name) in class_names.iter().enumerate() {
            if class_name.as_str() == "Object" {
                continue;
            }
            let Some(data) = self.class_data.get(class_name) else {
                continue;
            };
            for site in &data.call_sites {
                if site.method_name.as_ref() != "initialize"
                    && !self.has_method_variant(
                        class_name,
                        site.method_name.as_ref(),
                        site.method_is_singleton,
                    )
                {
                    let cache_key = (
                        class_idx,
                        site.method_name.clone(),
                        site.method_is_singleton,
                    );
                    let owners = mro_cache.entry(cache_key).or_insert_with(|| {
                        self.resolve_method_call_owner_ref(
                            class_name,
                            site.method_name.as_ref(),
                            site.method_is_singleton,
                        )
                        .into_iter()
                        .filter_map(|(owner, is_singleton)| {
                            class_index
                                .get(owner)
                                .copied()
                                .map(|idx| (idx, is_singleton))
                        })
                        .collect()
                    });
                    if owners.is_empty() {
                        if !site.method_is_singleton {
                            Self::push_or_merge_call_site(&mut propagated_to_object, site.clone());
                        }
                    } else {
                        for (owner_idx, owner_method_is_singleton) in owners.iter() {
                            if *owner_idx != class_idx
                                || *owner_method_is_singleton != site.method_is_singleton
                            {
                                let mut propagated = site.clone();
                                propagated.method_is_singleton = *owner_method_is_singleton;
                                Self::push_or_merge_call_site(
                                    &mut propagated_to_owners[*owner_idx],
                                    propagated,
                                );
                            }
                        }
                    }
                }
            }
        }

        for (owner_idx, new_sites) in propagated_to_owners.into_iter().enumerate() {
            if new_sites.is_empty() {
                continue;
            }
            let data = self.class_data_mut(&class_names[owner_idx]);
            Self::merge_summarized_call_sites(data, new_sites.into_sites());
        }
        let object_data = self.class_data_mut("Object");
        Self::merge_summarized_call_sites(object_data, propagated_to_object.into_sites());
    }

    pub fn propagate_call_sites_for_target_classes(&mut self, target_classes: &HashSet<String>) {
        self.apply_mixin_hook_mixins();
        let include_object = target_classes.contains("Object");
        // Name only: `extend self` maps singleton calls onto instance methods.
        let target_method_names: Option<FxHashSet<Sym>> = if include_object {
            None
        } else {
            let mut names = FxHashSet::default();
            for class_name in target_classes {
                let Some(data) = self.class_data.get(class_name.as_str()) else {
                    continue;
                };
                for (method_name, slots) in data.method_index.iter() {
                    if slots.instance.is_some() || slots.singleton.is_some() {
                        names.insert(method_name);
                    }
                }
            }
            if names.is_empty() {
                return;
            }
            Some(names)
        };

        let class_names = self.class_names_unsorted();
        let class_index: HashMap<&str, usize> = class_names
            .iter()
            .enumerate()
            .map(|(idx, name)| (name.as_str(), idx))
            .collect();
        let target_flags: Vec<bool> = class_names
            .iter()
            .map(|name| target_classes.contains(name.as_str()))
            .collect();
        let mut propagated_to_owners: Vec<GroupedCallSites> =
            std::iter::repeat_with(GroupedCallSites::default)
                .take(class_names.len())
                .collect();
        let mut propagated_to_object = GroupedCallSites::default();

        // Each class's sites find their owners on their own, so classes run in parallel; the
        // sites then fold into their owners in class order, as one walk would. Chunks keep
        // only a bounded number of copied sites waiting for the fold.
        use rayon::prelude::*;
        const PROPAGATION_CHUNK: usize = 256;
        let indexed: Vec<(usize, &Sym)> = class_names.iter().enumerate().collect();
        for chunk in indexed.chunks(PROPAGATION_CHUNK) {
            let per_class: Vec<Vec<(Option<usize>, CallSite)>> = chunk
                .par_iter()
                .map(|&(class_idx, class_name)| {
                    self.propagated_call_sites_of(
                        class_idx,
                        class_name,
                        target_method_names.as_ref(),
                        &class_index,
                        &target_flags,
                        include_object,
                    )
                })
                .collect();
            for (owner_idx, site) in per_class.into_iter().flatten() {
                match owner_idx {
                    Some(owner_idx) => {
                        Self::push_or_merge_call_site(&mut propagated_to_owners[owner_idx], site);
                    }
                    None => Self::push_or_merge_call_site(&mut propagated_to_object, site),
                }
            }
        }

        for (owner_idx, new_sites) in propagated_to_owners.into_iter().enumerate() {
            if new_sites.is_empty() || !target_flags[owner_idx] {
                continue;
            }
            let data = self.class_data_mut(&class_names[owner_idx]);
            Self::merge_summarized_call_sites(data, new_sites.into_sites());
        }

        if include_object {
            let object_data = self.class_data_mut("Object");
            Self::merge_summarized_call_sites(object_data, propagated_to_object.into_sites());
        }
    }

    /// The call sites of `class_name` that propagate to an owner of the called method, in
    /// site order, with the owner's index (`None` is `Object`).
    fn propagated_call_sites_of(
        &self,
        class_idx: usize,
        class_name: &Sym,
        target_method_names: Option<&FxHashSet<Sym>>,
        class_index: &HashMap<&str, usize>,
        target_flags: &[bool],
        include_object: bool,
    ) -> Vec<(Option<usize>, CallSite)> {
        let mut propagated_sites = Vec::new();
        if class_name.as_str() == "Object" {
            return propagated_sites;
        }
        let Some(data) = self.class_data.get(class_name) else {
            return propagated_sites;
        };
        let mut mro_cache: FxHashMap<(SharedName, bool), Vec<(usize, bool)>> = FxHashMap::default();
        for site in &data.call_sites {
            if site.method_name.as_ref() == "initialize" {
                continue;
            }
            if let Some(target_method_names) = target_method_names
                && !target_method_names.contains(&Sym::new(site.method_name.as_ref()))
            {
                continue;
            }
            if self.has_method_variant(
                class_name,
                site.method_name.as_ref(),
                site.method_is_singleton,
            ) {
                continue;
            }
            let owners = mro_cache
                .entry((site.method_name.clone(), site.method_is_singleton))
                .or_insert_with(|| {
                    self.resolve_method_call_owner_ref(
                        class_name,
                        site.method_name.as_ref(),
                        site.method_is_singleton,
                    )
                    .into_iter()
                    .filter_map(|(owner, is_singleton)| {
                        class_index
                            .get(owner)
                            .copied()
                            .map(|idx| (idx, is_singleton))
                    })
                    .collect()
                });
            if owners.is_empty() {
                if include_object && !site.method_is_singleton {
                    propagated_sites.push((None, site.clone()));
                }
                continue;
            }
            for &(owner_idx, owner_method_is_singleton) in owners.iter() {
                if !target_flags[owner_idx] {
                    continue;
                }
                if owner_idx != class_idx || owner_method_is_singleton != site.method_is_singleton {
                    let mut propagated = site.clone();
                    propagated.method_is_singleton = owner_method_is_singleton;
                    propagated_sites.push((Some(owner_idx), propagated));
                }
            }
        }
        propagated_sites
    }

    pub fn get_annotated_param_type(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        param_index: usize,
    ) -> Option<Type> {
        self.class_data
            .get(class_name)
            .and_then(|data| {
                data.cold()
                    .annotated_params
                    .get(&(Sym::new(method_name), is_singleton))
                    .and_then(|params| params.get(&param_index))
            })
            .cloned()
    }

    pub fn set_annotated_param_type(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        param_index: usize,
        ty: Type,
    ) {
        let method_name = Sym::new(method_name);
        self.class_data_mut(class_name)
            .cold_mut()
            .annotated_params
            .entry((method_name, is_singleton))
            .or_default()
            .insert(param_index, ty);
    }

    pub fn add_ivar_type(&mut self, class_name: &str, ivar_name: &str, ty: Type) {
        let Some(ty) = Self::without_ivar_back_edges(ty, ivar_name) else {
            return;
        };
        if crate::trace::enabled() {
            crate::trace::record_ivar_write(class_name, ivar_name, false, &ty);
        }
        self.mark_class_has_method_body_facts(class_name);
        let data = self.class_data_mut(class_name);
        let types = data.ivars.entry(Sym::new(ivar_name)).or_default();
        Type::merge_into_vec(types, ty);
    }

    /// A written value that reads the ivar itself under a guard (`@x ||= v` after
    /// `return if @x.nil?`) adds only its other parts. `None` when nothing else is left.
    pub(crate) fn without_ivar_back_edges(ty: Type, ivar_name: &str) -> Option<Type> {
        let is_back_edge = |part: &Type| {
            let mut part = part;
            while let Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) = part
            {
                part = inner;
            }
            matches!(part, Type::IvarRef(name) if name.as_str() == ivar_name)
        };
        let has_projection = |part: &Type| {
            matches!(
                part,
                Type::TruthyProjection(_)
                    | Type::FalsyProjection(_)
                    | Type::NonNilProjection(_)
                    | Type::OrWriteReader(_)
            )
        };
        match ty {
            Type::Union(parts)
                if parts
                    .iter()
                    .any(|part| has_projection(part) && is_back_edge(part)) =>
            {
                let rest: Vec<Type> = parts
                    .into_iter()
                    .filter(|part| !(has_projection(part) && is_back_edge(part)))
                    .collect();
                (!rest.is_empty()).then(|| Type::from_type_vec_preserve_untyped(rest))
            }
            ty if has_projection(&ty) && is_back_edge(&ty) => None,
            ty => Some(ty),
        }
    }

    /// A call on a constant not seen yet leaves a `class_data` entry that holds only the call.
    pub(crate) fn has_class_declaration(&self, name: &str) -> bool {
        self.class_data.get(name).is_some_and(|data| {
            data.user_defined
                || data.loc.is_some()
                || data.is_module
                || data.superclass.is_some()
                || !data.methods.is_empty()
                || !data.constants.is_empty()
        })
    }

    /// A method body that runs before a nested class is defined reads its name bare
    /// (`Pulse`). Once the class body is done, a bare name that names no top-level class
    /// means the nested one (`Outer::Pulse`), as at runtime.
    pub(crate) fn qualify_late_nested_ivar_types(&mut self, class_name: &str) {
        let Some(data) = self.class_data.get(class_name) else {
            return;
        };
        let mut updates = Vec::new();
        for (ivar, types) in &data.ivars {
            let mut changed = false;
            let qualified: Vec<Type> = types
                .iter()
                .map(|ty| {
                    let next = Self::map_nominal_names(ty, &mut |name| {
                        if name.contains("::") || self.has_class_declaration(name) {
                            return None;
                        }
                        self.resolve_scoped_nominal_name(class_name, name)
                    });
                    changed |= next != *ty;
                    next
                })
                .collect();
            if changed {
                updates.push((*ivar, qualified));
            }
        }
        let data = self.class_data_mut(class_name);
        for (ivar, qualified) in updates {
            let mut merged = Vec::new();
            for ty in qualified {
                Type::merge_into_vec(&mut merged, ty);
            }
            data.ivars.insert(ivar, merged);
        }
    }

    pub fn replace_ivar_type(&mut self, class_name: &str, ivar_name: &str, ty: Type) {
        let Some(ty) = Self::without_ivar_back_edges(ty, ivar_name) else {
            return;
        };
        self.mark_class_has_method_body_facts(class_name);
        let data = self.class_data_mut(class_name);
        data.ivars.insert(Sym::new(ivar_name), vec![ty]);
    }

    pub fn snapshot_ivar_types(&self, class_name: &str) -> Vec<(String, Type)> {
        let Some(data) = self.class_data.get(class_name) else {
            return Vec::new();
        };
        data.ivars
            .iter()
            .filter_map(|(name, types)| {
                if types.is_empty() {
                    None
                } else {
                    Some((name.to_string(), Type::from_type_vec(types.clone())))
                }
            })
            .collect()
    }

    pub fn replace_singleton_ivar_type(&mut self, class_name: &str, ivar_name: &str, ty: Type) {
        self.class_data_mut(class_name)
            .cold_mut()
            .singleton_ivars
            .insert(Sym::new(ivar_name), vec![ty]);
    }

    pub fn add_singleton_ivar_type(&mut self, class_name: &str, ivar_name: &str, ty: Type) {
        let types = self
            .class_data_mut(class_name)
            .cold_mut()
            .singleton_ivars
            .entry(Sym::new(ivar_name))
            .or_default();
        Type::merge_into_vec(types, ty);
    }

    pub fn add_pending_ivar_append(&mut self, class_name: &str, append: PendingIvarAppend) {
        let pending = &mut self
            .class_data_mut(class_name)
            .cold_mut()
            .pending_singleton_ivar_appends;
        if !pending.contains(&append) {
            pending.push(append);
        }
    }

    pub fn pending_singleton_ivar_appends_for(&self, class_name: &str, ivar: &str) -> Vec<Type> {
        let Some(cold) = self
            .class_data
            .get(class_name)
            .and_then(|data| data.cold_opt())
        else {
            return Vec::new();
        };
        cold.pending_singleton_ivar_appends
            .iter()
            .filter(|append| append.ivar.as_str() == ivar)
            .map(|append| append.appended.clone())
            .collect()
    }

    /// Applies the in-place changes files left on ivars they did not know. An ivar that holds
    /// no array once every file is merged (a String with `<<`) is left as it is.
    pub fn apply_pending_ivar_appends(&mut self) {
        for mut data in self.class_data.values_mut() {
            if data
                .cold_opt()
                .is_none_or(|cold| cold.pending_singleton_ivar_appends.is_empty())
            {
                continue;
            }
            let data = data.write();
            let cold = data.cold_mut();
            let pending = cold.pending_singleton_ivar_appends.clone();
            for append in pending {
                let Some(types) = cold.singleton_ivars.get_mut(&append.ivar) else {
                    continue;
                };
                let current = Type::from_type_vec(types.clone());
                if !current.union_has_array_or_tuple() {
                    continue;
                }
                *types = vec![Type::array_after_changes_any_times(
                    &current,
                    &append.appended,
                )];
            }
        }
    }

    pub fn lookup_singleton_ivar_type(&self, class_name: &str, ivar_name: &str) -> Option<Type> {
        let data = self.class_data.get(class_name)?;
        let types = data.cold().singleton_ivars.get(ivar_name)?;
        if types.is_empty() {
            return None;
        }
        Some(Type::from_type_vec(types.clone()))
    }

    pub fn replace_class_variable_type(&mut self, class_name: &str, var_name: &str, ty: Type) {
        self.class_data_mut(class_name)
            .cold_mut()
            .class_variables
            .insert(Sym::new(var_name), vec![ty]);
    }

    pub fn add_class_variable_type(&mut self, class_name: &str, var_name: &str, ty: Type) {
        let types = self
            .class_data_mut(class_name)
            .cold_mut()
            .class_variables
            .entry(Sym::new(var_name))
            .or_default();
        Type::merge_into_vec(types, ty);
    }

    pub fn lookup_class_variable_type(&self, class_name: &str, var_name: &str) -> Option<Type> {
        let mut current = Some(class_name);
        while let Some(name) = current {
            let data = self.class_data.get(name)?;
            if let Some(types) = data.cold().class_variables.get(var_name)
                && !types.is_empty()
            {
                return Some(Type::from_type_vec(types.clone()));
            }
            current = data
                .superclass
                .as_deref()
                .map(|superclass| self.resolve_superclass_ref_borrow(name, superclass));
        }
        None
    }

    pub fn lookup_method_return_type(&self, class_name: &str, method_name: &str) -> Option<Type> {
        self.lookup_method_return_type_with_hint(class_name, method_name, false)
    }

    /// owners valid for singleton dispatch: only universal instance methods that a class object inherits through the Class/Module/Object chain.
    fn is_class_object_instance_owner(owner: &str) -> bool {
        matches!(
            owner,
            "Class" | "Module" | "Object" | "Kernel" | "BasicObject"
        )
    }

    pub fn lookup_method_return_type_with_hint(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<Type> {
        let ty = if let Some(ty) =
            self.lookup_method_return_type_resolved(class_name, method_name, prefer_singleton)
        {
            ty
        } else {
            self.synthesize_dirty_method_through_ancestors(class_name, method_name)
                .map(|(_, method)| method.raw_return_type)?
        };
        Some(self.refine_untyped_synthetic_accessor(class_name, method_name, prefer_singleton, ty))
    }

    fn refine_untyped_synthetic_accessor(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
        ty: Type,
    ) -> Type {
        if prefer_singleton {
            return ty;
        }
        if !matches!(ty, Type::Untyped)
            || !self.resolved_method_is_synthetic_dsl(class_name, method_name)
        {
            return self.column_type_under_untyped_override(class_name, method_name, ty);
        }
        self.schema_column_accessor_type(class_name, method_name)
            .unwrap_or(ty)
    }

    /// A read of a column reader that a source `def` replaces, made in a file without the
    /// `def` (see `analysis::AccessorOverrides`), takes the column type when the `def` returns
    /// `untyped`, as a read in the model's own file does. `resolved` is the `def`'s return as
    /// far as it resolves; a reference left in it prints as `untyped`, and once it resolves
    /// the reads of the `def` run again.
    fn column_type_under_untyped_override(
        &self,
        class_name: &str,
        method_name: &str,
        resolved: Type,
    ) -> Type {
        if !self
            .source_declarations
            .accessor_override_names
            .contains(method_name)
        {
            return resolved;
        }
        let untyped = match &resolved {
            Type::Union(parts) => parts.iter().all(Type::renders_as_untyped),
            _ => resolved.renders_as_untyped(),
        };
        if !untyped || !self.is_column_reader_replaced_by_source_def(class_name, method_name) {
            return resolved;
        }
        self.schema_column_accessor_type(class_name, method_name)
            .unwrap_or(resolved)
    }

    fn is_column_reader_replaced_by_source_def(&self, class_name: &str, method_name: &str) -> bool {
        let Some((owner, false)) =
            self.resolve_first_method_call_owner_ref(class_name, method_name, false)
        else {
            return false;
        };
        let Some(data) = self.class_data.get(owner) else {
            return false;
        };
        self.source_accessor_overrides(owner)
            .is_some_and(|names| names.contains(&Sym::new(method_name)))
            && Self::method_for_lookup_kind(data, method_name, Some(false))
                .is_some_and(|method| method.origin.is_user_source() && method.attr_ivar.is_none())
            && !data
                .cold()
                .replaced_column_accessors
                .iter()
                .any(|replaced| replaced.as_str() == method_name)
    }

    fn resolved_method_is_synthetic_dsl(&self, class_name: &str, method_name: &str) -> bool {
        self.resolve_first_method_call_owner_ref(class_name, method_name, false)
            .and_then(|(owner, is_singleton)| {
                self.class_data.get(owner).and_then(|data| {
                    Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
                })
            })
            // An accessor backed by its own ivar replaces the column value, as `serialize` does.
            .is_some_and(|method| method.origin.is_synthetic_dsl() && method.attr_ivar.is_none())
    }

    fn lookup_method_return_type_resolved(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<Type> {
        if self
            .owner_lookup_cache_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return self.lookup_method_return_type_with_hint_cached(
                class_name,
                method_name,
                prefer_singleton,
            );
        }
        let order = if prefer_singleton {
            [true, false]
        } else {
            [false, true]
        };
        for singleton in order {
            if let Some((owner, is_singleton)) =
                self.resolve_first_method_call_owner_ref(class_name, method_name, singleton)
                && let Some(ty) = self.lookup_method_in_class_kind(owner, method_name, is_singleton)
            {
                // block non-universal instance methods picked up by the instance fallback search, to prevent incorrect singleton application.
                if prefer_singleton && !singleton && !Self::is_class_object_instance_owner(owner) {
                    continue;
                }
                return Some(ty);
            }
        }
        if let Some(ty) = self.lookup_method_return_type_in_subclasses(class_name, method_name) {
            return Some(ty);
        }
        self.lookup_method_return_type_via_including_classes(class_name, method_name)
    }

    /// cached version of return lookup: memoizes the costly owner search, but re-reads the return type on every hit (ownership is immutable after structure freeze).
    fn lookup_method_return_type_with_hint_cached(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<Type> {
        let entry = self.owner_list_entry(class_name, method_name, prefer_singleton);
        self.fetch_owner_list_type(method_name, &entry)
    }

    fn owner_list_entry(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> OwnerListEntry {
        if !self
            .owner_lookup_cache_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return self.compute_owner_list(class_name, method_name, prefer_singleton);
        }
        let key = (
            self.shared_name(class_name),
            self.shared_name(method_name),
            prefer_singleton,
        );
        if let Some(entry) = self.owner_lookup_cache.get(&key) {
            return entry;
        }
        let entry = self.compute_owner_list(class_name, method_name, prefer_singleton);
        self.owner_lookup_cache.insert(key, entry.clone());
        entry
    }

    fn compute_owner_list(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> OwnerListEntry {
        let order = if prefer_singleton {
            [true, false]
        } else {
            [false, true]
        };
        for singleton in order {
            if let Some((owner, is_singleton)) =
                self.resolve_first_method_call_owner_ref(class_name, method_name, singleton)
                && self
                    .lookup_method_in_class_kind(owner, method_name, is_singleton)
                    .is_some()
            {
                // only block non-universal instance methods that came from the instance fallback.
                if prefer_singleton && !singleton && !Self::is_class_object_instance_owner(owner) {
                    continue;
                }
                let owners: Arc<[(Sym, bool)]> =
                    Arc::from(vec![(self.class_key(owner), is_singleton)]);
                return Some((OwnerListKind::Direct, owners));
            }
        }
        if self.tail().subclass_index.is_some() {
            let owners = self.resolve_method_in_subclasses_refs(class_name, method_name, false);
            let resolved: Vec<(Sym, bool)> = owners
                .iter()
                .filter(|&&(owner, is_singleton)| {
                    self.lookup_method_in_class_kind(owner, method_name, is_singleton)
                        .is_some()
                })
                .map(|&(owner, is_singleton)| (self.class_key(owner), is_singleton))
                .collect();
            if !resolved.is_empty() {
                return Some((OwnerListKind::Union, resolved.into()));
            }
        }
        // including-classes fallback (resolves module methods through the classes that include them).
        if self
            .class_data
            .get(class_name)
            .is_some_and(|d| !d.is_module)
        {
            return None;
        }
        let includers = self.includers_of(class_name);
        if includers.is_empty() || self.outside_receiver_answers(class_name, method_name) {
            return None;
        }
        let mut resolved: Vec<(Sym, bool)> = Vec::new();
        for candidate_shared in includers {
            let candidate_name = candidate_shared.as_ref();
            if candidate_name == class_name {
                continue;
            }
            let mut seen = Vec::from([(class_name, false)]);
            if let Some((owner, is_singleton)) = self.resolve_method_call_owners_inner_refs(
                candidate_name,
                method_name,
                false,
                &mut seen,
            ) {
                {
                    if self
                        .lookup_method_in_class_kind(owner, method_name, is_singleton)
                        .is_some()
                    {
                        let owner_key = self.class_key(owner);
                        if !resolved
                            .iter()
                            .any(|&(o, k)| k == is_singleton && o == owner_key)
                        {
                            resolved.push((owner_key, is_singleton));
                        }
                    }
                }
            }
        }
        if resolved.is_empty() {
            None
        } else {
            Some((OwnerListKind::Union, resolved.into()))
        }
    }

    fn fetch_owner_list_type(&self, method_name: &str, entry: &OwnerListEntry) -> Option<Type> {
        let (kind, owners) = entry.as_ref()?;
        match kind {
            OwnerListKind::Direct => {
                let (owner, is_singleton) = owners[0];
                self.lookup_method_in_class_kind_sym(owner, method_name, is_singleton)
            }
            OwnerListKind::Union => {
                let mut types: Vec<Type> = Vec::new();
                for &(owner, is_singleton) in owners.iter() {
                    if let Some(ty) =
                        self.lookup_method_in_class_kind_sym(owner, method_name, is_singleton)
                        && !types.contains(&ty)
                    {
                        types.push(ty);
                    }
                }
                if types.is_empty() {
                    None
                } else {
                    Some(Type::from_type_vec(types))
                }
            }
        }
    }

    /// owned version of `resolve_scoped_class_ref_borrow` (for `&mut self` contexts).
    pub fn resolve_scoped_class_ref(&self, scope_class: &str, raw_name: &str) -> String {
        self.resolve_scoped_class_ref_borrow(scope_class, raw_name)
            .to_string()
    }

    /// resolve a shortened mixin/superclass name to an FQN `class_data` key via the enclosing scope chain.
    fn resolve_scoped_class_ref_borrow<'a>(
        &'a self,
        scope_class: &str,
        raw_name: &'a str,
    ) -> &'a str {
        // Skip on self-match so `class B::A < A` doesn't land on self.
        self.resolve_lexical_class_ref_borrow(scope_class, raw_name, false)
    }

    /// Lexical lookup that may land on `scope_class` itself (a reference written inside it).
    pub(crate) fn resolve_lexical_class_ref(&self, scope_class: &str, raw_name: &str) -> String {
        self.resolve_lexical_class_ref_borrow(scope_class, raw_name, true)
            .trim_scope_prefix()
            .to_string()
    }

    fn resolve_lexical_class_ref_borrow<'a>(
        &'a self,
        scope_class: &str,
        raw_name: &'a str,
        allow_self: bool,
    ) -> &'a str {
        // Ruby constant order (enclosing->top).
        let mut scope: &str = scope_class;
        // One buffer for the whole walk: the first scope is the longest, so no
        // later candidate reallocates. This walk runs on every mixin and
        // superclass edge of every ancestor lookup.
        let mut candidate = String::with_capacity(scope_class.len() + 2 + raw_name.len());
        loop {
            if !scope.is_empty() {
                candidate.clear();
                candidate.push_str(scope);
                candidate.push_str("::");
                candidate.push_str(raw_name);
                if (allow_self || candidate != scope_class)
                    && let Some((k, _)) = self.class_data.get_key_value(candidate.as_str())
                {
                    return k.as_str();
                }
            }
            if scope.is_empty() {
                break;
            }
            match scope.rfind_scope_sep() {
                Some(idx) => scope = &scope[..idx],
                None => scope = "",
            }
        }
        if (allow_self || raw_name != scope_class)
            && let Some((k, _)) = self.class_data.get_key_value(raw_name)
        {
            return k.as_str();
        }
        // Absolute reference (`include ::Foo::Bar`): the leading `::` is not part
        // of the stored key, so retry against the canonical (unprefixed) name.
        if let Some(stripped) = raw_name.strip_prefix("::")
            && (allow_self || stripped != scope_class)
            && let Some((k, _)) = self.class_data.get_key_value(stripped)
        {
            return k.as_str();
        }
        raw_name
    }

    pub fn resolve_superclass_ref(&self, scope_class: &str, raw_name: &str) -> String {
        self.resolve_superclass_ref_borrow(scope_class, raw_name)
            .to_string()
    }

    fn resolve_superclass_ref_borrow<'a>(
        &'a self,
        scope_class: &str,
        raw_name: &'a str,
    ) -> &'a str {
        let is_absolute = self
            .class_data
            .get(scope_class)
            .is_some_and(|data| data.superclass_is_absolute);
        if !is_absolute {
            return self.resolve_scoped_class_ref_borrow(scope_class, raw_name);
        }

        let name = raw_name.trim_scope_prefix();
        self.class_data
            .get_key_value(name)
            .map_or(name, |(key, _)| key.as_str())
    }

    /// self-call fallback within a module: goes through the including class (resolves methods via sibling mixins).
    pub fn lookup_method_return_type_via_including_classes(
        &self,
        module_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        // for a local class (not a module), ancestors are already resolved so skip the fallback.
        if self
            .class_data
            .get(module_name)
            .is_some_and(|d| !d.is_module)
        {
            return None;
        }
        let includers = self.includers_of(module_name);
        if includers.is_empty() || self.outside_receiver_answers(module_name, method_name) {
            return None;
        }
        let mut types: Vec<Type> = Vec::new();
        for candidate_shared in includers {
            let candidate_name = candidate_shared.as_ref();
            if candidate_name == module_name {
                continue;
            }
            // Resolve in the including class's own chain, skipping the
            // module we're currently in so we don't recurse back.
            let mut seen = Vec::from([(module_name, false)]);
            if let Some((owner, is_singleton)) = self.resolve_method_call_owners_inner_refs(
                candidate_name,
                method_name,
                false,
                &mut seen,
            ) && let Some(ty) =
                self.lookup_method_in_class_kind(owner, method_name, is_singleton)
                && !types.contains(&ty)
            {
                types.push(ty);
            }
        }
        if types.is_empty() {
            None
        } else {
            Some(Type::from_type_vec(types))
        }
    }

    /// A self call reaches the subclasses' definitions when the class lacks the method or its own
    /// definition never returns (an abstract `raise NotImplementedError`).
    pub(crate) fn subclass_return_for_self_call(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        if ![false, true]
            .into_iter()
            .all(|singleton| self.self_call_reaches_subclasses(class_name, method_name, singleton))
        {
            return None;
        }
        self.lookup_method_return_type_in_subclasses(class_name, method_name)
    }

    fn self_call_reaches_subclasses(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        let Some((owner, owner_singleton)) =
            self.resolve_method_call_owner_ref(class_name, method_name, is_singleton)
        else {
            return true;
        };
        self.class_data
            .get(owner)
            .and_then(|data| Self::method_for_lookup_kind(data, method_name, Some(owner_singleton)))
            .is_some_and(|method| method.raw_return_type == Type::Bot)
    }

    /// Self calls that ancestor bodies make to `method_name`. Ruby dispatches them on the runtime
    /// class, so on an instance of `class_name` they run its own definition and feed its parameters.
    pub(crate) fn ancestor_self_call_sites(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Vec<&CallSite> {
        let mut sites = Vec::new();
        let mut current = class_name;
        for _ in 0..MAX_RESOLVE_DEPTH {
            let Some(parent) = self.get_superclass(current) else {
                break;
            };
            if parent == current || parent == class_name {
                break;
            }
            if let Some(data) = self.class_data.get(parent)
                && !data.call_sites.is_empty()
            {
                sites.extend(
                    self.method_call_sites(parent, data, method_name, is_singleton)
                        .filter(|site| site.self_call),
                );
            }
            current = parent;
        }
        sites
    }

    /// The call sites recorded on `class_name` for one method.
    fn method_call_sites<'d>(
        &self,
        class_name: &str,
        data: &'d ClassData,
        method_name: &str,
        is_singleton: bool,
    ) -> Box<dyn Iterator<Item = &'d CallSite> + 'd> {
        match self.matching_call_site_indices(class_name, data, method_name, is_singleton) {
            Some(indices) => Box::new(
                indices
                    .into_iter()
                    .map(move |idx| data.call_sites.get(idx as usize)),
            ),
            None => {
                let method_name: SharedName = self.shared_name(method_name);
                Box::new(data.call_sites.iter().filter(move |site| {
                    site.method_name == method_name && site.method_is_singleton == is_singleton
                }))
            }
        }
    }

    /// Whether some self call reaches a subclass definition whose return the parent reads.
    pub(crate) fn has_self_calls_reaching_subclass_returns(&self) -> bool {
        if self.tail().subclass_index.is_none() {
            return false;
        }
        self.class_data.iter().any(|(class_name, data)| {
            if self.subclasses_of(class_name).is_empty() {
                return false;
            }
            let mut checked: FxHashSet<&str> = FxHashSet::default();
            data.call_sites.iter().any(|site| {
                site.self_call
                    && checked.insert(site.method_name.as_ref())
                    && self
                        .subclass_return_for_self_call(class_name, &site.method_name)
                        .is_some()
            })
        })
    }

    pub fn lookup_method_return_type_in_subclasses(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        let _ = self.tail().subclass_index.as_ref()?;
        let owners = self.resolve_method_in_subclasses_refs(class_name, method_name, false);
        if owners.is_empty() {
            return None;
        }
        let mut types: Vec<Type> = Vec::new();
        for &(owner, is_singleton) in &owners {
            if let Some(ty) = self.lookup_method_in_class_kind(owner, method_name, is_singleton) {
                // A return still waiting for the `void` convention is read through its method,
                // so the union sees the decision made once returns resolve.
                let ty = if !is_singleton
                    && Self::global_type_contains_ref(&ty)
                    && self.is_void_candidate(Sym::new(owner), Sym::new(method_name))
                {
                    Type::MethodReturnRef(Sym::new(owner), Sym::new(method_name))
                } else {
                    ty
                };
                if !types.contains(&ty) {
                    types.push(ty);
                }
            }
        }
        if types.is_empty() {
            None
        } else {
            Some(Type::from_type_vec(types))
        }
    }

    pub fn lookup_method_sig(&self, class_name: &str, method_name: &str) -> Option<MethodSig> {
        self.lookup_method_sig_with_hint(class_name, method_name, false)
    }

    pub fn lookup_method_sig_with_hint(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<MethodSig> {
        let order = if prefer_singleton {
            [true, false]
        } else {
            [false, true]
        };
        for singleton in order {
            if let Some((owner, is_singleton)) =
                self.resolve_first_method_call_owner_ref(class_name, method_name, singleton)
                && let Some(sig) =
                    self.lookup_method_sig_in_class_kind(owner, method_name, is_singleton)
            {
                return Some(sig);
            }
        }
        self.lookup_method_sig_in_subclasses(class_name, method_name)
    }

    pub fn lookup_method_definition_location_with_hint(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<(String, SourceLocation)> {
        let order = if prefer_singleton {
            [true, false]
        } else {
            [false, true]
        };
        for singleton in order {
            if let Some((owner, is_singleton)) =
                self.resolve_first_method_call_owner_ref(class_name, method_name, singleton)
                && let Some(location) =
                    self.method_definition_location_in_class_kind(owner, method_name, is_singleton)
            {
                return Some(location);
            }
        }
        None
    }

    pub fn lookup_method_definition_location_for_dispatch(
        &self,
        class_name: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Option<(String, SourceLocation)> {
        let (owner, is_singleton) =
            self.resolve_first_method_call_owner_ref(class_name, method_name, method_is_singleton)?;
        self.method_definition_location_in_class_kind(owner, method_name, is_singleton)
    }

    pub fn lookup_method_definition_location_exact(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<(String, SourceLocation)> {
        self.method_definition_location_in_class_kind(class_name, method_name, is_singleton)
    }

    fn method_definition_location_in_class_kind(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<(String, SourceLocation)> {
        let data = self.class_data.get(class_name)?;
        let method = Self::method_for_lookup_kind(data, method_name, Some(is_singleton))?;
        let file_path = data
            .method_file_paths
            .get(&(method.name, method.is_singleton))
            .map(AsRef::as_ref)
            .or(data.file_path.as_deref())?;
        let loc = method.loc?;
        Some((file_path.to_string(), loc))
    }

    fn lookup_method_sig_in_subclasses(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<MethodSig> {
        let _ = self.tail().subclass_index.as_ref()?;
        let owners = self.resolve_method_in_subclasses_refs(class_name, method_name, false);
        for &(owner, is_singleton) in &owners {
            if let Some(sig) =
                self.lookup_method_sig_in_class_kind(owner, method_name, is_singleton)
            {
                return Some(sig);
            }
        }
        None
    }

    pub fn lookup_method_sig_for_receiver(
        &self,
        receiver_class: &str,
        method_name: &str,
    ) -> Option<MethodSig> {
        self.lookup_method_sig_for_receiver_with_hint(receiver_class, method_name, false)
    }

    pub fn lookup_method_sig_for_receiver_with_hint(
        &self,
        receiver_class: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<MethodSig> {
        let order = if prefer_singleton {
            [true, false]
        } else {
            [false, true]
        };
        for singleton in order {
            if let Some((owner, is_singleton)) =
                self.resolve_first_method_call_owner_ref(receiver_class, method_name, singleton)
                && let Some(data) = self.class_data.get(owner)
                && let Some(method) =
                    Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
            {
                return Some(self.build_method_sig_for_receiver(receiver_class, owner, method));
            }
        }
        if self.tail().subclass_index.is_some() {
            let owners = self.resolve_method_in_subclasses_refs(receiver_class, method_name, false);
            for &(owner, is_singleton) in &owners {
                if let Some(data) = self.class_data.get(owner)
                    && let Some(method) =
                        Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
                {
                    return Some(self.build_method_sig_for_receiver(receiver_class, owner, method));
                }
            }
        }
        // dirty-tracking family methods are synthesized here from the skeleton pattern (this is the final
        // stage, after no real method was found). Instance side only, regardless of `prefer_singleton`.
        if let Some((owner, method)) =
            self.synthesize_dirty_method_through_ancestors(receiver_class, method_name)
        {
            return Some(self.build_method_sig_for_receiver(receiver_class, &owner, &method));
        }
        None
    }

    /// dirty-family synthesis: search the superclass chain for the pattern owner (STI inheritance). Call this after real resolution.
    fn synthesize_dirty_method_through_ancestors(
        &self,
        receiver_class: &str,
        method_name: &str,
    ) -> Option<(String, MethodDef)> {
        // return immediately if no class has a pattern (non-Rails / no schema).
        // limits the per-miss name-matching cost to registries that actually have patterns.
        if !self.has_dirty_patterns {
            return None;
        }
        // cheap pre-filter: return immediately for names that don't match a dirty suffix/prefix.
        // most of the hot path (ordinary method calls) exits here.
        split_dirty_method_name(method_name)?;
        let mut current = Some(receiver_class.to_string());
        let mut depth = 0;
        while let Some(cls) = current {
            if depth >= MAX_RESOLVE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::ResolveDepth);
                break;
            }
            depth += 1;
            let data = self.class_data.get(cls.as_str())?;
            if let Some(pattern) = &data.cold().dirty_method_pattern
                && let Some(method) = pattern.synthesize(method_name)
            {
                return Some((cls, method));
            }
            current = data.superclass.as_ref().map(|sc| {
                self.resolve_superclass_ref_borrow(&cls, sc.as_ref())
                    .to_string()
            });
        }
        None
    }

    /// `include_private` is for implicit-receiver and `self.` calls, which may reach
    /// private methods.
    pub fn method_completion_candidates_for_type(
        &self,
        receiver_type: &Type,
        include_private: bool,
    ) -> Vec<MethodCompletionCandidate> {
        match receiver_type {
            Type::Union(parts) => {
                self.method_completion_candidates_for_union(parts, include_private)
            }
            Type::Intersection(parts) => {
                self.method_completion_candidates_for_intersection(parts, include_private)
            }
            _ => self
                .method_completion_candidates_for_non_union(receiver_type, include_private)
                .unwrap_or_default(),
        }
    }

    fn method_completion_candidates_for_union(
        &self,
        parts: &[Type],
        include_private: bool,
    ) -> Vec<MethodCompletionCandidate> {
        let mut per_part = Vec::new();
        for part in parts {
            let candidates = self.method_completion_candidates_for_non_union(part, include_private);
            let Some(candidates) = candidates else {
                return Vec::new();
            };
            per_part.push(candidates);
        }
        let Some((first, rest)) = per_part.split_first() else {
            return Vec::new();
        };
        let mut common: HashSet<String> = first
            .iter()
            .map(|candidate| candidate.name.clone())
            .collect();
        for candidates in rest {
            let names: HashSet<String> = candidates
                .iter()
                .map(|candidate| candidate.name.clone())
                .collect();
            common.retain(|name| names.contains(name));
        }
        let mut names: Vec<String> = common.into_iter().collect();
        names.sort();
        let mut candidates = Vec::new();
        for name in names {
            let variants: Vec<MethodCompletionCandidate> = per_part
                .iter()
                .filter_map(|candidates| {
                    candidates
                        .iter()
                        .find(|candidate| candidate.name == name)
                        .cloned()
                })
                .collect();
            if variants.len() == per_part.len() {
                candidates.push(Self::merge_union_method_completion_candidate(variants));
            }
        }
        Self::sort_method_completion_candidates(&mut candidates);
        candidates
    }

    fn merge_union_method_completion_candidate(
        variants: Vec<MethodCompletionCandidate>,
    ) -> MethodCompletionCandidate {
        let mut merged = variants
            .first()
            .cloned()
            .expect("union completion variants must not be empty");
        let mut owner_classes: Vec<String> = variants
            .iter()
            .map(|candidate| candidate.owner_class.clone())
            .collect();
        owner_classes.sort();
        owner_classes.dedup();
        if owner_classes.len() > 1 {
            merged.owner_class = owner_classes.join(" | ");
        }
        // A method ranks as close only when it is close for every member.
        merged.ancestor_rank = variants
            .iter()
            .map(|candidate| candidate.ancestor_rank)
            .max()
            .unwrap_or_default();

        merged.sig.return_type = Type::from_type_vec(
            variants
                .iter()
                .map(|candidate| candidate.sig.return_type.clone())
                .collect(),
        );
        if variants
            .iter()
            .all(|candidate| Self::same_completion_param_shape(&merged.sig, &candidate.sig))
        {
            for idx in 0..merged.sig.params.len() {
                merged.sig.params[idx].param_type = Type::from_type_vec(
                    variants
                        .iter()
                        .map(|candidate| candidate.sig.params[idx].param_type.clone())
                        .collect(),
                );
            }
        }
        merged
    }

    fn same_completion_param_shape(left: &MethodSig, right: &MethodSig) -> bool {
        left.params.len() == right.params.len()
            && left
                .params
                .iter()
                .zip(&right.params)
                .all(|(left, right)| left.kind == right.kind)
    }

    fn method_completion_candidates_for_intersection(
        &self,
        parts: &[Type],
        include_private: bool,
    ) -> Vec<MethodCompletionCandidate> {
        let mut candidates = Vec::new();
        let mut seen_methods = HashSet::new();
        for part in parts {
            let Some(part_candidates) =
                self.method_completion_candidates_for_non_union(part, include_private)
            else {
                continue;
            };
            for candidate in part_candidates {
                if seen_methods.insert(candidate.name.clone()) {
                    candidates.push(candidate);
                }
            }
        }
        Self::sort_method_completion_candidates(&mut candidates);
        candidates
    }

    fn method_completion_candidates_for_non_union(
        &self,
        receiver_type: &Type,
        include_private: bool,
    ) -> Option<Vec<MethodCompletionCandidate>> {
        let receiver_class = Self::type_to_class_name(receiver_type)?;
        let method_is_singleton = matches!(receiver_type, Type::Singleton(_));
        let mut candidates = Vec::new();
        let mut seen_owners = Vec::new();
        let mut seen_methods = HashSet::new();
        self.collect_method_completion_candidates(
            &receiver_class,
            &receiver_class,
            method_is_singleton,
            &mut seen_owners,
            &mut seen_methods,
            &mut candidates,
        );
        // Filter after the lookup so a private override still hides a public ancestor method.
        if !include_private {
            candidates.retain(|candidate| {
                !self.is_private_method(
                    &candidate.owner_class,
                    &candidate.name,
                    candidate.is_singleton,
                )
            });
        }
        // Candidates arrive in method lookup order, so an owner's first appearance is its rank.
        let mut owner_ranks: HashMap<String, usize> = HashMap::new();
        for candidate in &mut candidates {
            let next_rank = owner_ranks.len();
            candidate.ancestor_rank = *owner_ranks
                .entry(candidate.owner_class.clone())
                .or_insert(next_rank);
        }
        Self::sort_method_completion_candidates(&mut candidates);
        Some(candidates)
    }

    /// Closer owners first; within an owner, named methods before operators like `!=` or `[]`.
    fn sort_method_completion_candidates(candidates: &mut [MethodCompletionCandidate]) {
        fn is_operator(name: &str) -> bool {
            !name
                .bytes()
                .next()
                .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        }
        candidates.sort_by(|a, b| {
            (a.ancestor_rank, is_operator(&a.name), &a.name).cmp(&(
                b.ancestor_rank,
                is_operator(&b.name),
                &b.name,
            ))
        });
    }

    fn collect_method_completion_candidates<'a>(
        &'a self,
        receiver_class: &'a str,
        owner_class: &'a str,
        method_is_singleton: bool,
        seen_owners: &mut Vec<(&'a str, bool)>,
        seen_methods: &mut HashSet<String>,
        candidates: &mut Vec<MethodCompletionCandidate>,
    ) {
        if seen_owners.contains(&(owner_class, method_is_singleton)) {
            return;
        }
        seen_owners.push((owner_class, method_is_singleton));

        let Some(data) = self.class_data.get(owner_class) else {
            return;
        };

        if !method_is_singleton {
            for mixin in data.mixins.iter().rev() {
                if mixin.kind != MixinKind::Prepend {
                    continue;
                }
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(owner_class, mixin.module_name.as_ref());
                self.collect_method_completion_candidates(
                    receiver_class,
                    mixin_ref,
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }
        }

        for (method_name, is_singleton) in &data.cold().undefined_methods {
            if *is_singleton == method_is_singleton {
                seen_methods.insert(method_name.to_string());
            }
        }

        self.push_method_completion_candidates_from_owner(
            receiver_class,
            owner_class,
            data,
            method_is_singleton,
            seen_methods,
            candidates,
        );

        if method_is_singleton {
            for mixin in data.mixins.iter().rev() {
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(owner_class, mixin.module_name.as_ref());
                if mixin.kind == MixinKind::Extend {
                    self.collect_method_completion_candidates(
                        receiver_class,
                        mixin_ref,
                        false,
                        seen_owners,
                        seen_methods,
                        candidates,
                    );
                } else {
                    // a Concern's `class_methods do` block lands on the module's singleton.
                    if self.is_concern_module(mixin_ref) {
                        self.collect_method_completion_candidates(
                            receiver_class,
                            mixin_ref,
                            true,
                            seen_owners,
                            seen_methods,
                            candidates,
                        );
                    }
                    // treat `M::ClassMethods` instance methods as includer class-method candidates (independent of Concern).
                    if let Some(class_methods) = self.concern_class_methods_owner(mixin_ref) {
                        self.collect_method_completion_candidates(
                            receiver_class,
                            class_methods,
                            false,
                            seen_owners,
                            seen_methods,
                            candidates,
                        );
                    }
                }
            }
            if let Some(superclass) = &data.superclass {
                let super_ref =
                    self.resolve_superclass_ref_borrow(owner_class, superclass.as_ref());
                self.collect_method_completion_candidates(
                    receiver_class,
                    super_ref,
                    true,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }
            // Shared ancestors come once, after the whole chain, so they never
            // shadow a closer owner or rank before it. A module object is not a Class.
            let fallbacks: &[&str] = if owner_class != receiver_class {
                &[]
            } else if data.is_module {
                &["Module", "Object"]
            } else {
                &["Class", "Module", "Object"]
            };
            for &fallback in fallbacks {
                if owner_class == fallback {
                    continue;
                }
                self.collect_method_completion_candidates(
                    receiver_class,
                    fallback,
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }
        } else {
            for mixin in data.mixins.iter().rev() {
                if mixin.kind != MixinKind::Include {
                    continue;
                }
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(owner_class, mixin.module_name.as_ref());
                self.collect_method_completion_candidates(
                    receiver_class,
                    mixin_ref,
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }

            if let Some(superclass) = &data.superclass {
                let super_ref =
                    self.resolve_superclass_ref_borrow(owner_class, superclass.as_ref());
                self.collect_method_completion_candidates(
                    receiver_class,
                    super_ref,
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }

            for ancestor in &data.cold().required_ancestors {
                self.collect_method_completion_candidates(
                    receiver_class,
                    ancestor.as_ref(),
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }

            if owner_class != receiver_class {
                return;
            }
            if owner_class != "Object" {
                self.collect_method_completion_candidates(
                    receiver_class,
                    "Object",
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }

            for fallback in ["Kernel", "Comparable", "BasicObject"] {
                self.collect_method_completion_candidates(
                    receiver_class,
                    fallback,
                    false,
                    seen_owners,
                    seen_methods,
                    candidates,
                );
            }
        }
    }

    fn push_method_completion_candidates_from_owner(
        &self,
        receiver_class: &str,
        owner_class: &str,
        data: &ClassData,
        method_is_singleton: bool,
        seen_methods: &mut HashSet<String>,
        candidates: &mut Vec<MethodCompletionCandidate>,
    ) {
        let mut method_names: Vec<&str> = data
            .method_index
            .iter()
            .filter_map(|(name, slots)| slots.has(method_is_singleton).then_some(name.as_str()))
            .collect();
        method_names.sort_unstable();

        for method_name in method_names {
            if !seen_methods.insert(method_name.to_string()) {
                continue;
            }
            let Some(method) =
                Self::method_for_lookup_kind(data, method_name, Some(method_is_singleton))
            else {
                continue;
            };
            candidates.push(MethodCompletionCandidate {
                name: method.name.to_string(),
                owner_class: owner_class.to_string(),
                is_singleton: method.is_singleton,
                sig: self.build_method_sig_for_receiver(receiver_class, owner_class, method),
                ancestor_rank: 0,
            });
        }
    }

    pub fn lookup_method_sig_exact(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<MethodSig> {
        self.lookup_method_sig_in_class_kind(class_name, method_name, is_singleton)
    }

    pub fn lookup_method_sig_for_dispatch(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<MethodSig> {
        let (owner, owner_is_singleton) =
            self.resolve_first_method_call_owner_ref(class_name, method_name, is_singleton)?;
        self.lookup_method_sig_in_class_kind(owner, method_name, owner_is_singleton)
    }

    pub fn lookup_method_def_for_dispatch(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<&MethodDef> {
        let (owner, owner_is_singleton) =
            self.resolve_first_method_call_owner_ref(class_name, method_name, is_singleton)?;
        self.lookup_method_def(owner, method_name, owner_is_singleton)
    }

    pub fn has_method_named(&self, class_name: &str, method_name: &str) -> bool {
        self.class_data
            .get(class_name)
            .is_some_and(|data| data.method_index.contains_key(method_name))
    }

    pub fn has_method_variant(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        self.class_data
            .get(class_name)
            .and_then(|data| data.method_index.get(method_name))
            .is_some_and(|slots| slots.has(is_singleton))
    }

    pub fn has_any_method_variant(&self, class_name: &str, method_name: &str) -> bool {
        self.class_data
            .get(class_name)
            .and_then(|data| data.method_index.get(method_name))
            .is_some_and(|slots| slots.instance.is_some() || slots.singleton.is_some())
    }

    /// interned `class_data` key for `class_name`, taken from the map itself so a
    /// name already registered as a class costs no interner lock.
    #[inline]
    fn class_key(&self, class_name: &str) -> Sym {
        self.class_data
            .get_key_value(class_name)
            .map(|(key, _)| *key)
            .unwrap_or_else(|| Sym::new(class_name))
    }

    fn lookup_method_in_class_kind(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        let data = self.class_data.get(class_name)?;
        let result = Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
            .map(|m| m.raw_return_type.clone());
        if result.is_some() {
            note_return_type_read(class_name, method_name);
        }
        result
    }

    /// `Sym`-keyed twin of `lookup_method_in_class_kind`: probes `class_data` by
    /// pointer instead of by string content.
    fn lookup_method_in_class_kind_sym(
        &self,
        class_name: Sym,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        let data = self.class_data.get(&class_name)?;
        let result = Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
            .map(|m| m.raw_return_type.clone());
        if result.is_some() {
            note_return_type_read(class_name, method_name);
        }
        result
    }

    pub fn lookup_method_return_type_direct(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        let data = self.class_data.get(class_name)?;
        let result = Self::method_for_lookup_kind(data, method_name, None)
            .map(|m| m.raw_return_type.clone());
        if result.is_some() {
            note_return_type_read(class_name, method_name);
        }
        result
    }

    /// `Sym`-keyed twin of `lookup_method_return_type_direct`.
    fn lookup_method_return_type_direct_sym(
        &self,
        class_name: Sym,
        method_name: Sym,
    ) -> Option<Type> {
        let data = self.class_data.get(&class_name)?;
        let result = Self::method_for_lookup_kind(data, method_name.as_str(), None)
            .map(|m| m.raw_return_type.clone());
        if result.is_some() {
            note_return_type_read(class_name, method_name);
        }
        result
    }

    pub fn resolve_instance_method_call_owners(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Vec<String> {
        self.resolve_method_call_owner_ref(class_name, method_name, false)
            .into_iter()
            .map(|(owner, _)| owner.to_string())
            .collect()
    }

    pub fn resolve_method_call_owners(
        &self,
        class_name: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Vec<(String, bool)> {
        self.resolve_method_call_owner_ref(class_name, method_name, method_is_singleton)
            .into_iter()
            .map(|(owner, is_singleton)| (owner.to_string(), is_singleton))
            .collect()
    }

    /// Instances of the class have no such method, and only the class object answers it
    /// through an instance method of `Class` or `Module` (`Module#name`). A module is never
    /// such a class: its instance methods may run on a class object that extends it.
    pub(crate) fn method_only_on_class_object(&self, class_name: &str, method_name: &str) -> bool {
        self.class_data
            .get(class_name)
            .is_some_and(|data| !data.is_module)
            && self
                .resolve_method_call_owner_ref(class_name, method_name, false)
                .is_none()
            && matches!(
                self.resolve_method_call_owner_ref(class_name, method_name, true),
                Some(("Class" | "Module", false))
            )
    }

    pub(crate) fn method_call_has_user_source_definition(
        &self,
        class_name: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> bool {
        self.first_method_call_owner_cached(class_name, method_name, method_is_singleton)
            .and_then(|(owner, is_singleton)| {
                self.lookup_method_def(&owner, method_name, is_singleton)
            })
            .is_some_and(|method| !method.origin.is_rbs_file_source())
    }

    fn resolve_method_call_owner_ref<'a>(
        &'a self,
        class_name: &'a str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Option<(&'a str, bool)> {
        let key = (
            Sym::new(class_name),
            Sym::new(method_name),
            method_is_singleton,
        );
        if let Ok(memo) = self.owner_walk_memo.read()
            && let Some(entry) = memo.get(&key)
        {
            return entry.map(|(owner, singleton)| (owner.as_str(), singleton));
        }
        // Sized for a typical ancestor chain so the walk doesn't regrow.
        let mut seen = Vec::with_capacity(16);
        let owner = self.resolve_method_call_owners_inner_refs(
            class_name,
            method_name,
            method_is_singleton,
            &mut seen,
        );
        if let Ok(mut memo) = self.owner_walk_memo.write() {
            memo.insert(
                key,
                owner.map(|(owner, singleton)| (Sym::new(owner), singleton)),
            );
        }
        owner
    }

    fn invalidate_owner_walks(&mut self) {
        if let Ok(memo) = self.owner_walk_memo.get_mut() {
            memo.clear();
        }
    }

    /// first-owner lookup memo (walks the ancestor chain directly when the cache is disabled).
    pub(crate) fn first_method_call_owner_cached(
        &self,
        class_name: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Option<(SharedName, bool)> {
        if !self
            .owner_lookup_cache_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return self
                .resolve_first_method_call_owner_ref(class_name, method_name, method_is_singleton)
                .map(|(owner, singleton)| (self.shared_name(owner), singleton));
        }
        let key = (
            self.shared_name(class_name),
            self.shared_name(method_name),
            method_is_singleton,
        );
        let shard = self.first_owner_cache.shard(&key);
        if let Ok(guard) = shard.read()
            && let Some(entry) = guard.get(&key)
        {
            return entry.clone();
        }
        let computed = self
            .resolve_first_method_call_owner_ref(class_name, method_name, method_is_singleton)
            .map(|(owner, singleton)| (self.shared_name(owner), singleton));
        if let Ok(mut guard) = shard.write() {
            guard.insert(key, computed.clone());
        }
        computed
    }

    fn resolve_first_method_call_owner_ref<'a>(
        &'a self,
        class_name: &'a str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Option<(&'a str, bool)> {
        self.resolve_method_call_owner_ref(class_name, method_name, method_is_singleton)
    }

    pub fn build_subclass_index(&mut self) {
        self.apply_mixin_hook_mixins();
        let mut subclass_index: FxHashMap<SharedName, Vec<SharedName>> = FxHashMap::default();
        let mut includer_index: FxHashMap<SharedName, Vec<SharedName>> = FxHashMap::default();
        // pre-resolve shortened mixin names to FQN (turns includer lookup into an O(1) hash hit).
        for (class_name, data) in &self.class_data {
            if let Some(ref superclass) = data.superclass {
                let superclass =
                    self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
                subclass_index
                    .entry(self.shared_name(superclass))
                    .or_default()
                    .push(self.shared_name(class_name));
            }
            for mixin in &data.mixins {
                // resolve a shortened mixin name to an FQN in the including scope and cache it.
                let resolved =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                let key = self.shared_name(resolved);
                includer_index
                    .entry(key)
                    .or_default()
                    .push(self.shared_name(class_name));
            }
        }
        let tail = self.tail_mut();
        tail.subclass_index = Some(subclass_index);
        tail.module_includer_index = Some(includer_index);
    }

    /// Rebuilds the subclass and includer indexes when a class loaded since the last build
    /// dropped them.
    pub fn ensure_subclass_index(&mut self) {
        if self.tail().module_includer_index.is_none() {
            self.build_subclass_index();
        }
    }

    fn subclasses_of(&self, class_name: &str) -> &[SharedName] {
        self.tail()
            .subclass_index
            .as_ref()
            .and_then(|idx| idx.get(class_name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Next definitions after `owner` in Ruby's ancestor order. A module owner has one chain per
    /// class of this analysis pass that mixes it in, because `super` depends on the receiver.
    pub(crate) fn super_method_targets(
        &self,
        owner: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Vec<(String, bool)> {
        let mut targets = Vec::new();
        let mut add_root = |class_name: &str, root_is_singleton: bool| {
            let mut chain = Vec::with_capacity(16);
            self.collect_ancestor_chain(class_name, root_is_singleton, &mut chain);
            let Some(position) = chain
                .iter()
                .position(|&(name, singleton)| name == owner && singleton == is_singleton)
            else {
                return;
            };
            let next = chain[position + 1..].iter().find(|&&(name, singleton)| {
                self.class_data.get(name).is_some_and(|data| {
                    Self::method_for_lookup_kind(data, method_name, Some(singleton)).is_some()
                })
            });
            if let Some(&(name, singleton)) = next
                && !targets.iter().any(|(target, target_singleton)| {
                    target == name && *target_singleton == singleton
                })
            {
                targets.push((name.to_string(), singleton));
            }
        };
        add_root(owner, is_singleton);
        if !is_singleton
            && self
                .class_data
                .get(owner)
                .is_some_and(|data| data.is_module)
        {
            for class_name in &self.file_contribution_names {
                add_root(class_name, false);
                add_root(class_name, true);
            }
        }
        targets.sort();
        targets
    }

    /// Call sites on classes of this analysis pass that dispatch to `method_name` through `module`.
    pub(crate) fn module_call_sites_from_includers(
        &self,
        module: &str,
        method_name: &str,
    ) -> Vec<CallSite> {
        if !self
            .class_data
            .get(module)
            .is_some_and(|data| data.is_module)
        {
            return Vec::new();
        }
        let mut sites = Vec::new();
        for class_name in &self.file_contribution_names {
            let Some(data) = self.class_data.get(class_name.as_str()) else {
                continue;
            };
            if data.call_sites.is_empty() || class_name == module {
                continue;
            }
            let mut chain = Vec::with_capacity(16);
            self.collect_ancestor_chain(class_name, false, &mut chain);
            self.collect_ancestor_chain(class_name, true, &mut chain);
            if !chain.iter().any(|&(name, _)| name == module) {
                continue;
            }
            sites.extend(
                data.call_sites
                    .iter()
                    .filter(|site| site.method_name.as_ref() == method_name)
                    .cloned(),
            );
        }
        sites
    }

    fn collect_ancestor_chain<'a>(
        &'a self,
        class_name: &'a str,
        is_singleton: bool,
        chain: &mut Vec<(&'a str, bool)>,
    ) {
        if chain.contains(&(class_name, is_singleton)) {
            return;
        }
        let Some((class_name, data)) = self.class_data.get_key_value(class_name) else {
            return;
        };
        let class_name = class_name.as_str();
        if is_singleton {
            chain.push((class_name, true));
            for mixin in data.mixins.iter().rev() {
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if mixin.kind == MixinKind::Extend {
                    self.collect_ancestor_chain(mixin_ref, false, chain);
                } else {
                    if self.is_concern_module(mixin_ref) {
                        self.collect_ancestor_chain(mixin_ref, true, chain);
                    }
                    if let Some(class_methods) = self.concern_class_methods_owner(mixin_ref) {
                        self.collect_ancestor_chain(class_methods, false, chain);
                    }
                }
            }
        } else {
            for mixin in data.mixins.iter().rev() {
                if mixin.kind == MixinKind::Prepend {
                    let mixin_ref = self
                        .resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                    self.collect_ancestor_chain(mixin_ref, false, chain);
                }
            }
            chain.push((class_name, false));
            for mixin in data.mixins.iter().rev() {
                if mixin.kind == MixinKind::Include {
                    let mixin_ref = self
                        .resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                    self.collect_ancestor_chain(mixin_ref, false, chain);
                }
            }
        }
        if let Some(superclass) = &data.superclass {
            let super_ref = self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
            self.collect_ancestor_chain(super_ref, is_singleton, chain);
        }
    }

    pub(crate) fn includers_of(&self, module_name: &str) -> &[SharedName] {
        self.tail()
            .module_includer_index
            .as_ref()
            .and_then(|idx| idx.get(module_name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn resolve_method_in_subclasses_refs<'a>(
        &'a self,
        class_name: &'a str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Vec<(&'a str, bool)> {
        let mut result = Vec::new();
        let mut queue: Vec<&str> = self
            .subclasses_of(class_name)
            .iter()
            .map(|name| name.as_ref())
            .collect();
        // membership only, so the set walks the same classes in the same order the
        // linear `Vec` scan did, without being quadratic on wide hierarchies.
        let mut visited: FxHashSet<&str> = FxHashSet::default();
        visited.insert(class_name);
        while let Some(sub) = queue.pop() {
            if !visited.insert(sub) {
                continue;
            }
            if let Some(data) = self.class_data.get(sub) {
                if Self::method_for_lookup_kind(data, method_name, Some(method_is_singleton))
                    .is_some()
                {
                    result.push((sub, method_is_singleton));
                } else {
                    for child in self.subclasses_of(sub) {
                        queue.push(child.as_ref());
                    }
                }
            }
        }
        result
    }

    pub fn lookup_ivar_type(&self, class_name: &str, ivar_name: &str) -> Option<Type> {
        let data = self.class_data.get(class_name)?;
        let types = data.ivars.get(ivar_name)?;
        if types.is_empty() {
            return None;
        }
        Some(Type::from_type_vec(types.clone()))
    }

    /// ivar lookup also walks the superclass chain (a child may reference an ivar set by the parent's `initialize`). Has a depth guard.
    pub fn lookup_ivar_type_through_ancestors(
        &self,
        class_name: &str,
        ivar_name: &str,
    ) -> Option<Type> {
        let mut current: Option<&str> = Some(class_name);
        let mut depth = 0;
        while let Some(cls) = current {
            if depth >= MAX_RESOLVE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::ResolveDepth);
                break;
            }
            depth += 1;
            if let Some(ty) = self.lookup_ivar_type(cls, ivar_name) {
                return Some(ty);
            }
            current = self
                .class_data
                .get(cls)
                .and_then(|data| data.superclass.as_deref())
                .map(|superclass| self.resolve_superclass_ref_borrow(cls, superclass));
        }
        None
    }

    /// The type a method of `class_name` reads from `@ivar`: the receiver may be a subclass,
    /// so the writes of subclass methods join the inherited value.
    pub(crate) fn lookup_ivar_type_for_reader(
        &self,
        class_name: &str,
        ivar_name: &str,
    ) -> Option<Type> {
        let inherited = self.lookup_ivar_type_through_ancestors(class_name, ivar_name);
        self.join_subclass_ivar_writes(class_name, ivar_name, inherited)
    }

    pub(crate) fn join_subclass_ivar_writes(
        &self,
        class_name: &str,
        ivar_name: &str,
        inherited: Option<Type>,
    ) -> Option<Type> {
        let Some(index) = &self.tail().subclass_index else {
            return inherited;
        };
        let mut parts: Vec<Type> = Vec::new();
        let mut pending: Vec<&SharedName> = index
            .get(class_name.trim_scope_prefix())
            .map(|subclasses| subclasses.iter().collect())
            .unwrap_or_default();
        let mut visited = FxHashSet::default();
        while let Some(candidate) = pending.pop() {
            if !visited.insert(candidate.as_ref()) {
                continue;
            }
            if let Some(ty) = self.lookup_ivar_type(candidate, ivar_name) {
                parts.push(ty);
            }
            if let Some(subclasses) = index.get(candidate.as_ref()) {
                pending.extend(subclasses);
            }
        }
        // Only known values join; an unresolved subclass write keeps the inherited value.
        parts.retain(Self::is_concrete_for_global_resolve);
        match inherited {
            Some(ty) if !parts.is_empty() && Self::is_concrete_for_global_resolve(&ty) => {
                parts.insert(0, ty);
                Some(Type::from_type_vec(parts))
            }
            other => other,
        }
    }

    /// untyped ivar: uses the call-site type of the same-named `initialize` param.
    pub(crate) fn infer_attr_type_from_initialize(
        &self,
        class_name: &str,
        ivar_name: &str,
    ) -> Option<Type> {
        let _visit_guard = AttrInitVisitGuard::enter(class_name, ivar_name)?;
        let param_name = ivar_name.strip_prefix('@')?;
        let data = self.class_data.get(class_name)?;

        let init_method = data
            .methods
            .iter()
            .find(|m| m.name == "initialize" && !m.is_singleton);

        if let Some(init_method) = init_method {
            let param_index = init_method
                .param_infos
                .iter()
                .position(|pi| pi.name == param_name);

            let data_positional_index = match (data.cold().data_constructor.as_ref(), param_index) {
                (Some(DataConstructor::Known(members)), Some(index))
                    if members
                        .get(index)
                        .is_some_and(|member| member == param_name)
                        && init_method
                            .param_infos
                            .get(index)
                            .is_some_and(|param| param.kind == ParamKind::KeywordRequired) =>
                {
                    Some(index)
                }
                _ => None,
            };

            let positional_count = Self::positional_param_count(&init_method.param_infos);

            if let Some(param_index) = param_index {
                if let Some(annotated_type) =
                    self.get_annotated_param_type(class_name, "initialize", false, param_index)
                {
                    let resolved = self.resolve_deferred_refs(class_name, &annotated_type);
                    if Self::is_concrete_for_global_resolve(&resolved) {
                        return Some(resolved);
                    }
                }

                let mut types: Vec<Type> = Vec::new();
                for call_site in &data.call_sites {
                    if call_site.method_name.as_ref() == "initialize"
                        && !call_site.method_is_singleton
                        && param_index < positional_count
                        && param_index < call_site.arg_types.len()
                    {
                        let mut visiting = FxHashSet::from_iter([(
                            class_name.to_string(),
                            "initialize".to_string(),
                            false,
                        )]);
                        let ty = self.resolve_call_site_type_from_caller_context(
                            call_site,
                            &call_site.arg_types[param_index],
                            &mut visiting,
                        );
                        if ty != Type::Untyped && !types.contains(&ty) {
                            types.push(ty);
                        }
                    }
                }

                if types.is_empty() {
                    for call_site in &data.call_sites {
                        if call_site.method_name.as_ref() == "initialize"
                            && !call_site.method_is_singleton
                            && let Some(ty) =
                                call_site.keyword_arg_types.get(param_name).or_else(|| {
                                    if call_site.keyword_arg_types.is_empty() {
                                        data_positional_index
                                            .and_then(|index| call_site.arg_types.get(index))
                                    } else {
                                        None
                                    }
                                })
                        {
                            let mut visiting = FxHashSet::from_iter([(
                                class_name.to_string(),
                                "initialize".to_string(),
                                false,
                            )]);
                            let ty = self.resolve_call_site_type_from_caller_context(
                                call_site,
                                ty,
                                &mut visiting,
                            );
                            if ty != Type::Untyped && !types.contains(&ty) {
                                types.push(ty);
                            }
                        }
                    }
                }

                if !types.is_empty() {
                    let widened = types.into_iter().map(Type::widen_arg_for_param).collect();
                    return Some(Type::from_type_vec(widened));
                }

                if let Some(param_info) = init_method.param_infos.get(param_index)
                    && matches!(
                        param_info.kind,
                        ParamKind::Optional | ParamKind::KeywordOptional
                    )
                    && let Some(default_type) = param_info.default_type.as_ref()
                {
                    let resolved_default = self.resolve_deferred_refs(class_name, default_type);
                    // A caller may pass another value, so the default widens as an argument does.
                    if resolved_default != Type::Untyped {
                        return Some(resolved_default.widen_arg_for_param());
                    }
                }
            }
        }

        None
    }

    fn resolve_initialize_param_passthrough_type(
        &self,
        class_name: &str,
        param_name: &str,
    ) -> Option<Type> {
        let data = self.class_data.get(class_name)?;
        let targets = data.cold().initialize_param_passthroughs.get(param_name)?;
        let mut types = Vec::new();
        for target in targets {
            if let Some(ty) = self.resolve_passthrough_target_type(class_name, target)
                && Self::is_concrete_for_global_resolve(&ty)
            {
                Type::merge_into_vec(&mut types, ty);
            }
        }
        (!types.is_empty()).then(|| Type::from_type_vec(types))
    }

    fn resolve_passthrough_target_type(&self, class_name: &str, target: &str) -> Option<Type> {
        if target.starts_with('@') {
            let direct = self.lookup_ivar_type(class_name, target);
            return match direct {
                Some(ref ty) if Self::is_concrete_for_global_resolve(ty) => Some(ty.clone()),
                _ => self.infer_attr_type_from_initialize(class_name, target),
            };
        }

        if let Some(sig) = self.lookup_method_sig(class_name, target)
            && Self::is_concrete_for_global_resolve(&sig.return_type)
        {
            return Some(sig.return_type);
        }

        let setter_name = format!("{target}=");
        if let Some(sig) = self.lookup_method_sig(class_name, &setter_name) {
            if let Some(param) = sig.params.first()
                && Self::is_concrete_for_global_resolve(&param.param_type)
            {
                return Some(param.param_type.clone());
            }
            if Self::is_concrete_for_global_resolve(&sig.return_type) {
                return Some(sig.return_type);
            }
        }

        self.infer_attr_type_from_initialize(class_name, &format!("@{target}"))
    }

    pub fn update_method_return_type_variant(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        return_type: Type,
    ) {
        if let Some(data) = self.class_data.get_mut(class_name)
            && let Some(method_idx) = data
                .method_index
                .get(method_name)
                .and_then(|slots| slots.get(is_singleton))
            && let Some(method) = data.methods.get_mut(method_idx)
        {
            Arc::make_mut(method).raw_return_type = return_type;
        }
    }

    pub fn update_instance_method_return_type(
        &mut self,
        class_name: &str,
        method_name: &str,
        return_type: Type,
    ) {
        self.update_method_return_type_variant(class_name, method_name, false, return_type);
    }

    pub fn update_method_params(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        param_infos: Vec<ParamInfo>,
    ) {
        if let Some(data) = self.class_data.get_mut(class_name)
            && let Some(method) = data
                .methods
                .iter_mut()
                .find(|m| m.name == method_name && m.is_singleton == is_singleton)
        {
            let method = Arc::make_mut(method);
            method.param_infos = param_infos;
        }
    }

    pub fn update_method_param_default_type(
        &mut self,
        class_name: &str,
        method_name: &str,
        param_index: usize,
        default_type: Type,
    ) {
        if let Some(data) = self.class_data.get_mut(class_name)
            && let Some(method_idx) = data
                .method_index
                .get(method_name)
                .and_then(|slots| slots.instance.or(slots.singleton))
            && let Some(method) = data.methods.get_mut(method_idx)
            && let Some(param) = Arc::make_mut(method).param_infos.get_mut(param_index)
        {
            param.default_type = Some(default_type);
        }
    }

    pub fn update_method_param_default_type_variant(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        param_index: usize,
        default_type: Type,
    ) {
        if let Some(data) = self.class_data.get_mut(class_name)
            && let Some(method_idx) = data
                .method_index
                .get(method_name)
                .and_then(|slots| slots.get(is_singleton))
            && let Some(method) = data.methods.get_mut(method_idx)
            && let Some(param) = Arc::make_mut(method).param_infos.get_mut(param_index)
        {
            param.default_type = Some(default_type);
        }
    }

    /// runs once per method after merge: replaces param markers from its own call sites (cross-file type recovery, shared by CLI/LSP).
    pub(crate) fn resolve_method_param_refs_from_call_sites(&mut self) {
        let class_names = self.user_defined_class_names_unsorted();
        self.resolve_method_param_refs_from_call_sites_for_classes(&class_names);
    }

    /// Parameter types merged over the call sites of a method. A position with an untyped
    /// argument is untyped as a whole: a partly untyped union would narrow wrongly later.
    fn merged_call_site_param_types(
        &self,
        method: &MethodDef,
        sites: &[&CallSite],
    ) -> (Vec<Type>, HashMap<String, Type>) {
        let positional_count = Self::positional_param_count(&method.param_infos);
        let mut param_types: Vec<Vec<Type>> = vec![Vec::new(); positional_count];
        for site in sites {
            let forwarded = self.call_site_with_forwarded_args(site);
            self.merge_call_site_positional_types(
                &mut param_types,
                forwarded.as_ref().unwrap_or(site),
                &method.param_infos,
            );
        }
        let finalize = |ty: Type| -> Type {
            let unknown_member = match &ty {
                Type::Untyped => true,
                Type::Union(parts) => parts.contains(&Type::Untyped),
                _ => false,
            };
            if unknown_member { Type::Untyped } else { ty }
        };
        let resolved_params: Vec<Type> = param_types
            .into_iter()
            .map(|types| {
                if types.is_empty() {
                    Type::Untyped
                } else {
                    finalize(Self::erase_forwarded_markers(
                        Type::from_type_vec(types).widen_arg_for_param(),
                    ))
                }
            })
            .collect();
        let mut keyword_merged: FxHashMap<String, Vec<Type>> = FxHashMap::default();
        for site in sites {
            for (name, ty) in &site.keyword_arg_types {
                keyword_merged
                    .entry(name.as_ref().to_string())
                    .or_default()
                    .push(self.keyword_argument_evidence(ty).into_owned());
            }
        }
        let keyword_types: HashMap<String, Type> = keyword_merged
            .into_iter()
            .map(|(name, types)| {
                (
                    name,
                    finalize(Type::from_type_vec(types).widen_arg_for_param()),
                )
            })
            .collect();
        (resolved_params, keyword_types)
    }

    fn resolve_method_param_refs_from_call_sites_for_classes(&mut self, class_names: &[Sym]) {
        for class_name in class_names {
            let _caller_ctx_memo_scope = CallerCtxMemoScope::enter();
            // Read-only until this class's updates apply: nested resolutions of the same
            // (class, type) share one result instead of branching per caller hop.
            let _hop_memo = DeferredHopMemoScope::enter();
            let Some(data) = self.class_data.get(class_name) else {
                continue;
            };
            let has_candidate = data.methods.iter().any(|method| {
                !method.origin.is_synthetic_dsl()
                    && Self::type_contains_param_ref_static(&method.raw_return_type)
            });
            if !has_candidate {
                continue;
            }
            let mut grouped: FxHashMap<(&str, bool), Vec<&CallSite>> = FxHashMap::default();
            for site in &data.call_sites {
                grouped
                    .entry((site.method_name.as_ref(), site.method_is_singleton))
                    .or_default()
                    .push(site);
            }
            let updates: Vec<(Sym, bool, Type)> = data
                .methods
                .iter()
                .filter_map(|method| {
                    if method.origin.is_synthetic_dsl()
                        || !Self::type_contains_param_ref_static(&method.raw_return_type)
                    {
                        return None;
                    }
                    let mut sites: Vec<&CallSite> = grouped
                        .get(&(method.name.as_str(), method.is_singleton))
                        .cloned()
                        .unwrap_or_default();
                    sites.extend(self.ancestor_self_call_sites(
                        class_name,
                        method.name.as_str(),
                        method.is_singleton,
                    ));
                    if sites.is_empty() {
                        return None;
                    }
                    let (resolved_params, keyword_types) =
                        self.merged_call_site_param_types(method, &sites);
                    let resolved = Self::substitute_param_refs_static_with_keywords(
                        &method.raw_return_type,
                        &resolved_params,
                        &keyword_types,
                    );
                    (resolved != method.raw_return_type).then_some((
                        method.name,
                        method.is_singleton,
                        resolved,
                    ))
                })
                .collect();
            for (method_name, is_singleton, resolved) in updates {
                if let Some(method) = self.lookup_method_def(class_name, &method_name, is_singleton)
                {
                    let raw = method.raw_return_type.clone();
                    self.param_dependent_returns
                        .entry((*class_name, method_name, is_singleton))
                        .or_insert(raw);
                }
                self.update_method_return_type_variant(
                    class_name,
                    &method_name,
                    is_singleton,
                    resolved,
                );
            }
        }
    }

    /// Stdlib class declarations lose the receiver's type arguments here (`Array[Elem]#sort` reads as `Array[untyped]`).
    fn keep_receiver_type_arguments(resolved: Type, receiver: &Type, method_name: &str) -> Type {
        if Self::type_contains_untyped_member(&resolved)
            && let Some(known) =
                stdlib_returns::stdlib_receiver_method_return(receiver, method_name)
        {
            return known;
        }
        resolved
    }

    /// A deferred receiver call keeps no arguments, so RBS overloads only give a return they agree on.
    fn lookup_argless_receiver_return(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<Type> {
        if self.argless_overloads_disagree(class_name, method_name, prefer_singleton) {
            return None;
        }
        if !prefer_singleton && let Some(ret) = self.abstract_tail_dispatch(class_name, method_name)
        {
            return Some(ret);
        }
        if prefer_singleton
            && let Some(ret) = self.class_new_instance_return(class_name, method_name)
        {
            return Some(ret);
        }
        if prefer_singleton
            && let Some(ret) = self.inherited_model_singleton_return(class_name, method_name)
        {
            return Some(ret);
        }
        self.lookup_method_return_type_with_hint(class_name, method_name, prefer_singleton)
    }

    /// `X.new` builds an `X` when no singleton `new` overrides `Class#new`, whose RBS return is untyped.
    pub(crate) fn class_new_instance_return(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        if method_name != "new"
            || !self
                .class_data
                .get(class_name)
                .is_some_and(|data| !data.is_module)
        {
            return None;
        }
        match self.first_method_call_owner_cached(class_name, method_name, true) {
            Some((owner, false)) if Self::is_class_object_instance_owner(&owner) => {}
            None => {}
            _ => return None,
        }
        Some(Type::Class(Sym::new(class_name)))
    }

    /// A query method or scope generated on a parent model returns records of the class it
    /// is called on (`MavenPackage.where(...)` is `Relation[MavenPackage]`).
    pub(crate) fn inherited_model_singleton_return(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        // Without the call's arguments `first(3)` / `find(1, 2)` cannot be told from the
        // single-record form, so those keep their argument-blind owner type.
        if crate::rails::relation_api::lookup(
            method_name,
            crate::rails::relation_api::Receiver::Model,
        )
        .is_some_and(|method| method.refined_by_args)
        {
            return None;
        }
        let (owner, owner_singleton) =
            self.first_method_call_owner_cached(class_name, method_name, true)?;
        if !owner_singleton || owner.as_ref() == class_name {
            return None;
        }
        let method = self.lookup_method_def(&owner, method_name, true)?;
        let returns = &method.raw_return_type;
        // Generated query methods, and scopes, which return a relation of their owner.
        let owner_relation = crate::rails::relation_api::relation_element_type(returns)
            .is_some_and(|elem| matches!(elem, Type::Class(name) if *name == owner.as_ref()));
        if !(method.origin.is_synthetic_dsl() || owner_relation)
            || !self.class_inherits_from_active_record(class_name)
        {
            return None;
        }
        let replaced = Self::replace_model_class(returns, &owner, class_name);
        (replaced != *returns).then_some(replaced)
    }

    /// Whether a return found on an ancestor names that ancestor's class, as the ancestor's
    /// `instance` bound there (`Base.first` read for `Model.first`). The receiver class is the
    /// real answer only for some argument forms, which a reference does not keep.
    fn return_names_ancestor_owner(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        ret: &Type,
    ) -> bool {
        self.first_method_call_owner_cached(class_name, method_name, is_singleton)
            .is_some_and(|(owner, _)| {
                owner.as_ref() != class_name
                    && Self::replace_model_class(ret, &owner, class_name) != *ret
            })
    }

    fn replace_model_class(ty: &Type, from: &str, to: &str) -> Type {
        match ty {
            Type::Class(name) if name.as_str() == from => Type::Class(Sym::new(to)),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args
                    .iter()
                    .map(|arg| Self::replace_model_class(arg, from, to))
                    .collect(),
            },
            Type::Array(Some(elem)) => {
                Type::Array(Some(Box::new(Self::replace_model_class(elem, from, to))))
            }
            Type::Union(members) => Type::Union(
                members
                    .iter()
                    .map(|member| Self::replace_model_class(member, from, to))
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    /// Whether the RBS overloads of an argument-less call give different returns.
    pub(crate) fn argless_return_is_ambiguous(&self, class_name: &str, method_name: &str) -> bool {
        self.argless_overloads_disagree(class_name, method_name, false)
    }

    fn argless_overloads_disagree(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> bool {
        let Some((_, owners)) = self.owner_list_entry(class_name, method_name, prefer_singleton)
        else {
            return false;
        };
        // `def self?.x` is private on instances, so a receiver call never reaches it.
        if class_name != "Kernel"
            && owners
                .first()
                .is_some_and(|&(owner, is_singleton)| owner == "Kernel" && !is_singleton)
            && self.class_data.get("Kernel").is_some_and(|data| {
                Self::method_for_lookup_kind(data, method_name, Some(true)).is_some()
            })
        {
            return true;
        }
        owners.iter().any(|&(owner, is_singleton)| {
            self.class_data
                .get(&owner)
                .and_then(|data| {
                    Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
                })
                .is_some_and(|method| Self::rbs_overload_returns_disagree(&method.rbs_method_types))
        })
    }

    /// Whether a call whose arguments are unknown has an unknown return: every RBS overload
    /// takes an argument, so the call had one, and the overloads give different returns.
    /// An overload that requires a block returns what the block gives, so it is not compared.
    pub(crate) fn return_needs_unknown_arguments(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> bool {
        let Some((owner, is_singleton)) =
            self.resolve_first_method_call_owner_ref(class_name, method_name, prefer_singleton)
        else {
            return false;
        };
        let Some(method) = self
            .class_data
            .get(owner)
            .and_then(|data| Self::method_for_lookup_kind(data, method_name, Some(is_singleton)))
        else {
            return false;
        };
        let overloads: Vec<&rbs_ir::MethodType> = method
            .rbs_method_types
            .iter()
            .filter(|overload| overload.block.as_ref().is_none_or(|block| !block.required))
            .collect();
        let Some((first, rest)) = overloads.split_first() else {
            return false;
        };
        let first_return = Self::rbs_return_without_nil(&first.function_type.return_type);
        overloads.iter().all(|overload| {
            let ft = &overload.function_type;
            !ft.required_positionals.is_empty()
                || !ft.trailing_positionals.is_empty()
                || !ft.required_keywords.is_empty()
        }) && rest.iter().any(|overload| {
            Self::rbs_return_without_nil(&overload.function_type.return_type) != first_return
        })
    }

    fn rbs_overload_returns_disagree(overloads: &[rbs_ir::MethodType]) -> bool {
        let Some((first, rest)) = overloads.split_first() else {
            return false;
        };
        let first_return = Self::rbs_return_without_nil(&first.function_type.return_type);
        rest.iter().any(|overload| {
            Self::rbs_return_without_nil(&overload.function_type.return_type) != first_return
        })
    }

    pub(crate) fn rbs_return_without_nil(ty: &rbs_ir::RbsType) -> &rbs_ir::RbsType {
        match ty {
            rbs_ir::RbsType::Optional(inner) => inner,
            _ => ty,
        }
    }

    /// A forwarded argument (`new(v)` in `def self.create(v)`) names the caller's parameter,
    /// so it is read through the caller's own call sites. An unknown one keeps its marker.
    pub(crate) fn call_site_with_forwarded_args(&self, site: &CallSite) -> Option<CallSite> {
        site.caller_context.as_ref()?;
        if !site
            .arg_types
            .iter()
            .any(Self::type_contains_param_ref_static)
        {
            return None;
        }
        let mut forwarded = site.clone();
        for arg in &mut forwarded.arg_types {
            if !Self::type_contains_param_ref_static(arg) {
                continue;
            }
            let resolved = self.resolve_call_site_type_from_caller_context(
                site,
                arg,
                &mut FxHashSet::default(),
            );
            if !Self::forwarded_arg_is_unknown(&resolved) {
                *arg = resolved;
            }
        }
        Some(forwarded)
    }

    fn forwarded_arg_is_unknown(ty: &Type) -> bool {
        match ty {
            // A caller parameter seen only as nil is a sign of under-approximation.
            Type::Nil => true,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::forwarded_arg_is_unknown)
            }
            _ => Self::is_projection_of_unknown(ty) || Self::type_contains_untyped_member(ty),
        }
    }

    fn is_projection_of_unknown(ty: &Type) -> bool {
        match ty {
            Type::ReceiverMethodRef(subject, _)
            | Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::TruthyProjection(subject)
            | Type::FalsyProjection(subject)
            | Type::NonNilProjection(subject)
            | Type::OrWriteReader(subject) => {
                *subject.as_ref() == Type::Untyped || Self::is_projection_of_unknown(subject)
            }
            Type::SplatRef(parts) => match parts.as_ref() {
                Type::Tuple(parts) => parts
                    .iter()
                    .any(|part| *part == Type::Untyped || Self::is_projection_of_unknown(part)),
                _ => false,
            },
            _ => false,
        }
    }

    /// An unknown marker inside a container erases only its own slot, so the known slots keep their types.
    fn erase_forwarded_markers(ty: Type) -> Type {
        match ty {
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .into_iter()
                    .map(Self::erase_forwarded_markers)
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(Self::erase_forwarded_markers(*inner))))
            }
            Type::Hash(key, value) => Type::Hash(
                key.map(|key| Box::new(Self::erase_forwarded_markers(*key))),
                value.map(|value| Box::new(Self::erase_forwarded_markers(*value))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .into_iter()
                    .map(|field| RecordField {
                        value: Self::erase_forwarded_markers(field.value),
                        ..field
                    })
                    .collect(),
            ),
            ty => Self::replace_forwarded_markers(ty, &Type::Untyped),
        }
    }

    /// A forwarded argument still unknown holds the caller's marker, which names the wrong parameter here.
    pub(crate) fn replace_forwarded_markers(ty: Type, unknown: &Type) -> Type {
        match ty {
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| Self::replace_forwarded_markers(part, unknown))
                    .collect(),
            ),
            ty if Self::type_contains_param_ref_static(&ty) => unknown.clone(),
            ty if Self::is_projection_of_unknown(&ty) => Type::Untyped,
            ty => ty,
        }
    }

    /// Classes whose declarations the still-deferred ivars and method returns of user classes need.
    pub(crate) fn deferred_receiver_classes(&self) -> Vec<String> {
        use rayon::prelude::*;
        // Read-only per class, and the sorted set makes the result independent of the order
        // in which the classes finish.
        let class_names = self.user_defined_class_names_unsorted();
        let per_class: Vec<std::collections::BTreeSet<String>> = class_names
            .par_iter()
            .map(|class_name| {
                let mut classes = std::collections::BTreeSet::new();
                if let Some(data) = self.class_data.get(class_name) {
                    self.collect_ivar_receiver_classes(data, &mut classes);
                    for method in &data.methods {
                        self.collect_deferred_receiver_classes(
                            &method.raw_return_type,
                            &mut classes,
                        );
                    }
                }
                classes
            })
            .collect();
        let mut classes = std::collections::BTreeSet::new();
        for class_set in per_class {
            classes.extend(class_set);
        }
        classes.into_iter().collect()
    }

    pub(crate) fn collect_ivar_receiver_classes(
        &self,
        data: &ClassData,
        classes: &mut std::collections::BTreeSet<String>,
    ) {
        for types in data
            .ivars
            .values()
            .chain(data.cold().singleton_ivars.values())
        {
            for ty in types {
                self.collect_deferred_receiver_classes(ty, classes);
            }
        }
    }

    pub(crate) fn collect_deferred_receiver_classes(
        &self,
        ty: &Type,
        classes: &mut std::collections::BTreeSet<String>,
    ) {
        match ty {
            Type::ReceiverMethodRef(receiver, method_name) => {
                self.collect_receiver_owner_classes(receiver, method_name, classes);
                self.collect_deferred_receiver_classes(receiver, classes);
            }
            Type::MethodReturnRef(class_name, method_name) => {
                if self
                    .lookup_method_return_type(class_name, method_name)
                    .is_none()
                {
                    classes.insert(class_name.to_string());
                }
            }
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                for part in parts {
                    self.collect_deferred_receiver_classes(part, classes);
                }
            }
            Type::Array(Some(inner)) => self.collect_deferred_receiver_classes(inner, classes),
            Type::Hash(key, value) => {
                for part in [key, value].into_iter().flatten() {
                    self.collect_deferred_receiver_classes(part, classes);
                }
            }
            Type::Record(fields) => {
                for field in fields {
                    self.collect_deferred_receiver_classes(&field.value, classes);
                }
            }
            Type::Proc(proc_type) => {
                self.collect_deferred_receiver_classes(&proc_type.return_type, classes);
            }
            Type::BlockYieldRef(call, _) => self.collect_deferred_receiver_classes(call, classes),
            Type::BlockCallRef(call, block) => {
                self.collect_deferred_receiver_classes(call, classes);
                self.collect_deferred_receiver_classes(block, classes);
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                self.collect_deferred_receiver_classes(receiver, classes);
                result.for_each_safe_navigation_call(&mut |method| {
                    self.collect_receiver_owner_classes(receiver, method.as_str(), classes);
                });
                self.collect_deferred_receiver_classes(result, classes);
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                self.collect_deferred_receiver_classes(inner, classes);
            }
            Type::SplatRef(parts) => {
                if let Type::Tuple(parts) = parts.as_ref() {
                    for part in parts {
                        self.collect_receiver_owner_classes(part, "to_a", classes);
                    }
                }
                self.collect_deferred_receiver_classes(parts, classes);
            }
            _ => {}
        }
    }

    fn collect_receiver_owner_classes(
        &self,
        receiver: &Type,
        method_name: &str,
        classes: &mut std::collections::BTreeSet<String>,
    ) {
        if let Type::Union(parts) = receiver {
            for part in parts {
                self.collect_receiver_owner_classes(part, method_name, classes);
            }
            return;
        }
        // What a block gets names its class once the definition of the call answers.
        if let Type::BlockYieldRef(..) = receiver {
            let resolved = self.resolve_block_yield_with_known_receiver(receiver.clone());
            if !resolved.contains_block_yield_ref() {
                self.collect_receiver_owner_classes(&resolved, method_name, classes);
            }
            return;
        }
        if let Some(module) = receiver.module_self_class_owner() {
            let self_class = self.module_self_class_of_mixers(module.as_str());
            self.collect_receiver_owner_classes(&self_class, method_name, classes);
            return;
        }
        // A deferred receiver (`later_defined_method.read`) names its class through the
        // callee's current return type; a later round sees what that type loads.
        if let Type::MethodReturnRef(class_name, callee) = receiver {
            thread_local! {
                static COLLECTING_RECEIVERS: std::cell::RefCell<Vec<Type>> =
                    const { std::cell::RefCell::new(Vec::new()) };
            }
            let Some(callee_return) = self.lookup_method_return_type(class_name, callee) else {
                return;
            };
            // A return type that leads back to this receiver gives no class to load.
            if COLLECTING_RECEIVERS.with(|stack| stack.borrow().contains(receiver)) {
                return;
            }
            COLLECTING_RECEIVERS.with(|stack| stack.borrow_mut().push(receiver.clone()));
            if Self::type_needs_deferred_resolution(&callee_return) {
                self.collect_deferred_receiver_classes(&callee_return, classes);
            } else {
                self.collect_receiver_owner_classes(&callee_return, method_name, classes);
            }
            COLLECTING_RECEIVERS.with(|stack| stack.borrow_mut().pop());
            return;
        }
        let Some(class_name) = Self::type_to_class_name(receiver) else {
            return;
        };
        // A nil receiver is a sign of under-approximation, not a declaration to read.
        if class_name == "NilClass" {
            return;
        }
        let prefer_singleton = matches!(receiver, Type::Singleton(_));
        if self
            .lookup_method_return_type_with_hint(&class_name, method_name, prefer_singleton)
            .is_some()
        {
            return;
        }
        if prefer_singleton {
            classes.insert("Class".to_string());
        }
        classes.insert(class_name);
    }

    /// Re-runs the call-site passes after stdlib declarations joined the registry.
    /// Brings the lookup indexes up to date after declarations were merged in.
    pub(crate) fn index_new_declarations(&mut self) {
        self.build_subclass_index();
        self.finalize_pending_scoped_type_refs();
        self.enable_owner_lookup_cache();
        self.invalidate_resolve_cache();
    }

    pub(crate) fn resolve_with_new_declarations(&mut self) {
        self.index_new_declarations();
        self.resolve_method_param_refs_from_call_sites();
        self.resolve_param_refs_global();
        self.resolve_method_return_refs_global();
    }

    /// Resolve ParamRef in ivar types and method return types using CallSite
    /// data. Only resolves from `initialize` call sites for ivars.
    pub fn resolve_param_refs_global(&mut self) {
        let class_names = self.user_defined_class_names_unsorted();
        self.resolve_param_refs_for_classes(&class_names);
    }

    fn resolve_param_refs_for_classes(&mut self, class_names: &[Sym]) {
        for class_name in class_names {
            let _caller_ctx_memo_scope = CallerCtxMemoScope::enter();
            let Some(data) = self.class_data.get(class_name) else {
                continue;
            };
            let Some(init_method) = data
                .methods
                .iter()
                .find(|method| method.name == "initialize" && !method.is_singleton)
            else {
                continue;
            };

            let positional_count = Self::positional_param_count(&init_method.param_infos);
            let mut param_types: Vec<Vec<Type>> = vec![Vec::new(); positional_count];
            let mut visiting = FxHashSet::default();
            for site in &data.call_sites {
                if site.method_name.as_ref() == "initialize" && !site.method_is_singleton {
                    let forwarded = self.call_site_with_forwarded_args(site);
                    let site = forwarded.as_ref().unwrap_or(site);
                    // A parameter or ivar marker left in an argument names the caller's one,
                    // which means nothing in this class's ivars.
                    let caller_resolved = site
                        .arg_types
                        .iter()
                        .any(Self::type_contains_callee_relative_ref)
                        .then(|| {
                            let mut resolved = site.clone();
                            for ty in &mut resolved.arg_types {
                                if !Self::type_contains_callee_relative_ref(ty) {
                                    continue;
                                }
                                *ty = self.resolve_call_site_type_from_caller_context(
                                    site,
                                    ty,
                                    &mut visiting,
                                );
                                if let Some(ctx) = site.caller_context.as_deref() {
                                    *ty = Self::qualify_caller_ivar_refs(
                                        ty,
                                        ctx.class_name.as_ref(),
                                        ctx.method_is_singleton,
                                    );
                                }
                            }
                            resolved
                        });
                    self.merge_call_site_positional_types(
                        &mut param_types,
                        caller_resolved.as_ref().unwrap_or(site),
                        &init_method.param_infos,
                    );
                }
            }
            let resolved_params: Vec<Type> = param_types
                .into_iter()
                .map(|types| {
                    if types.is_empty() {
                        Type::Untyped
                    } else {
                        Type::from_type_vec(types)
                    }
                })
                .collect();
            // An ivar keeps the type of a block value, not the reference to it.
            let widened_params: Vec<Type> = resolved_params
                .iter()
                .enumerate()
                .map(|(index, ty)| {
                    Self::replace_forwarded_markers(
                        self.with_settled_block_yields(ty).widen_arg_for_param(),
                        &Type::ParamRef(index),
                    )
                })
                .collect();

            if !resolved_params
                .iter()
                .any(|ty| !matches!(ty, Type::Untyped))
            {
                continue;
            }

            let ivar_names: Vec<Sym> = data.ivars.keys().copied().collect();
            let method_updates: Vec<(Sym, bool, Type)> = data
                .methods
                .iter()
                .filter_map(|method| {
                    // `initialize` param substitution only applies to synthesized Struct/Data `initialize`/`with` and `initialize` itself (`ParamRef` for ordinary methods is handled elsewhere).
                    if !method.origin.is_synthetic_dsl() && method.name != "initialize" {
                        return None;
                    }
                    if !Self::type_contains_param_ref_static(&method.raw_return_type) {
                        return None;
                    }
                    let resolved = Self::substitute_param_refs_static(
                        &method.raw_return_type,
                        &widened_params,
                    );
                    (resolved != method.raw_return_type).then_some((
                        method.name,
                        method.is_singleton,
                        resolved,
                    ))
                })
                .collect();

            for ivar_name in &ivar_names {
                self.resolve_ivar_param_refs(class_name, ivar_name.as_str(), &widened_params);
            }
            for (method_name, is_singleton, resolved) in method_updates {
                self.update_method_return_type_variant(
                    class_name,
                    &method_name,
                    is_singleton,
                    resolved,
                );
            }
        }
    }

    /// checks whether a literal Untyped is present: decides if a call-site type can be written to the method (an untyped union would be incorrectly narrowed downstream).
    pub(crate) fn type_contains_untyped_member(ty: &Type) -> bool {
        match ty {
            Type::Untyped => true,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_contains_untyped_member)
            }
            Type::Array(Some(inner)) => Self::type_contains_untyped_member(inner),
            Type::Hash(k, v) => {
                k.as_deref().is_some_and(Self::type_contains_untyped_member)
                    || v.as_deref().is_some_and(Self::type_contains_untyped_member)
            }
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_untyped_member(&field.value)),
            Type::Proc(proc_type) => Self::type_contains_untyped_member(&proc_type.return_type),
            Type::DeferredSafeNavigation(receiver, result) => {
                Self::type_contains_untyped_member(receiver)
                    || Self::type_contains_untyped_member(result)
            }
            _ => false,
        }
    }

    pub(crate) fn type_contains_param_ref_static(ty: &Type) -> bool {
        Self::type_contains_matching(ty, &|leaf| {
            matches!(leaf, Type::ParamRef(_) | Type::KeywordParamRef(_))
        })
    }

    /// A parameter or an instance variable of a method means nothing outside its class, so
    /// such a return cannot be copied into a caller as it is.
    /// A caller's `@x` left in an argument reads that caller's ivar, so it is written as a
    /// read on the caller class (`Node#@lenv`), which any class can resolve.
    fn qualify_caller_ivar_refs(ty: &Type, caller_class: &str, singleton: bool) -> Type {
        let recur = |inner: &Type| Self::qualify_caller_ivar_refs(inner, caller_class, singleton);
        match ty {
            Type::IvarRef(name) => {
                let receiver = if singleton {
                    Type::Singleton(Sym::new(caller_class))
                } else {
                    Type::Class(Sym::new(caller_class))
                };
                Type::ReceiverMethodRef(
                    Box::new(receiver),
                    Sym::new(format!("__tyda_instance_variable_get__:{name}")),
                )
            }
            Type::Union(parts) => {
                Type::from_type_vec_preserve_untyped(parts.iter().map(recur).collect())
            }
            Type::ReceiverMethodRef(receiver, method) => {
                Type::ReceiverMethodRef(Box::new(recur(receiver)), *method)
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::DeferredSafeNavigation(Box::new(recur(receiver)), Box::new(recur(result)))
            }
            Type::BlockCallRef(call, block) => {
                Type::BlockCallRef(call.clone(), Box::new(recur(block)))
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(recur(inner)))),
            Type::Tuple(parts) => Type::Tuple(parts.iter().map(recur).collect()),
            _ => ty.clone(),
        }
    }

    pub(crate) fn type_contains_ivar_ref(ty: &Type) -> bool {
        Self::type_contains_matching(ty, &|leaf| matches!(leaf, Type::IvarRef(_)))
    }

    fn type_contains_callee_relative_ref(ty: &Type) -> bool {
        Self::type_contains_matching(ty, &|leaf| {
            matches!(
                leaf,
                Type::ParamRef(_) | Type::KeywordParamRef(_) | Type::IvarRef(_)
            )
        })
    }

    fn type_contains_matching(ty: &Type, is_match: &impl Fn(&Type) -> bool) -> bool {
        if is_match(ty) {
            return true;
        }
        let contains = |inner: &Type| Self::type_contains_matching(inner, is_match);
        match ty {
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(contains)
            }
            Type::Array(Some(inner)) => contains(inner),
            Type::Hash(key, value) => {
                key.as_deref().is_some_and(contains) || value.as_deref().is_some_and(contains)
            }
            Type::Record(fields) => fields.iter().any(|field| contains(&field.value)),
            Type::Generic { args, .. } => args.iter().any(contains),
            Type::Proc(proc_type) => contains(&proc_type.return_type),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::ReceiverMethodRef(subject, _)
            | Type::TruthyProjection(subject)
            | Type::FalsyProjection(subject)
            | Type::NonNilProjection(subject)
            | Type::OrWriteReader(subject)
            | Type::SplatRef(subject) => contains(subject),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => contains(receiver) || contains(result),
            _ => false,
        }
    }

    // after merge: resolve scoped type refs for `T::Struct` props/consts lexically (unresolved ones stay pending).
    pub(crate) fn finalize_pending_scoped_type_refs(&mut self) {
        let pending = self.take_pending_scoped_type_refs();
        if pending.is_empty() {
            return;
        }
        for p in pending {
            let (resolved, any_unresolved) =
                self.resolve_scoped_annotation_type(&p.declaration_scope, &p.raw_type);
            if resolved != p.raw_type {
                self.update_method_return_type_variant(
                    &p.owner_class,
                    &p.method_name,
                    p.is_singleton,
                    resolved,
                );
            }
            if any_unresolved {
                // keep forward references pending if not yet merged; leave the bare name if it doesn't exist.
                self.push_pending_scoped_type_ref(p);
            }
        }
    }

    /// The inverse of `resolve_scoped_annotation_type`: a name the annotations wrote short is
    /// written `Name` again when it is declared in `scope_class` itself. RBS looks names up in
    /// the class and at the top level only, not in the outer namespaces of a compact
    /// `class A::B`, so a name from `A` keeps its full name.
    pub(crate) fn relative_scoped_refs_in_type(&self, scope_class: &str, ty: &Type) -> Type {
        let short_names = self.scoped_annotation_names(scope_class);
        if short_names.is_empty() {
            return ty.clone();
        }
        Self::map_nominal_names(ty, &mut |name| {
            if !short_names.iter().any(|short| short.as_str() == name) {
                return None;
            }
            let (outer, tail) = name.rsplit_once("::")?;
            if scope_class != outer {
                return None;
            }
            let found = self.resolve_scoped_class_ref_borrow(scope_class, tail);
            (found == name || !self.class_data.contains_key(found)).then(|| tail.to_string())
        })
    }

    pub(crate) fn scoped_annotation_names(&self, class_name: &str) -> &[Sym] {
        self.class_data
            .get(class_name)
            .map_or(&[], |data| data.cold().scoped_annotation_names.as_slice())
    }

    /// Rewrites each nominal name (`Class` / `Singleton` / `Generic` base) that `rename` maps
    /// to a new name. Other types carry no nominal reference and stay as they are.
    fn map_nominal_names(ty: &Type, rename: &mut impl FnMut(&str) -> Option<String>) -> Type {
        fn map_opt(
            slot: &Option<Box<Type>>,
            rename: &mut impl FnMut(&str) -> Option<String>,
        ) -> Option<Box<Type>> {
            slot.as_ref()
                .map(|inner| Box::new(TypeRegistry::map_nominal_names(inner, rename)))
        }
        fn map_vec(parts: &[Type], rename: &mut impl FnMut(&str) -> Option<String>) -> Vec<Type> {
            parts
                .iter()
                .map(|part| TypeRegistry::map_nominal_names(part, rename))
                .collect()
        }
        match ty {
            Type::Class(name) => {
                rename(name.as_str()).map_or_else(|| ty.clone(), |n| Type::Class(Sym::new(&n)))
            }
            Type::Singleton(name) => {
                rename(name.as_str()).map_or_else(|| ty.clone(), |n| Type::Singleton(Sym::new(&n)))
            }
            Type::Array(inner) => Type::Array(map_opt(inner, rename)),
            Type::Hash(key, value) => {
                let key = map_opt(key, rename);
                Type::Hash(key, map_opt(value, rename))
            }
            Type::Union(parts) => Type::Union(map_vec(parts, rename)),
            Type::Intersection(parts) => Type::Intersection(map_vec(parts, rename)),
            Type::Tuple(elems) => Type::Tuple(map_vec(elems, rename)),
            Type::Generic { base, args } => {
                let base = rename(base.as_str()).map_or(*base, |n| Sym::new(&n));
                Type::Generic {
                    base,
                    args: map_vec(args, rename).into(),
                }
            }
            Type::Proc(proc_type) => {
                Type::Proc(Box::new(proc_type.map_types(|return_type| {
                    Self::map_nominal_names(return_type, rename)
                })))
            }
            Type::DeferredSafeNavigation(receiver, result) => Type::DeferredSafeNavigation(
                Box::new(Self::map_nominal_names(receiver, rename)),
                Box::new(Self::map_nominal_names(result, rename)),
            ),
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                Box::new(Self::map_nominal_names(call, rename)),
                Box::new(Self::map_nominal_names(block, rename)),
            ),
            _ => ty.clone(),
        }
    }

    /// resolve a raw nominal name in lexical scope and return the canonical key that actually
    /// exists in the class graph (no leading `::`). Returns `None` if it doesn't exist (stays pending).
    /// A type written inside a class body can name that class itself.
    fn resolve_scoped_nominal_name(&self, scope_class: &str, raw_name: &str) -> Option<String> {
        let resolved = self.resolve_lexical_class_ref_borrow(scope_class, raw_name, true);
        let canonical = resolved.trim_scope_prefix();
        self.class_data
            .contains_key(canonical)
            .then(|| canonical.to_string())
    }

    /// whether the type contains a nominal reference (`Class` / `Singleton` /
    /// `Generic` base) eligible for scoped resolution. Used by prop/const collection to decide whether to queue it as pending.
    pub(crate) fn type_contains_scoped_nominal_ref(ty: &Type) -> bool {
        match ty {
            Type::Class(_) | Type::Singleton(_) | Type::Generic { .. } => true,
            Type::Array(Some(inner)) => Self::type_contains_scoped_nominal_ref(inner),
            Type::Hash(key, value) => {
                key.as_deref()
                    .is_some_and(Self::type_contains_scoped_nominal_ref)
                    || value
                        .as_deref()
                        .is_some_and(Self::type_contains_scoped_nominal_ref)
            }
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_contains_scoped_nominal_ref)
            }
            Type::Proc(proc_type) => Self::type_contains_scoped_nominal_ref(&proc_type.return_type),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_scoped_nominal_ref(receiver)
                    || Self::type_contains_scoped_nominal_ref(result)
            }
            _ => false,
        }
    }

    fn resolve_subclass_method_refs_global(&mut self) {
        use rayon::prelude::*;

        let class_names = self.user_defined_class_names_unsorted();
        // evaluate in parallel over the frozen registry, then apply in bulk in a deterministic class order (same Jacobi structure as the method-return-ref worklist).
        let this: &Self = self;
        let jobs: Vec<(&Sym, &MethodDef)> = class_names
            .iter()
            .filter_map(|class_name| {
                this.class_data
                    .get(class_name)
                    .map(|data| (class_name, data))
            })
            .flat_map(|(class_name, data)| {
                data.methods
                    .iter()
                    .filter(|method| {
                        Self::type_contains_subclass_ref_candidate(&method.raw_return_type)
                    })
                    .map(move |method| (class_name, method.as_ref()))
            })
            .collect();
        let updates: Vec<(&Sym, Sym, bool, Type)> = jobs
            .par_iter()
            .filter_map(|&(class_name, method)| {
                let resolved = this.resolve_subclass_refs_in_type(&method.raw_return_type);
                (resolved != method.raw_return_type).then_some((
                    class_name,
                    method.name,
                    method.is_singleton,
                    resolved,
                ))
            })
            .collect();
        for (class_name, method_name, is_singleton, resolved) in updates {
            self.update_method_return_type_variant(
                class_name,
                &method_name,
                is_singleton,
                resolved,
            );
        }
    }

    fn type_contains_subclass_ref_candidate(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_contains_subclass_ref_candidate)
            }
            Type::Array(Some(inner))
            | Type::PatternRestRef(inner)
            | Type::PatternTrailingRef(inner, _)
            | Type::BlockYieldRef(inner, _)
            | Type::PatternIndexRef(inner, _)
            | Type::PatternKeyRef(inner, _)
            | Type::PatternKeyRestRef(inner, _)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => Self::type_contains_subclass_ref_candidate(inner),
            Type::Proc(proc_type) => {
                Self::type_contains_subclass_ref_candidate(&proc_type.return_type)
            }
            Type::Tuple(elems) => elems.iter().any(Self::type_contains_subclass_ref_candidate),
            Type::Hash(Some(key), Some(value)) => {
                Self::type_contains_subclass_ref_candidate(key)
                    || Self::type_contains_subclass_ref_candidate(value)
            }
            Type::Hash(Some(key), None) => Self::type_contains_subclass_ref_candidate(key),
            Type::Hash(None, Some(value)) => Self::type_contains_subclass_ref_candidate(value),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_subclass_ref_candidate(&field.value)),
            _ => false,
        }
    }

    fn resolve_subclass_refs_in_type(&self, ty: &Type) -> Type {
        match ty {
            Type::MethodReturnRef(class_name, method_name) => {
                if let Some(ret) = self.subclass_return_for_self_call(class_name, method_name)
                    && !matches!(ret, Type::MethodReturnRef(..) | Type::BlockCallRef(..))
                    && !Self::type_contains_param_ref_static(&ret)
                {
                    return ret;
                }
                ty.clone()
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver = self.resolve_subclass_refs_in_type(receiver_type);
                if let Some(receiver_class) = Self::type_to_class_name(&resolved_receiver) {
                    let prefer_singleton = matches!(resolved_receiver, Type::Singleton(_));
                    if let Some(ret) = self.lookup_argless_receiver_return(
                        &receiver_class,
                        method_name,
                        prefer_singleton,
                    ) && ret != Type::Untyped
                        // An `.rbs` `untyped | 0` tells nothing; a later pass may find a precise type.
                        && !self
                            .lookup_method_def_for_dispatch(
                                &receiver_class,
                                method_name,
                                prefer_singleton,
                            )
                            .is_some_and(MethodDef::has_untyped_rbs_return)
                        && !matches!(ret, Type::MethodReturnRef(..) | Type::BlockCallRef(..) | Type::ReceiverMethodRef(..))
                        && !Self::type_contains_callee_relative_ref(&ret)
                    {
                        // resolve `self` / `instance` returns to the receiver (prevents misattribution from baking in an unresolved owner).
                        return Self::deferred_self_return(&ret, &resolved_receiver)
                            .replace_instance_type(&Self::instance_type_for_receiver(
                                &resolved_receiver,
                            ));
                    }
                    if let Some(ivar_ty) = self.resolve_attr_reader_return_type(
                        &receiver_class,
                        method_name,
                        prefer_singleton,
                    ) {
                        return ivar_ty;
                    }
                }
                Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name)
            }
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_subclass_refs_in_type(part)
                })
            }
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(self.resolve_subclass_refs_in_type(block)),
            ),
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                let resolved_inner = self.resolve_subclass_refs_in_type(inner);
                let projection = match ty {
                    Type::TruthyProjection(_) => Type::project_truthy(&resolved_inner),
                    Type::FalsyProjection(_) => Type::project_falsy(&resolved_inner),
                    Type::NonNilProjection(_) => Some(Type::project_non_nil(&resolved_inner)),
                    Type::OrWriteReader(_) => Type::project_or_write_reader(&resolved_inner),
                    _ => unreachable!(),
                };
                projection.unwrap_or(Type::Bot)
            }
            Type::Union(parts) => {
                let resolved = parts
                    .iter()
                    .map(|t| self.resolve_subclass_refs_in_type(t))
                    .collect();
                // A reference that has no answer yet is dropped; a known `untyped` arm is not.
                if parts.contains(&Type::Untyped) {
                    Type::from_type_vec_preserve_untyped(resolved)
                } else {
                    Type::from_type_vec(resolved)
                }
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|t| self.resolve_subclass_refs_in_type(t))
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(self.resolve_subclass_refs_in_type(inner))))
            }
            Type::Hash(Some(key), Some(value)) => Type::Hash(
                Some(Box::new(self.resolve_subclass_refs_in_type(key))),
                Some(Box::new(self.resolve_subclass_refs_in_type(value))),
            ),
            Type::Hash(Some(key), None) => Type::Hash(
                Some(Box::new(self.resolve_subclass_refs_in_type(key))),
                None,
            ),
            Type::Hash(None, Some(value)) => Type::Hash(
                None,
                Some(Box::new(self.resolve_subclass_refs_in_type(value))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_subclass_refs_in_type(&field.value),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|t| self.resolve_subclass_refs_in_type(t))
                    .collect(),
            ),
            Type::Proc(proc_type) => {
                Type::Proc(Box::new(proc_type.map_types(|return_type| {
                    self.resolve_subclass_refs_in_type(return_type)
                })))
            }
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = self.resolve_subclass_refs_in_type(subject);
                if Self::type_contains_subclass_ref_candidate(&resolved_subject) {
                    Type::PatternIndexRef(Box::new(resolved_subject), *index)
                } else {
                    Self::resolve_pattern_index_ref(&resolved_subject, *index)
                }
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = self.resolve_subclass_refs_in_type(subject);
                if Self::type_contains_subclass_ref_candidate(&resolved_subject) {
                    Type::PatternRestRef(Box::new(resolved_subject))
                } else {
                    Self::resolve_pattern_rest_ref(&resolved_subject)
                }
            }
            Type::SplatRef(subject) => {
                let resolved_subject = self.resolve_subclass_refs_in_type(subject);
                if Self::type_contains_subclass_ref_candidate(&resolved_subject) {
                    Type::SplatRef(Box::new(resolved_subject))
                } else {
                    self.resolve_splat_parts(&resolved_subject)
                }
            }
            Type::BlockYieldRef(call, spread) => {
                Type::block_yield_with_receiver(call, *spread, |receiver| {
                    self.resolve_subclass_refs_in_type(receiver)
                })
            }
            Type::PatternTrailingRef(subject, from_end) => {
                let resolved_subject = self.resolve_subclass_refs_in_type(subject);
                if Self::type_contains_subclass_ref_candidate(&resolved_subject) {
                    Type::PatternTrailingRef(Box::new(resolved_subject), *from_end)
                } else {
                    Self::resolve_pattern_trailing_ref(&resolved_subject, *from_end)
                }
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = self.resolve_subclass_refs_in_type(subject);
                if Self::type_contains_subclass_ref_candidate(&resolved_subject) {
                    Type::PatternKeyRef(Box::new(resolved_subject), key.clone())
                } else {
                    Self::resolve_pattern_key_ref(&resolved_subject, key)
                }
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = self.resolve_subclass_refs_in_type(subject);
                if Self::type_contains_subclass_ref_candidate(&resolved_subject) {
                    Type::PatternKeyRestRef(Box::new(resolved_subject), matched_keys.clone())
                } else {
                    Self::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
                }
            }
            _ => ty.clone(),
        }
    }

    /// Records the facts of the instance method `class_name#method_name` defined at `loc`. They
    /// are keyed by the definition, so they hold only while it is the one calls find.
    pub(crate) fn set_convention_facts(
        &mut self,
        class_name: &str,
        method_name: &str,
        loc: SourceLocation,
        facts: ConventionFacts,
    ) {
        let (class_key, method_key) = (Sym::new(class_name), Sym::new(method_name));
        let key = (class_key, method_key, loc);
        if facts.is_abstract {
            self.abstract_methods.insert(key);
        }
        if facts.void_when_unknown {
            self.void_when_unknown_returns.insert(key);
        }
        if let Some(called) = facts.tail_self_call {
            self.tail_self_calls.insert(key, Sym::new(&called));
            self.tail_self_call_names.insert(method_key);
        }
        self.settled_abstract_returns
            .remove(&(class_key, method_key));
    }

    /// The key of the instance method calls find as `class_name#method_name`.
    fn found_fact_key(&self, class_name: Sym, method_name: Sym) -> Option<MethodFactKey> {
        let loc = self
            .class_data
            .get(&class_name)
            .and_then(|data| Self::method_for_lookup_kind(data, &method_name, Some(false)))?
            .loc?;
        Some((class_name, method_name, loc))
    }

    fn is_void_candidate(&self, class_name: Sym, method_name: Sym) -> bool {
        !self.void_when_unknown_returns.is_empty()
            && self
                .found_fact_key(class_name, method_name)
                .is_some_and(|key| self.void_when_unknown_returns.contains(&key))
    }

    fn is_abstract_method(&self, class_name: Sym, method_name: Sym) -> bool {
        !self.abstract_methods.is_empty()
            && self
                .found_fact_key(class_name, method_name)
                .is_some_and(|key| self.abstract_methods.contains(&key))
    }

    fn tail_self_call_of(&self, class_name: Sym, method_name: Sym) -> Option<Sym> {
        if self.tail_self_calls.is_empty() {
            return None;
        }
        let key = self.found_fact_key(class_name, method_name)?;
        self.tail_self_calls.get(&key).copied()
    }

    /// The classes and modules whose instances run `name`'s instance methods only after their
    /// own: the ones that `include` it or inherit from it. `extend` reaches the singleton, and a
    /// `prepend`ed module's method runs before the class's own, so neither replaces it. Read from
    /// the subclass index, or from the class bodies when this registry has none (a file snapshot).
    pub(crate) fn direct_descendants(&self, name: &str) -> Vec<&str> {
        let includes = |class_name: &str, data: &ClassData| {
            data.mixins.iter().any(|mixin| {
                mixin.kind == MixinKind::Include
                    && self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref())
                        == name
            })
        };
        let tail = self.tail();
        if tail.subclass_index.is_some() || tail.module_includer_index.is_some() {
            return self
                .includers_of(name)
                .iter()
                .filter(|child| {
                    self.class_data
                        .get(child.as_ref())
                        .is_some_and(|data| includes(child.as_ref(), data))
                })
                .chain(self.subclasses_of(name))
                .map(|child| child.as_ref())
                .collect();
        }
        let mut children: Vec<&str> = self
            .class_data
            .iter()
            .filter(|(class_name, data)| {
                includes(class_name.as_str(), data)
                    || data.superclass.as_ref().is_some_and(|superclass| {
                        self.resolve_superclass_ref_borrow(class_name, superclass.as_ref()) == name
                    })
            })
            .map(|(class_name, _)| class_name.as_str())
            .collect();
        children.sort_unstable();
        children
    }

    /// The instance methods of `classes` whose (class, method) key passes `keep`, walking
    /// only those classes: the registry-wide sets can also hold entries merged from other files.
    fn methods_of_classes_in(
        &self,
        classes: &FxHashSet<Sym>,
        keep: impl Fn(&(Sym, Sym)) -> bool,
    ) -> Vec<(Sym, Sym)> {
        classes
            .iter()
            .filter_map(|class_name| {
                self.class_data
                    .get(class_name)
                    .map(|data| (*class_name, data))
            })
            .flat_map(|(class_name, data)| {
                data.methods
                    .iter()
                    .filter(|method| !method.is_singleton)
                    .map(move |method| (class_name, method.name))
            })
            .filter(|key| keep(key))
            .collect()
    }

    /// The abstract methods of `classes` whose value a method of `classes` returns through a
    /// self call: a method of a module ending in the call, or a class method's return naming it.
    /// Only those read the definitions that replace them.
    pub(crate) fn abstract_methods_read_by_self_calls(
        &self,
        classes: &FxHashSet<Sym>,
    ) -> Vec<(Sym, Sym)> {
        self.abstract_methods_of(classes)
            .into_iter()
            .filter(|&(class_name, abstract_method)| {
                let Some(data) = self.class_data.get(&class_name) else {
                    return false;
                };
                data.methods
                    .iter()
                    .filter(|method| !method.is_singleton)
                    .any(|method| {
                        self.tail_self_call_of(class_name, method.name) == Some(abstract_method)
                            || Self::type_contains_matching(&method.raw_return_type, &|leaf| {
                                matches!(
                                    leaf,
                                    Type::MethodReturnRef(owner, called)
                                        if *owner == class_name && *called == abstract_method
                                )
                            })
                    })
            })
            .collect()
    }

    /// The abstract methods (`note_abstract_method`) of `classes`, in a stable order.
    pub(crate) fn abstract_methods_of(&self, classes: &FxHashSet<Sym>) -> Vec<(Sym, Sym)> {
        let mut methods: Vec<(Sym, Sym)> =
            self.methods_of_classes_in(classes, |key| self.is_abstract_method(key.0, key.1));
        methods.sort_unstable_by(|a, b| {
            (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str()))
        });
        methods
    }

    /// The classes that replace `class_name#method_name` by mixing in or inheriting from it,
    /// with the ones in between that do not define it.
    pub(crate) fn overriding_descendants(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut queue: Vec<&str> = self.direct_descendants(class_name);
        let mut visited: FxHashSet<&str> = FxHashSet::default();
        visited.insert(class_name);
        while let Some(child) = queue.pop() {
            if !visited.insert(child) {
                continue;
            }
            found.push(child.to_string());
            let defines = self
                .class_data
                .get(child)
                .and_then(|data| Self::method_for_lookup_kind(data, method_name, Some(false)))
                .is_some();
            if !defines {
                queue.extend(self.direct_descendants(child));
            }
        }
        found
    }

    /// Writes, for the module methods of `classes` that end in an abstract self call and never
    /// return, the return of the definitions that replace the abstract method. A file snapshot
    /// keeps only its own classes, so the result is kept before the replacing classes go.
    pub(crate) fn settle_abstract_self_call_returns(&mut self, classes: &FxHashSet<Sym>) {
        let mut keys: Vec<(Sym, Sym)> = self.methods_of_classes_in(classes, |key| {
            self.tail_self_call_of(key.0, key.1).is_some()
        });
        keys.sort_unstable_by(|a, b| {
            (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str()))
        });
        let updates: Vec<(Sym, Sym, Type)> = keys
            .into_iter()
            .filter_map(|(class_name, method_name)| {
                let method = self.class_data.get(&class_name).and_then(|data| {
                    Self::method_for_lookup_kind(data, &method_name, Some(false))
                })?;
                let resolved = self.resolve_deferred_refs_for_context(
                    &class_name,
                    false,
                    &method.raw_return_type,
                );
                if resolved != Type::Bot {
                    return None;
                }
                let replaced = self.abstract_self_call_override_return(&class_name, method)?;
                Some((class_name, method_name, replaced))
            })
            .collect();
        if updates.is_empty() {
            return;
        }
        for (class_name, method_name, replaced) in updates {
            self.update_method_return_type_variant(&class_name, &method_name, false, replaced);
            self.settled_abstract_returns
                .insert((class_name, method_name));
        }
        self.invalidate_resolve_cache();
    }

    /// For an instance call of `method_name` on `receiver_class` that lands on a module method
    /// returning only a self call to an abstract method of that module, what the call returns:
    /// Ruby dispatches the self call on the receiver, so it reads the receiver's own definition.
    /// `None` when the receiver has no other definition.
    pub(crate) fn abstract_tail_dispatch(
        &self,
        receiver_class: &str,
        method_name: &str,
    ) -> Option<Type> {
        if self.abstract_methods.is_empty()
            || !self.tail_self_call_names.contains(&Sym::new(method_name))
        {
            return None;
        }
        let (owner, owner_singleton) =
            self.first_method_call_owner_cached(receiver_class, method_name, false)?;
        let owner = Sym::new(owner.as_ref());
        let method_key = (owner, Sym::new(method_name));
        let called = self.tail_self_call_of(owner, method_key.1)?;
        if owner_singleton || !self.is_abstract_method(owner, called) {
            return None;
        }
        let method = self
            .class_data
            .get(&owner)
            .and_then(|data| Self::method_for_lookup_kind(data, method_name, Some(false)))?;
        let returns_only_the_call = self.settled_abstract_returns.contains(&method_key)
            || method.raw_return_type == Type::Bot
            || method.raw_return_type == Type::MethodReturnRef(owner, called);
        if !returns_only_the_call {
            return None;
        }
        let (called_owner, called_singleton) =
            self.first_method_call_owner_cached(receiver_class, called.as_str(), false)?;
        (!called_singleton && called_owner.as_ref() != owner.as_str())
            .then(|| Type::MethodReturnRef(Sym::new(called_owner.as_ref()), called))
    }

    /// Copies what `source` knows about `class_name`'s abstract methods and tail self calls,
    /// for a class merged from it one at a time.
    pub(crate) fn copy_abstract_method_facts_from(
        &mut self,
        source: &TypeRegistry,
        class_name: &str,
    ) {
        let Some((class_key, data)) = source.class_data.get_key_value(class_name) else {
            return;
        };
        for method in data.methods.iter().filter(|method| !method.is_singleton) {
            let Some(loc) = method.loc else {
                continue;
            };
            let key = (*class_key, method.name, loc);
            if source.abstract_methods.contains(&key) {
                self.abstract_methods.insert(key);
            }
            if let Some(called) = source.tail_self_calls.get(&key) {
                self.tail_self_calls.insert(key, *called);
                self.tail_self_call_names.insert(method.name);
            }
            if source
                .settled_abstract_returns
                .contains(&(*class_key, method.name))
            {
                self.settled_abstract_returns
                    .insert((*class_key, method.name));
            }
        }
    }

    /// The return of a module method that never returns only because it ends in a self call to an
    /// abstract method of the module (`raise NotImplementedError`): the union of the definitions in
    /// the classes that mix the module in, which replace it. `None` when no includer defines it.
    pub(crate) fn abstract_self_call_override_return(
        &self,
        module_name: &str,
        method: &MethodDef,
    ) -> Option<Type> {
        let module_key = Sym::new(module_name);
        let called = &self.tail_self_call_of(module_key, method.name)?;
        if method.is_singleton
            || !self
                .class_data
                .get(module_name)
                .is_some_and(|data| data.is_module)
            || !self.is_abstract_method(module_key, *called)
        {
            return None;
        }
        let mut owners: Vec<&str> = Vec::new();
        let mut queue: Vec<&str> = self.direct_descendants(module_name);
        let mut visited: FxHashSet<&str> = FxHashSet::default();
        visited.insert(module_name);
        while let Some(class_name) = queue.pop() {
            if !visited.insert(class_name) {
                continue;
            }
            let Some(data) = self.class_data.get(class_name) else {
                continue;
            };
            if Self::method_for_lookup_kind(data, called.as_str(), Some(false)).is_some() {
                owners.push(class_name);
            } else {
                queue.extend(self.direct_descendants(class_name));
            }
        }
        if owners.is_empty() {
            return None;
        }
        owners.sort_unstable();
        let returns: Vec<Type> = owners
            .into_iter()
            .filter_map(|owner| {
                let data = self.class_data.get(owner)?;
                let definition = Self::method_for_lookup_kind(data, called.as_str(), Some(false))?;
                let resolved = self.resolve_deferred_refs_for_context(
                    owner,
                    false,
                    &definition.raw_return_type,
                );
                Some(if Self::is_concrete_for_global_resolve(&resolved) {
                    resolved
                } else {
                    Type::Untyped
                })
            })
            .collect();
        (!returns.is_empty()).then(|| Type::from_type_vec_preserve_untyped(returns))
    }

    /// Writes `void` for the methods noted by `note_void_when_unknown_return` (of `classes`, or
    /// all) whose returns still render as `untyped`. Runs once returns settle, so a deferred
    /// return that resolves keeps its type, and callers read the `void`.
    pub fn apply_void_when_unknown_returns(&mut self, classes: Option<&[Sym]>) {
        if self.void_when_unknown_returns.is_empty() {
            return;
        }
        let mut candidates: Vec<(Sym, Sym)> = match classes {
            Some(names) => {
                let names: FxHashSet<Sym> = names.iter().copied().collect();
                self.methods_of_classes_in(&names, |key| self.is_void_candidate(key.0, key.1))
            }
            None => {
                let mut keys: Vec<(Sym, Sym)> = self
                    .void_when_unknown_returns
                    .iter()
                    .map(|key| (key.0, key.1))
                    .collect();
                keys.sort_unstable_by(|a, b| {
                    (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str()))
                });
                keys.dedup();
                keys
            }
        };
        // The decisions fill the resolve cache, so they run in a fixed order.
        candidates.sort_unstable_by(|a, b| {
            (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str()))
        });
        // The registry does not change until the writes below, so the decisions share memos.
        let voids: Vec<(Sym, Sym)> = {
            let _memo = ResolutionMemoGuard::enter();
            candidates
                .into_iter()
                .filter(|&(class_name, method_name)| {
                    self.return_stays_unknown(class_name, method_name)
                })
                .collect()
        };
        if voids.is_empty() {
            return;
        }
        for (class_name, method_name) in voids {
            // Callers read the `void` whatever they pass.
            self.forget_param_dependent_return(&class_name, method_name, false);
            self.update_method_return_type_variant(&class_name, &method_name, false, Type::Void);
        }
        self.invalidate_resolve_cache();
    }

    /// Whether `class_name#method_name`, noted by `note_void_when_unknown_return`, still renders
    /// an unknown return, so it is `void` by convention.
    fn return_stays_unknown(&self, class_name: Sym, method_name: Sym) -> bool {
        let Some(method) = self
            .class_data
            .get(&class_name)
            .and_then(|data| Self::method_for_lookup_kind(data, &method_name, Some(false)))
        else {
            return false;
        };
        self.is_void_candidate(class_name, method_name)
            && method.origin.is_user_source()
            && method.attr_ivar.is_none()
            && !method.has_annotation()
            // A `bot` ending in an abstract method renders the replacing definitions.
            && (method.raw_return_type == Type::Bot
                || !Self::is_concrete_for_global_resolve(&method.raw_return_type))
            && self
                .resolve_source_return(&class_name, method, || {
                    let mut params = self.rendered_params(&class_name, method);
                    if method
                        .rbs_method_types
                        .iter()
                        .any(|method_type| method_type.block.is_some())
                    {
                        params.retain(|param| param.kind != ParamKind::Block);
                    }
                    params
                })
                .to_string()
                == "untyped"
    }

    /// The methods of `class_name` that `apply_void_when_unknown_returns` turns into `void` in
    /// this registry, in a stable order. A file's analysis reads them for the classes it loads
    /// from the workspace, so it decides only the classes it uses.
    pub(crate) fn void_when_unknown_methods_of(&self, class_name: &str) -> Vec<Sym> {
        let Some((class_key, data)) = self.class_data.get_key_value(class_name) else {
            return Vec::new();
        };
        let mut methods: Vec<Sym> = data
            .methods
            .iter()
            .filter(|method| {
                !method.is_singleton && self.is_void_candidate(*class_key, method.name)
            })
            .map(|method| method.name)
            .filter(|&method_name| self.return_stays_unknown(*class_key, method_name))
            .collect();
        methods.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        methods.dedup();
        methods
    }

    pub fn resolve_method_return_refs_global(&mut self) {
        let class_names = self.source_method_class_names_unsorted();
        self.resolve_method_return_refs_for_classes(&class_names);
    }

    /// Method returns read while resolving `ty` as the return of `class_name#method_name`.
    /// Run against a frozen registry so cache hits, and so the reads, do not depend on
    /// thread scheduling.
    pub(crate) fn return_type_reads(
        &self,
        class_name: Sym,
        method_name: Sym,
        is_singleton: bool,
        ty: &Type,
    ) -> Vec<(Sym, Sym)> {
        if !Self::global_type_contains_ref(ty) {
            return Vec::new();
        }
        let mut visiting = FxHashSet::default();
        let mut memo = FxHashMap::default();
        visiting.insert((class_name, method_name));
        let _caller_ctx_memo_scope = CallerCtxMemoScope::enter();
        let outer = RETURN_TYPE_READS.with(|cell| cell.borrow_mut().replace(FxHashSet::default()));
        let mut budget = GlobalResolveBudget::new();
        budget.cycle_root = Some((class_name, method_name));
        budget.cycle_root_singleton = Some(is_singleton);
        self.resolve_global_refs(
            class_name.as_str(),
            ty,
            &mut visiting,
            &mut memo,
            0,
            &mut budget,
        );
        let reads =
            RETURN_TYPE_READS.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), outer));
        reads
            .map(|set| set.into_iter().collect())
            .unwrap_or_default()
    }

    fn record_trace_bodies(&self) {
        let bodies = self.class_data.iter().flat_map(|(class_name, data)| {
            data.methods
                .iter()
                .filter(|method| !method.origin.is_rbs_file_source())
                .map(|method| {
                    (
                        *class_name,
                        method.name,
                        method.is_singleton,
                        method.raw_return_type.clone(),
                    )
                })
        });
        crate::trace::record_bodies(bodies);
    }

    /// User-defined classes plus classes reopened by source bodies. Top-level `def`s live on
    /// `Object`, which is not user defined.
    fn source_method_class_names_unsorted(&self) -> Vec<Sym> {
        self.class_data
            .iter()
            .filter(|(_, data)| {
                data.user_defined
                    || data
                        .methods
                        .iter()
                        .any(|method| !method.origin.is_rbs_file_source())
            })
            .map(|(name, _)| *name)
            .collect()
    }

    fn resolve_method_return_refs_for_classes(&mut self, class_names: &[Sym]) {
        use rayon::prelude::*;

        if class_names.is_empty() {
            return;
        }

        // Worklist of method slots whose return type still carries symbolic
        // refs, in deterministic (class list, method index) order.
        let mut pending: Vec<(Sym, usize)> = Vec::new();
        for &class_name in class_names {
            let Some(data) = self.class_data.get(&class_name) else {
                continue;
            };
            for (method_idx, method) in data.methods.iter().enumerate() {
                if Self::global_type_contains_ref(&method.raw_return_type) {
                    pending.push((class_name, method_idx));
                }
            }
        }

        // slot wake: only wakes on the (owner class, method name) return types read by the previous evaluation (only the return type is mutable, everything else is frozen).
        struct SlotWake {
            alive: bool,
            reads: Vec<(Sym, Sym)>,
        }

        let slot_alive = |registry: &Self, class_name: Sym, method_idx: usize| -> bool {
            registry
                .class_data
                .get(&class_name)
                .and_then(|data| data.methods.get(method_idx))
                .is_some_and(|method| Self::global_type_contains_ref(&method.raw_return_type))
        };

        let mut wake: Vec<SlotWake> = pending
            .iter()
            .map(|_| SlotWake {
                alive: true,
                reads: Vec::new(),
            })
            .collect();
        let mut eval_set: Vec<usize> = (0..pending.len()).collect();

        // Jacobi round: evaluate all slots against the registry frozen at round start, then apply in bulk (order-independent fixpoint; the old 8-round cap left deep chains unresolved).
        const ROUND_BACKSTOP: usize = 1024;
        // Below this many slots the rayon fan-out costs more than it saves
        // (LSP display requests resolve a handful of neighborhood classes).
        const PARALLEL_THRESHOLD: usize = 8;
        let round_timing = std::env::var_os("TYDA_RESOLUTION_TIMING").is_some();
        for round in 0..=ROUND_BACKSTOP {
            if round == ROUND_BACKSTOP {
                crate::guard_stats::hit(crate::guard_stats::Guard::ReturnRoundBackstop);
                eprintln!(
                    "tyda: method-return-ref resolution did not settle after {ROUND_BACKSTOP} rounds; leaving remaining refs unresolved"
                );
                break;
            }
            if eval_set.is_empty() {
                break;
            }
            let round_start = std::time::Instant::now();
            type SlotResult = (usize, Option<(Sym, bool, Type)>, Vec<(Sym, Sym)>);
            let evaluate = |&slot: &usize| -> SlotResult {
                let (class_name, method_idx) = pending[slot];
                let Some(method) = self
                    .class_data
                    .get(&class_name)
                    .and_then(|data| data.methods.get(method_idx))
                else {
                    return (slot, None, Vec::new());
                };
                if !Self::global_type_contains_ref(&method.raw_return_type) {
                    return (slot, None, Vec::new());
                }
                let mut visiting = FxHashSet::default();
                let mut memo = FxHashMap::default();
                visiting.insert((class_name, Sym::new(method.name)));
                let _caller_ctx_memo_scope = CallerCtxMemoScope::enter();
                RETURN_TYPE_READS.with(|cell| {
                    *cell.borrow_mut() = Some(FxHashSet::default());
                });
                let mut resolve_budget = GlobalResolveBudget::new();
                resolve_budget.cycle_root = Some((class_name, Sym::new(method.name)));
                resolve_budget.cycle_root_singleton = Some(method.is_singleton);
                let mut resolved = self.resolve_global_refs(
                    class_name.as_str(),
                    &method.raw_return_type,
                    &mut visiting,
                    &mut memo,
                    0,
                    &mut resolve_budget,
                );
                // A slot made only of cycles never returns a value we can see; keep it unknown.
                if resolved == Type::Bot && method.raw_return_type != Type::Bot {
                    resolved = method.raw_return_type.clone();
                }
                let reads: Vec<(Sym, Sym)> = RETURN_TYPE_READS
                    .with(|cell| cell.borrow_mut().take())
                    .map(|set| set.into_iter().collect())
                    .unwrap_or_default();
                let update = (resolved != method.raw_return_type).then_some((
                    method.name,
                    method.is_singleton,
                    resolved,
                ));
                (slot, update, reads)
            };
            // the registry is frozen for the whole round, so attr-reader returns memoize
            // across slots; the next round's writes make the entries stale, hence the reset.
            self.attr_reader_return_cache.clear();
            self.attr_reader_return_cache_enabled
                .store(true, std::sync::atomic::Ordering::Release);
            let results: Vec<SlotResult> = if eval_set.len() >= PARALLEL_THRESHOLD {
                eval_set.par_iter().map(evaluate).collect()
            } else {
                eval_set.iter().map(evaluate).collect()
            };
            self.attr_reader_return_cache_enabled
                .store(false, std::sync::atomic::Ordering::Release);
            let update_count = results
                .iter()
                .filter(|(_, update, _)| update.is_some())
                .count();
            if round_timing {
                eprintln!(
                    "method-return-refs round {round}: evaluated={} updates={} {:.3}s",
                    eval_set.len(),
                    update_count,
                    round_start.elapsed().as_secs_f64()
                );
            }
            let mut updated_keys: FxHashSet<(Sym, Sym)> = FxHashSet::default();
            let mut changed_slots: Vec<usize> = Vec::new();
            for (slot, update, reads) in results {
                wake[slot].reads = reads;
                let Some((method_name, is_singleton, resolved)) = update else {
                    continue;
                };
                let class_name = pending[slot].0;
                updated_keys.insert((class_name, method_name));
                changed_slots.push(slot);
                self.update_method_return_type_variant(
                    class_name.as_str(),
                    &method_name,
                    is_singleton,
                    resolved,
                );
            }
            if updated_keys.is_empty() {
                break;
            }
            for &slot in &changed_slots {
                let (class_name, method_idx) = pending[slot];
                wake[slot].alive = slot_alive(self, class_name, method_idx);
            }
            eval_set = (0..pending.len())
                .filter(|&slot| {
                    let meta = &wake[slot];
                    meta.alive && meta.reads.iter().any(|key| updated_keys.contains(key))
                })
                .collect();
        }
        self.attr_reader_return_cache = AttrReaderReturnCache::default();
    }

    fn global_type_contains_ref(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::IvarRef(..)
            | Type::GlobalVariableRef(..) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::global_type_contains_ref)
            }
            Type::Array(Some(inner)) => Self::global_type_contains_ref(inner),
            Type::Tuple(elems) => elems.iter().any(Self::global_type_contains_ref),
            Type::Hash(Some(k), Some(v)) => {
                Self::global_type_contains_ref(k) || Self::global_type_contains_ref(v)
            }
            Type::Hash(Some(k), None) => Self::global_type_contains_ref(k),
            Type::Hash(None, Some(v)) => Self::global_type_contains_ref(v),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::global_type_contains_ref(&field.value)),
            Type::Proc(proc_type) => Self::global_type_contains_ref(&proc_type.return_type),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::TruthyProjection(subject)
            | Type::FalsyProjection(subject)
            | Type::NonNilProjection(subject)
            | Type::OrWriteReader(subject) => Self::global_type_contains_ref(subject),
            Type::SplatRef(_) => true,
            _ => false,
        }
    }

    /// determines deferred ref types: used to resolve `IvarRef` rendering for synthesized Struct/Data `initialize`/`with`.
    fn type_is_deferred_ref(ty: &Type) -> bool {
        matches!(
            ty,
            Type::IvarRef(_)
                | Type::MethodReturnRef(..)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(..)
                | Type::DeferredSafeNavigation(..)
                | Type::ParamRef(_)
                | Type::KeywordParamRef(_)
                | Type::TruthyProjection(..)
                | Type::FalsyProjection(..)
                | Type::NonNilProjection(..)
                | Type::OrWriteReader(..)
        )
    }

    pub(crate) fn is_concrete_for_global_resolve(ty: &Type) -> bool {
        match ty {
            Type::Integer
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
            | Type::LiteralInteger(_)
            | Type::LiteralFloat(_)
            | Type::LiteralString(_)
            | Type::LiteralSymbol(_)
            | Type::Class(_)
            | Type::Singleton(_)
            | Type::SelfType
            | Type::InstanceType => true,
            // structured Generics are atomically concrete (recursing into args would break compatibility with the old `Class("Base[args]")`).
            Type::Generic { .. } => true,
            Type::Array(None) | Type::Hash(None, None) => true,
            Type::Array(Some(inner)) => Self::is_concrete_for_global_resolve(inner),
            Type::Hash(Some(k), Some(v)) => {
                Self::is_concrete_for_global_resolve(k) && Self::is_concrete_for_global_resolve(v)
            }
            Type::Hash(Some(k), None) => Self::is_concrete_for_global_resolve(k),
            Type::Hash(None, Some(v)) => Self::is_concrete_for_global_resolve(v),
            Type::Union(parts) => parts.iter().all(Self::is_concrete_for_global_resolve),
            Type::Intersection(parts) => parts.iter().all(Self::is_concrete_for_global_resolve),
            Type::Tuple(elems) => elems.iter().all(Self::is_concrete_for_global_resolve),
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::is_concrete_for_global_resolve(&field.value)),
            // A proc whose result is unknown is still a known `Proc` value.
            Type::Proc(proc_type) => {
                proc_type.return_type == Type::Untyped
                    || Self::is_concrete_for_global_resolve(&proc_type.return_type)
            }
            _ => false,
        }
    }

    /// An ivar value that waits on another method, alone or as a union member
    /// (`f ? A.make : nil`).
    pub(super) fn holds_deferred_ivar_value(ty: &Type) -> bool {
        match ty {
            Type::IvarRef(_)
            | Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::BlockYieldRef(..)
            | Type::DeferredSafeNavigation(..) => true,
            Type::Union(parts) => parts.iter().any(Self::holds_deferred_ivar_value),
            _ => false,
        }
    }

    /// Resolves each union member on its own: the context resolver drops an `untyped` member,
    /// but here a member that stays unknown, unresolved, or `bot` (a read cycle through the
    /// reader itself) leaves the whole value unknown.
    pub(super) fn resolve_deferred_ivar_value(
        &self,
        class_name: &str,
        is_singleton: bool,
        ivar: &str,
        ty: &Type,
    ) -> Type {
        let Type::Union(parts) = ty else {
            return self.resolve_deferred_refs_for_context(class_name, is_singleton, ty);
        };
        let mut resolved = Vec::with_capacity(parts.len());
        for part in parts {
            if self.reads_back_own_ivar(class_name, is_singleton, ivar, part) {
                continue;
            }
            let part = if Self::holds_deferred_ivar_value(part) {
                // A call whose receiver stays unresolved (`@locked.dup`) drops that receiver.
                if let Type::ReceiverMethodRef(receiver, _)
                | Type::DeferredSafeNavigation(receiver, _) = part
                    && Self::holds_deferred_ivar_value(receiver)
                    && !Self::is_known_ivar_value(&self.resolve_deferred_refs_for_context(
                        class_name,
                        is_singleton,
                        receiver,
                    ))
                {
                    return Type::Untyped;
                }
                self.resolve_deferred_refs_for_context(class_name, is_singleton, part)
            } else {
                part.clone()
            };
            if !Self::is_known_ivar_value(&part) {
                return Type::Untyped;
            }
            resolved.push(part);
        }
        Type::from_type_vec(resolved)
    }

    /// `LocalEnv.new(@lenv.file_context)` writes back the value this ivar already holds, so
    /// it adds nothing to it.
    fn reads_back_own_ivar(
        &self,
        class_name: &str,
        is_singleton: bool,
        ivar: &str,
        part: &Type,
    ) -> bool {
        let Type::ReceiverMethodRef(receiver, method) = part else {
            return false;
        };
        let receiver = self.resolve_deferred_refs_for_context(class_name, is_singleton, receiver);
        Self::type_to_class_name(&receiver).as_deref() == Some(class_name)
            && matches!(receiver, Type::Class(_)) != is_singleton
            && self
                .attr_ivar_name_through_ancestors(class_name, method.as_str(), is_singleton)
                .as_deref()
                == Some(ivar)
    }

    /// Whether `ty` is a read of `ivar` itself: the ivar, or a self call of its reader.
    fn is_own_ivar_read(
        &self,
        class_name: &str,
        is_singleton: bool,
        ivar: &str,
        ty: &Type,
    ) -> bool {
        match ty {
            Type::IvarRef(name) => name.as_str() == ivar,
            Type::MethodReturnRef(owner, method) => {
                (owner.as_str() == class_name
                    || self.resolve_method_call_owner_ref(owner, method, is_singleton)
                        == self.resolve_method_call_owner_ref(class_name, method, is_singleton))
                    && self
                        .attr_ivar_name_through_ancestors(owner, method.as_str(), is_singleton)
                        .as_deref()
                        == Some(ivar)
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                self.is_own_ivar_read(class_name, is_singleton, ivar, inner)
            }
            _ => false,
        }
    }

    fn type_reads_own_ivar(
        &self,
        class_name: &str,
        is_singleton: bool,
        ivar: &str,
        ty: &Type,
    ) -> bool {
        if self.is_own_ivar_read(class_name, is_singleton, ivar, ty) {
            return true;
        }
        let reads = |inner: &Type| self.type_reads_own_ivar(class_name, is_singleton, ivar, inner);
        match ty {
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(reads)
            }
            Type::Generic { args, .. } => args.iter().any(reads),
            Type::Array(Some(inner))
            | Type::ReceiverMethodRef(inner, _)
            | Type::PatternIndexRef(inner, _)
            | Type::PatternRestRef(inner)
            | Type::PatternTrailingRef(inner, _)
            | Type::BlockYieldRef(inner, _)
            | Type::PatternKeyRef(inner, _)
            | Type::PatternKeyRestRef(inner, _)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => reads(inner),
            Type::Hash(key, value) => {
                key.as_deref().is_some_and(reads) || value.as_deref().is_some_and(reads)
            }
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => reads(receiver) || reads(result),
            Type::Record(fields) => fields.iter().any(|field| reads(&field.value)),
            Type::Proc(proc_type) => reads(&proc_type.return_type),
            _ => false,
        }
    }

    /// Whether a member of the stored value of `ivar` reads the ivar again below the union
    /// level (`@h = h.dup`). A read at the union level (`@h = h || {}`) adds nothing instead.
    fn ivar_value_nests_own_reader(
        &self,
        class_name: &str,
        is_singleton: bool,
        ivar: &str,
        value: &Type,
    ) -> bool {
        let nests = |part: &Type| {
            !self.is_own_ivar_read(class_name, is_singleton, ivar, part)
                && self.type_reads_own_ivar(class_name, is_singleton, ivar, part)
        };
        match value {
            Type::Union(parts) => parts.iter().any(nests),
            other => nests(other),
        }
    }

    fn is_known_ivar_value(ty: &Type) -> bool {
        let unknown = match ty {
            Type::Untyped | Type::Bot => true,
            Type::Union(members) => members.contains(&Type::Untyped),
            _ => false,
        };
        !unknown && !Self::holds_deferred_ivar_value(ty)
    }

    fn is_resolved_attr_return_type(ty: &Type) -> bool {
        match ty {
            Type::Untyped => true,
            Type::Array(Some(inner)) => Self::is_resolved_attr_return_type(inner),
            Type::Hash(Some(key), Some(value)) => {
                Self::is_resolved_attr_return_type(key) && Self::is_resolved_attr_return_type(value)
            }
            Type::Hash(Some(key), None) => Self::is_resolved_attr_return_type(key),
            Type::Hash(None, Some(value)) => Self::is_resolved_attr_return_type(value),
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().all(Self::is_resolved_attr_return_type)
            }
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::is_resolved_attr_return_type(&field.value)),
            Type::Proc(proc_type) => Self::is_resolved_attr_return_type(&proc_type.return_type),
            _ => Self::is_concrete_for_global_resolve(ty),
        }
    }

    fn deferred_receiver_method_ref(
        original_receiver: &Type,
        resolved_receiver: Type,
        method_name: Sym,
    ) -> Type {
        let receiver = if Self::global_type_contains_ref(original_receiver) {
            original_receiver.clone()
        } else {
            resolved_receiver
        };
        Type::ReceiverMethodRef(Box::new(receiver), method_name)
    }

    fn resolve_global_refs(
        &self,
        context_class: &str,
        ty: &Type,
        visiting: &mut FxHashSet<(Sym, Sym)>,
        memo: &mut FxHashMap<Sym, FxHashMap<Type, Type>>,
        depth: usize,
        budget: &mut GlobalResolveBudget,
    ) -> Type {
        if budget.is_exhausted() {
            return Type::Untyped;
        }
        if !Self::global_type_contains_ref(ty) {
            return ty.clone();
        }
        if depth >= Self::GLOBAL_REF_MAX_DEPTH {
            crate::guard_stats::hit(crate::guard_stats::Guard::GlobalRefDepth);
            budget.cycle_cuts += 1;
            return ty.clone();
        }
        if !budget.consume() {
            return Type::Untyped;
        }
        let return_position = budget.nesting == 0;
        // keyed per context so the type probes by reference: building a `(Sym, Type)`
        // key would deep-clone `ty` on every lookup, which outweighs the memo on wide unions.
        let context_key = Sym::new(context_class);
        if let Some(cached) = memo.get(&context_key).and_then(|slot| slot.get(ty)) {
            return cached.clone();
        }
        // A receiver call sits where its result goes; only its receiver is enclosed.
        let encloses = !matches!(
            ty,
            Type::Union(_)
                | Type::MethodReturnRef(..)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(..)
        );
        if encloses {
            budget.nesting += 1;
        }
        let cuts_before = budget.cycle_cuts;
        let resolved =
            self.resolve_global_ref_node(context_class, ty, visiting, memo, depth, budget);
        if encloses {
            budget.nesting -= 1;
        }
        if budget.is_exhausted() {
            return Type::Untyped;
        }
        // A return-position result can drop the cycle back to the root slot, so it is shared
        // only when no cycle was cut while computing it.
        let position_independent = !return_position || budget.cycle_cuts == cuts_before;
        if position_independent && Self::is_concrete_for_global_resolve(&resolved) {
            memo.entry(context_key)
                .or_default()
                .insert(ty.clone(), resolved.clone());
        }
        resolved
    }

    /// The result of `method_name` called on a receiver of `receiver_class`, with the
    /// method's own return resolved in that class.
    #[allow(clippy::too_many_arguments)]
    fn resolve_receiver_hop(
        &self,
        receiver_type: &Type,
        resolved_receiver: Type,
        receiver_class: &str,
        method_name: Sym,
        prefer_singleton: bool,
        visiting: &mut FxHashSet<(Sym, Sym)>,
        memo: &mut FxHashMap<Sym, FxHashMap<Type, Type>>,
        depth: usize,
        budget: &mut GlobalResolveBudget,
    ) -> Type {
        let ret = if self.argless_overloads_disagree(receiver_class, &method_name, prefer_singleton)
        {
            None
        } else if let Some(dispatched) = (!prefer_singleton)
            .then(|| self.abstract_tail_dispatch(receiver_class, &method_name))
            .flatten()
        {
            Some(dispatched)
        } else {
            self.lookup_method_return_type_direct(receiver_class, &method_name)
                .or_else(|| {
                    self.lookup_method_return_type_with_hint(
                        receiver_class,
                        &method_name,
                        prefer_singleton,
                    )
                })
        };
        if let Some(ret) = ret {
            let resolved =
                self.resolve_global_refs(receiver_class, &ret, visiting, memo, depth + 1, budget);
            if budget.is_exhausted() {
                return Type::Untyped;
            }
            // even on the deferred path, resolve `instance` to the receiver's instance type (prevents collapsing to the owner).
            let resolved = Self::deferred_self_return(&resolved, &resolved_receiver);
            let resolved =
                Self::keep_receiver_type_arguments(resolved, &resolved_receiver, &method_name);
            let resolved = if prefer_singleton {
                resolved
            } else {
                self.column_type_under_untyped_override(receiver_class, &method_name, resolved)
            };
            if Self::is_concrete_for_global_resolve(&resolved) {
                resolved
            } else if let Some(ivar_ty) =
                self.resolve_attr_reader_return_type(receiver_class, &method_name, prefer_singleton)
            {
                ivar_ty
            } else {
                Self::deferred_receiver_method_ref(receiver_type, resolved_receiver, method_name)
            }
        } else if let Some(ivar_ty) =
            self.resolve_attr_reader_return_type(receiver_class, &method_name, prefer_singleton)
        {
            ivar_ty
        } else if let Some(stdlib_ret) =
            stdlib_returns::stdlib_receiver_method_return(&resolved_receiver, method_name.as_str())
        {
            // stdlib on the deferred path: a pure table of return-invariant entries only (no lazy loader).
            stdlib_ret
        } else {
            Self::deferred_receiver_method_ref(receiver_type, resolved_receiver, method_name)
        }
    }

    /// Names the method a receiver call lands on by its owner, so calls through a subclass
    /// and through the defining class are the same hop.
    fn receiver_hop_key(
        &self,
        receiver_class: &str,
        method_name: Sym,
        prefer_singleton: bool,
    ) -> (Sym, Sym, bool) {
        match self.first_method_call_owner_cached(receiver_class, &method_name, prefer_singleton) {
            Some((owner, is_singleton)) => (Sym::new(owner.as_ref()), method_name, is_singleton),
            None => (Sym::new(receiver_class), method_name, prefer_singleton),
        }
    }

    fn resolve_global_ref_node(
        &self,
        context_class: &str,
        ty: &Type,
        visiting: &mut FxHashSet<(Sym, Sym)>,
        memo: &mut FxHashMap<Sym, FxHashMap<Type, Type>>,
        depth: usize,
        budget: &mut GlobalResolveBudget,
    ) -> Type {
        match ty {
            Type::GlobalVariableRef(name) => {
                // globals don't depend on class context. Resolves to the type accumulated program-wide.
                self.lookup_global_variable_type(name)
                    .unwrap_or(Type::Untyped)
            }
            Type::IvarRef(ivar_name) => {
                let key = (Sym::new(context_class), *ivar_name);
                if visiting.contains(&key) {
                    budget.cycle_cuts += 1;
                    ty.clone()
                } else {
                    visiting.insert(key);
                    let ivar_type = self.lookup_ivar_type_for_reader(context_class, ivar_name);
                    let result = match ivar_type {
                        Some(Type::Untyped)
                        | None
                        | Some(Type::ParamRef(_))
                        | Some(Type::KeywordParamRef(_)) => {
                            let from_init =
                                self.infer_attr_type_from_initialize(context_class, ivar_name);
                            match from_init {
                                Some(ref t) if Self::is_concrete_for_global_resolve(t) => t.clone(),
                                _ => ty.clone(),
                            }
                        }
                        Some(ref resolved) if Self::is_concrete_for_global_resolve(resolved) => {
                            resolved.clone()
                        }
                        Some(resolved) => self.resolve_global_refs(
                            context_class,
                            &resolved,
                            visiting,
                            memo,
                            depth + 1,
                            budget,
                        ),
                    };
                    visiting.remove(&key);
                    result
                }
            }
            Type::MethodReturnRef(class_name, method_name) => {
                if visiting.contains(&(*class_name, *method_name)) {
                    if budget.nesting == 0 && budget.cycle_root == Some((*class_name, *method_name))
                    {
                        // `x = C | x` has least solution `C`: the back edge is the union identity.
                        budget.cycle_cuts += 1;
                        return Type::Bot;
                    }
                    // Record the cycle partner: if it resolves through some
                    // other path later, this slot must be re-evaluated.
                    note_return_type_read(*class_name, *method_name);
                    budget.cycle_cuts += 1;
                    ty.clone()
                } else {
                    let ret = self
                        .lookup_method_return_type_direct_sym(*class_name, *method_name)
                        .or_else(|| {
                            self.lookup_argless_receiver_return(class_name, method_name, false)
                        });
                    if let Some(ret) = ret {
                        visiting.insert((*class_name, *method_name));
                        let resolved = self.resolve_global_refs(
                            class_name,
                            &ret,
                            visiting,
                            memo,
                            depth + 1,
                            budget,
                        );
                        visiting.remove(&(*class_name, *method_name));
                        let resolved = self.column_type_under_untyped_override(
                            class_name,
                            method_name,
                            resolved,
                        );
                        if Self::is_concrete_for_global_resolve(&resolved) {
                            return self.bind_instance_outside_ref_class(
                                context_class,
                                class_name,
                                resolved,
                            );
                        }
                    }
                    // A module's self call that the module cannot answer alone is answered
                    // by the class running the method.
                    if let Some((_, receiver_class)) =
                        self.module_body_receiver(class_name.as_str(), false, context_class)
                        && self.has_instance_ancestor(context_class, class_name.as_str())
                    {
                        let on_receiver = Type::MethodReturnRef(receiver_class, *method_name);
                        let resolved = self.resolve_global_refs(
                            context_class,
                            &on_receiver,
                            visiting,
                            memo,
                            depth + 1,
                            budget,
                        );
                        if Self::is_concrete_for_global_resolve(&resolved) {
                            return resolved;
                        }
                    }
                    ty.clone()
                }
            }
            // The callee's block return reads this call's own block, which the round-based
            // resolution of method returns does not track.
            Type::BlockCallRef(call, block) if !self.call_reads_own_block(call) => {
                if let Type::ReceiverMethodRef(receiver, method_name) = &**call {
                    let receiver = self.resolve_global_refs(
                        context_class,
                        receiver,
                        visiting,
                        memo,
                        depth + 1,
                        budget,
                    );
                    if let Some(result) =
                        self.active_record_block_call_return(&receiver, method_name.as_str())
                    {
                        return result;
                    }
                }
                let resolved = self.resolve_global_refs(
                    context_class,
                    call,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                // Until the call resolves, it stays a block call: its receiver may still turn out
                // to be a relation whose block form differs (`rel.order(:id).find_each { }`).
                if matches!(resolved, Type::ReceiverMethodRef(..)) {
                    Type::BlockCallRef(Box::new(resolved), block.clone())
                } else {
                    resolved
                }
            }
            Type::BlockCallRef(..) => {
                let singleton = budget.cycle_root_singleton.unwrap_or(false);
                let resolved = self.resolve_deferred_refs_for_context(context_class, singleton, ty);
                if Self::is_concrete_for_global_resolve(&resolved) {
                    resolved
                } else {
                    ty.clone()
                }
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                if let Some(module) = ty.module_self_class_owner() {
                    // A module's own return keeps the call, so each class that mixes the
                    // module in reads its own class from it.
                    return match self.module_self_class_in(module, context_class) {
                        module_self_class::ModuleSelfClass::Receiver(class) => class,
                        module_self_class::ModuleSelfClass::MixedIn { .. } => ty.clone(),
                    };
                }
                budget.nesting += 1;
                let resolved_receiver = self.resolve_global_refs(
                    context_class,
                    receiver_type,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                budget.nesting -= 1;
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                // union receiver: only produce a union return type once all members are concretized, otherwise keep the ref (prevents incorrect concretization).
                if let Type::Union(members) = &resolved_receiver {
                    let mut resolved_members: Vec<Type> = Vec::with_capacity(members.len());
                    let mut all_concrete = true;
                    for member in members.iter() {
                        if *member == Type::Untyped {
                            resolved_members.push(Type::Untyped);
                            continue;
                        }
                        let member_ref =
                            Type::ReceiverMethodRef(Box::new(member.clone()), *method_name);
                        let resolved_member = self.resolve_global_refs(
                            context_class,
                            &member_ref,
                            visiting,
                            memo,
                            depth + 1,
                            budget,
                        );
                        if budget.is_exhausted() {
                            return Type::Untyped;
                        }
                        if Self::is_concrete_for_global_resolve(&resolved_member) {
                            resolved_members.push(resolved_member);
                        } else {
                            all_concrete = false;
                            break;
                        }
                    }
                    if all_concrete {
                        Type::from_type_vec_preserve_untyped(resolved_members)
                    } else {
                        Self::deferred_receiver_method_ref(
                            receiver_type,
                            resolved_receiver,
                            *method_name,
                        )
                    }
                } else if let Some(receiver_class) = Self::type_to_class_name(&resolved_receiver) {
                    let prefer_singleton = matches!(resolved_receiver, Type::Singleton(_));
                    let hop =
                        self.receiver_hop_key(&receiver_class, *method_name, prefer_singleton);
                    let reenters_root = budget.is_cycle_root(hop);
                    if reenters_root && budget.nesting == 0 {
                        // `x = C | recv.x` with `recv` of the same class: the back edge adds nothing.
                        budget.cycle_cuts += 1;
                        return Type::Bot;
                    }
                    if reenters_root || !budget.receiver_hops.insert(hop) {
                        budget.cycle_cuts += 1;
                        note_return_type_read(hop.0, hop.1);
                        return Self::deferred_receiver_method_ref(
                            receiver_type,
                            resolved_receiver,
                            *method_name,
                        );
                    }
                    let resolved = self.resolve_receiver_hop(
                        receiver_type,
                        resolved_receiver,
                        &receiver_class,
                        *method_name,
                        prefer_singleton,
                        visiting,
                        memo,
                        depth,
                        budget,
                    );
                    budget.receiver_hops.remove(&hop);
                    resolved
                } else {
                    Self::deferred_receiver_method_ref(
                        receiver_type,
                        resolved_receiver,
                        *method_name,
                    )
                }
            }
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                let resolved = Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_global_refs(context_class, part, visiting, memo, depth + 1, budget)
                });
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                resolved
            }
            // a no-progress container is returned as-is without re-normalizing (avoids sort/dedup CPU cost dominating every round for blocked slots).
            Type::Union(parts) => {
                let mut resolved = Vec::with_capacity(parts.len());
                for part in parts {
                    resolved.push(self.resolve_global_refs(
                        context_class,
                        part,
                        visiting,
                        memo,
                        depth + 1,
                        budget,
                    ));
                    if budget.is_exhausted() {
                        return Type::Untyped;
                    }
                }
                if resolved == *parts {
                    ty.clone()
                } else if resolved
                    .iter()
                    .zip(parts.iter())
                    .any(|(r, p)| *r == Type::Untyped && *p != Type::Untyped)
                {
                    // a member resolved to untyped counts as no-progress (`from_type_vec` drops untyped, which would incorrectly narrow `untyped|nil`->`nil`).
                    ty.clone()
                } else {
                    Type::from_type_vec_preserve_untyped(resolved)
                }
            }
            Type::Intersection(parts) => {
                let mut resolved = Vec::with_capacity(parts.len());
                for part in parts {
                    resolved.push(self.resolve_global_refs(
                        context_class,
                        part,
                        visiting,
                        memo,
                        depth + 1,
                        budget,
                    ));
                    if budget.is_exhausted() {
                        return Type::Untyped;
                    }
                }
                if resolved == *parts {
                    ty.clone()
                } else {
                    Type::Intersection(resolved)
                }
            }
            Type::Array(Some(inner)) => {
                let resolved = self.resolve_global_refs(
                    context_class,
                    inner,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if resolved == **inner {
                    ty.clone()
                } else {
                    Type::Array(Some(Box::new(resolved)))
                }
            }
            Type::Hash(Some(key), Some(value)) => {
                let resolved_key =
                    self.resolve_global_refs(context_class, key, visiting, memo, depth + 1, budget);
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                let resolved_value = self.resolve_global_refs(
                    context_class,
                    value,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if resolved_key == **key && resolved_value == **value {
                    ty.clone()
                } else {
                    Type::Hash(Some(Box::new(resolved_key)), Some(Box::new(resolved_value)))
                }
            }
            Type::Hash(Some(key), None) => {
                let resolved =
                    self.resolve_global_refs(context_class, key, visiting, memo, depth + 1, budget);
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if resolved == **key {
                    ty.clone()
                } else {
                    Type::Hash(Some(Box::new(resolved)), None)
                }
            }
            Type::Hash(None, Some(value)) => {
                let resolved = self.resolve_global_refs(
                    context_class,
                    value,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if resolved == **value {
                    ty.clone()
                } else {
                    Type::Hash(None, Some(Box::new(resolved)))
                }
            }
            Type::Record(fields) => {
                let mut resolved = Vec::with_capacity(fields.len());
                for field in fields {
                    resolved.push(RecordField {
                        key: field.key.clone(),
                        value: self.resolve_global_refs(
                            context_class,
                            &field.value,
                            visiting,
                            memo,
                            depth + 1,
                            budget,
                        ),
                        optional: field.optional,
                    });
                    if budget.is_exhausted() {
                        return Type::Untyped;
                    }
                }
                if resolved == *fields {
                    ty.clone()
                } else {
                    Type::Record(resolved)
                }
            }
            Type::Tuple(elems) => {
                let mut resolved = Vec::with_capacity(elems.len());
                for elem in elems {
                    resolved.push(self.resolve_global_refs(
                        context_class,
                        elem,
                        visiting,
                        memo,
                        depth + 1,
                        budget,
                    ));
                    if budget.is_exhausted() {
                        return Type::Untyped;
                    }
                }
                if resolved == *elems {
                    ty.clone()
                } else {
                    Type::Tuple(resolved)
                }
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                self.resolve_global_refs(
                    context_class,
                    return_type,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                )
            }))),
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = self.resolve_global_refs(
                    context_class,
                    subject,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if Self::global_type_contains_ref(&resolved_subject) {
                    Type::PatternIndexRef(Box::new(resolved_subject), *index)
                } else {
                    Self::resolve_pattern_index_ref(&resolved_subject, *index)
                }
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = self.resolve_global_refs(
                    context_class,
                    subject,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if Self::global_type_contains_ref(&resolved_subject) {
                    Type::PatternRestRef(Box::new(resolved_subject))
                } else {
                    Self::resolve_pattern_rest_ref(&resolved_subject)
                }
            }
            Type::SplatRef(subject) => {
                let resolved_subject = self.resolve_global_refs(
                    context_class,
                    subject,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if Self::global_type_contains_ref(&resolved_subject) {
                    Type::SplatRef(Box::new(resolved_subject))
                } else {
                    self.resolve_splat_parts(&resolved_subject)
                }
            }
            Type::BlockYieldRef(call, spread) => {
                let resolved = Type::block_yield_with_receiver(call, *spread, |receiver| {
                    self.resolve_global_refs(
                        context_class,
                        receiver,
                        visiting,
                        memo,
                        depth + 1,
                        budget,
                    )
                });
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                self.resolve_block_yield_with_known_receiver(resolved)
            }
            Type::PatternTrailingRef(subject, from_end) => {
                let resolved_subject = self.resolve_global_refs(
                    context_class,
                    subject,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if Self::global_type_contains_ref(&resolved_subject) {
                    Type::PatternTrailingRef(Box::new(resolved_subject), *from_end)
                } else {
                    Self::resolve_pattern_trailing_ref(&resolved_subject, *from_end)
                }
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = self.resolve_global_refs(
                    context_class,
                    subject,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if Self::global_type_contains_ref(&resolved_subject) {
                    Type::PatternKeyRef(Box::new(resolved_subject), key.clone())
                } else {
                    Self::resolve_pattern_key_ref(&resolved_subject, key)
                }
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = self.resolve_global_refs(
                    context_class,
                    subject,
                    visiting,
                    memo,
                    depth + 1,
                    budget,
                );
                if budget.is_exhausted() {
                    return Type::Untyped;
                }
                if Self::global_type_contains_ref(&resolved_subject) {
                    Type::PatternKeyRestRef(Box::new(resolved_subject), matched_keys.clone())
                } else {
                    Self::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
                }
            }
            _ => ty.clone(),
        }
    }

    fn resolve_param_refs_from_resolved(&self, ty: &Type, params: &[Param]) -> Type {
        let Some(_guard) = ResolveDepthGuard::enter() else {
            return Type::Untyped;
        };
        match ty {
            Type::KeywordParamRef(name) => params
                .iter()
                .find(|p| &p.name == name)
                .map(|p| p.param_type.clone().widen())
                .unwrap_or(Type::Untyped),
            Type::ParamRef(idx) => {
                let mut pos_idx = 0;
                for p in params {
                    if matches!(
                        p.kind,
                        ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                    ) {
                        if pos_idx == *idx {
                            return p.param_type.clone().widen();
                        }
                        pos_idx += 1;
                    }
                }
                Type::Untyped
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver =
                    self.resolve_param_refs_from_resolved(receiver_type, params);
                if let Some(cls) = Self::type_to_class_name(&resolved_receiver) {
                    let prefer_singleton = matches!(resolved_receiver, Type::Singleton(_));
                    let ret = self
                        .lookup_argless_receiver_return(&cls, method_name, prefer_singleton)
                        .unwrap_or(Type::Untyped);
                    let ret = Self::deferred_self_return(&ret, &resolved_receiver);
                    self.resolve_deferred_refs(&cls, &ret)
                } else if let Type::Union(parts) = &resolved_receiver {
                    let mut resolved_parts: Vec<Type> = Vec::new();
                    for part in parts {
                        if *part == Type::Untyped {
                            resolved_parts.push(Type::Untyped);
                        } else if let Some(cls) = Self::type_to_class_name(part) {
                            let prefer_singleton = matches!(part, Type::Singleton(_));
                            let ret = self
                                .lookup_argless_receiver_return(&cls, method_name, prefer_singleton)
                                .unwrap_or(Type::Untyped);
                            let ret = Self::substitute_self_type(&ret, part);
                            let resolved = self.resolve_deferred_refs(&cls, &ret);
                            if resolved != Type::Untyped {
                                resolved_parts.push(resolved);
                            }
                        }
                    }
                    if resolved_parts.is_empty() {
                        Type::Untyped
                    } else {
                        // don't drop untyped contained in a member's resolution result
                        // (otherwise `nil | untyped` narrows to `nil`, giving the wrong concrete type).
                        Type::from_type_vec_preserve_untyped(resolved_parts)
                    }
                } else {
                    Type::Untyped
                }
            }
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(self.resolve_param_refs_from_resolved(block, params)),
            ),
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_param_refs_from_resolved(part, params)
                })
            }
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = self.resolve_param_refs_from_resolved(subject, params);
                Self::resolve_pattern_index_ref(&resolved_subject, *index)
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = self.resolve_param_refs_from_resolved(subject, params);
                Self::resolve_pattern_rest_ref(&resolved_subject)
            }
            Type::SplatRef(subject) => {
                let resolved_subject = self.resolve_param_refs_from_resolved(subject, params);
                self.resolve_splat_parts(&resolved_subject)
            }
            Type::PatternTrailingRef(subject, from_end) => {
                let resolved_subject = self.resolve_param_refs_from_resolved(subject, params);
                Self::resolve_pattern_trailing_ref(&resolved_subject, *from_end)
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = self.resolve_param_refs_from_resolved(subject, params);
                Self::resolve_pattern_key_ref(&resolved_subject, key)
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = self.resolve_param_refs_from_resolved(subject, params);
                Self::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
            }
            Type::BlockYieldRef(call, spread) => {
                Type::block_yield_with_receiver(call, *spread, |receiver| {
                    self.resolve_param_refs_from_resolved(receiver, params)
                })
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| self.resolve_param_refs_from_resolved(t, params))
                    .collect();
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|t| self.resolve_param_refs_from_resolved(t, params))
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                self.resolve_param_refs_from_resolved(inner, params),
            ))),
            Type::Hash(Some(k), Some(v)) => Type::Hash(
                Some(Box::new(self.resolve_param_refs_from_resolved(k, params))),
                Some(Box::new(self.resolve_param_refs_from_resolved(v, params))),
            ),
            Type::Hash(Some(k), None) => Type::Hash(
                Some(Box::new(self.resolve_param_refs_from_resolved(k, params))),
                None,
            ),
            Type::Hash(None, Some(v)) => Type::Hash(
                None,
                Some(Box::new(self.resolve_param_refs_from_resolved(v, params))),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|t| self.resolve_param_refs_from_resolved(t, params))
                    .collect(),
            ),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args
                    .iter()
                    .map(|t| self.resolve_param_refs_from_resolved(t, params))
                    .collect(),
            },
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_param_refs_from_resolved(&field.value, params),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                self.resolve_param_refs_from_resolved(return_type, params)
            }))),
            Type::TruthyProjection(inner) | Type::FalsyProjection(inner) => {
                let resolved_inner = self.resolve_param_refs_from_resolved(inner, params);
                let projection = if matches!(ty, Type::TruthyProjection(_)) {
                    Type::project_truthy(&resolved_inner)
                } else {
                    Type::project_falsy(&resolved_inner)
                };
                projection.unwrap_or(Type::Bot)
            }
            Type::NonNilProjection(inner) => {
                let resolved_inner = self.resolve_param_refs_from_resolved(inner, params);
                Type::project_non_nil(&resolved_inner)
            }
            Type::OrWriteReader(inner) => {
                let resolved_inner = self.resolve_param_refs_from_resolved(inner, params);
                Type::project_or_write_reader(&resolved_inner).unwrap_or(Type::Bot)
            }
            _ => ty.clone(),
        }
    }

    fn resolve_deferred_refs(&self, class_name: &str, ty: &Type) -> Type {
        self.resolve_deferred_refs_for_context(class_name, false, ty)
    }

    /// Same result as `resolve_deferred_refs_for_context`, but a ref-free input is handed
    /// straight back instead of being deep-cloned (the common case on the render path).
    pub(super) fn resolve_deferred_refs_for_context_owned(
        &self,
        class_name: &str,
        singleton_context: bool,
        ty: Type,
    ) -> Type {
        if !Self::type_needs_deferred_resolution(&ty) {
            return ty;
        }
        self.resolve_deferred_refs_for_context(class_name, singleton_context, &ty)
    }

    pub(crate) fn type_needs_deferred_resolution(ty: &Type) -> bool {
        Self::type_needs_deferred_resolution_depth(ty, 0)
    }

    fn type_needs_deferred_resolution_depth(ty: &Type, depth: usize) -> bool {
        if depth >= Self::DEFERRED_REF_MAX_DEPTH {
            crate::guard_stats::hit(crate::guard_stats::Guard::DeferredRefDepth);
            return true;
        }
        match ty {
            Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::PatternIndexRef(..)
            | Type::PatternRestRef(..)
            | Type::PatternTrailingRef(..)
            | Type::BlockYieldRef(..)
            | Type::PatternKeyRef(..)
            | Type::PatternKeyRestRef(..)
            | Type::TruthyProjection(..)
            | Type::FalsyProjection(..)
            | Type::NonNilProjection(..)
            | Type::OrWriteReader(..)
            | Type::SplatRef(_) => true,
            Type::Union(parts) | Type::Intersection(parts) => parts
                .iter()
                .any(|part| Self::type_needs_deferred_resolution_depth(part, depth + 1)),
            Type::Array(Some(inner)) => {
                Self::type_needs_deferred_resolution_depth(inner, depth + 1)
            }
            Type::Hash(Some(k), Some(v)) => {
                Self::type_needs_deferred_resolution_depth(k, depth + 1)
                    || Self::type_needs_deferred_resolution_depth(v, depth + 1)
            }
            Type::Hash(Some(k), None) => Self::type_needs_deferred_resolution_depth(k, depth + 1),
            Type::Hash(None, Some(v)) => Self::type_needs_deferred_resolution_depth(v, depth + 1),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_needs_deferred_resolution_depth(&field.value, depth + 1)),
            Type::Proc(proc_type) => {
                Self::type_needs_deferred_resolution_depth(&proc_type.return_type, depth + 1)
            }
            Type::Tuple(elems) => elems
                .iter()
                .any(|elem| Self::type_needs_deferred_resolution_depth(elem, depth + 1)),
            _ => false,
        }
    }

    /// A deferred call keeps no arguments and may have written to the tuple, so `self` is only known
    /// to be an array of it.
    pub(crate) fn deferred_self_return(ret: &Type, receiver: &Type) -> Type {
        match receiver {
            Type::Tuple(_) => {
                Self::substitute_self_type(ret, &receiver.clone().widen_tuple_to_array())
            }
            _ => Self::substitute_self_type(ret, receiver),
        }
    }

    /// substitute `self`/`[self]` with the receiver (turns a concern's `Relation[self]` into the includer).
    pub fn substitute_self_type_pub(ty: &Type, receiver_type: &Type) -> Type {
        Self::substitute_self_type(ty, receiver_type)
    }

    pub(crate) fn resolve_deferred_refs_for_context(
        &self,
        class_name: &str,
        singleton_context: bool,
        ty: &Type,
    ) -> Type {
        if !Self::type_needs_deferred_resolution(ty) {
            return ty.clone();
        }
        let Some(_guard) = ResolveDepthGuard::enter() else {
            return Type::Untyped;
        };
        let hop_key = DEFERRED_HOP_MEMO.with(|cell| {
            cell.borrow().is_some().then(|| {
                Arc::new(DeferredKey::new(
                    self.shared_name(class_name),
                    singleton_context,
                    ty.clone(),
                ))
            })
        });
        if let Some(key) = &hop_key {
            let hit = DEFERRED_HOP_MEMO.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .and_then(|memo| memo.get(key).cloned())
            });
            if let Some(hit) = hit {
                return hit;
            }
        }
        let mut memo = FxHashMap::default();
        let mut visiting = DeferredVisiting::default();
        let resolved = self.resolve_deferred_refs_depth(
            class_name,
            singleton_context,
            ty,
            0,
            &mut memo,
            &mut visiting,
        );
        if let Some(key) = hop_key {
            DEFERRED_HOP_MEMO.with(|cell| {
                if let Some(memo) = cell.borrow_mut().as_mut() {
                    memo.insert(key, resolved.clone());
                }
            });
        }
        resolved
    }

    /// deferred-ref memo gate: huge unions are unsuitable as memo keys (expensive clone/hash); cycles always go through leaf refs, so containers can skip `visiting`.
    fn type_is_memo_small(ty: &Type, budget: &mut usize) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        match ty {
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => parts
                .iter()
                .all(|part| Self::type_is_memo_small(part, budget)),
            Type::Array(Some(inner)) => Self::type_is_memo_small(inner, budget),
            Type::Hash(key, value) => {
                key.as_deref()
                    .is_none_or(|key| Self::type_is_memo_small(key, budget))
                    && value
                        .as_deref()
                        .is_none_or(|value| Self::type_is_memo_small(value, budget))
            }
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::type_is_memo_small(&field.value, budget)),
            Type::Proc(proc_type) => Self::type_is_memo_small(&proc_type.return_type, budget),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::SplatRef(subject) => Self::type_is_memo_small(subject, budget),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_is_memo_small(receiver, budget)
                    && Self::type_is_memo_small(result, budget)
            }
            _ => true,
        }
    }

    fn resolve_deferred_refs_depth(
        &self,
        class_name: &str,
        singleton_context: bool,
        ty: &Type,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        let entering_call = visiting.entering_call.take();
        if depth >= Self::DEFERRED_REF_MAX_DEPTH {
            crate::guard_stats::hit(crate::guard_stats::Guard::DeferredRefDepth);
            return Type::Untyped;
        }
        if !Self::type_needs_deferred_resolution_depth(ty, depth) {
            return ty.clone();
        }
        let mut memo_budget = 48usize;
        let key = Self::type_is_memo_small(ty, &mut memo_budget).then(|| {
            Arc::new(DeferredKey::new(
                self.shared_name(class_name),
                singleton_context,
                ty.clone(),
            ))
        });
        if let Some(key) = &key {
            if let Some(resolved) = memo.get(key) {
                return resolved.clone();
            }
            if let Some(back_edges) = visiting.active.get_mut(key) {
                // A call of the method whose return is being resolved stays a reference: that
                // resolution drops it in return position.
                if let Some(call) = entering_call {
                    back_edges.push(call.clone());
                    visiting.back_edges += 1;
                    return call;
                }
                // A method-return cycle stays a reference: the enclosing resolution of the same
                // method drops it in return position (see `without_return_position_self_ref`).
                let method_return_cycle = match ty {
                    Type::MethodReturnRef(..) | Type::BlockCallRef(..) => true,
                    Type::Union(parts) => parts.iter().any(|part| {
                        matches!(part, Type::MethodReturnRef(..) | Type::BlockCallRef(..))
                    }),
                    _ => false,
                };
                return if method_return_cycle {
                    ty.clone()
                } else {
                    Type::Untyped
                };
            }
            visiting.active.insert(Arc::clone(key), Vec::new());
        }
        let back_edges_before = visiting.back_edges;
        // Every exit of the node must leave `visiting`; a stale entry looks like a cycle later.
        let resolved = self.resolve_deferred_ref_node(
            class_name,
            singleton_context,
            ty,
            depth,
            memo,
            visiting,
        );
        let Some(key) = key else {
            return resolved;
        };
        let own_back_edges = visiting.active.remove(&key).unwrap_or_default();
        let resolved = own_back_edges.iter().fold(resolved, |resolved, call| {
            // A back edge left inside a container would make the type contain itself, so it
            // reads as `untyped` there.
            Self::without_return_position_self_ref(resolved, call).replacing(call, &Type::Untyped)
        });
        // A result that still refers to an enclosing resolution is only valid inside it.
        if visiting.back_edges - back_edges_before == own_back_edges.len() {
            memo.insert(key, resolved.clone());
        }
        resolved
    }

    /// For a return merged over its callers' arguments: the unmerged return and the parameters
    /// it reads that every self call from `caller_class` passes an unknown argument for. Those
    /// calls add nothing to the merged type, so it does not describe what they get back.
    fn returned_unknown_arguments<'a>(
        &'a self,
        caller_class: Sym,
        owner: &str,
        method: &'a MethodDef,
    ) -> Option<(&'a Type, Vec<String>)> {
        // A return the call-site pass already merged keeps its own reads here.
        let raw = self
            .param_dependent_returns
            .get(&(Sym::new(owner), method.name, method.is_singleton))
            .unwrap_or(&method.raw_return_type);
        if !Self::type_contains_param_ref(raw) {
            return None;
        }
        let data = self.class_data.get(caller_class.as_str())?;
        let mut position = 0;
        // (positional index or keyword, name, seen an unknown argument, seen a known one)
        let mut returned: Vec<(Option<usize>, &str, bool, bool)> = method
            .param_infos
            .iter()
            .filter_map(|param| {
                let positional = matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                );
                let index = positional.then(|| {
                    position += 1;
                    position - 1
                });
                let read = Self::type_contains_matching(raw, &|leaf| match leaf {
                    Type::ParamRef(leaf_index) => Some(*leaf_index) == index,
                    Type::KeywordParamRef(name) => {
                        index.is_none() && name.as_str() == param.name.as_str()
                    }
                    _ => false,
                });
                read.then_some((index, param.name.as_str(), false, false))
            })
            .collect();
        if returned.is_empty() {
            return None;
        }
        let memo_key = (
            caller_class,
            Sym::new(owner),
            method.name,
            method.is_singleton,
        );
        let memoized = RETURNED_ARGUMENT_MEMO.with(|cell| {
            cell.borrow()
                .as_ref()
                .and_then(|memo| memo.get(&memo_key).cloned())
        });
        if let Some(unknown) = memoized {
            return (!unknown.is_empty()).then_some((raw, unknown));
        }
        let key = (caller_class, method.name);
        if !RETURNED_ARGUMENT_CHECKS.with(|cell| cell.borrow_mut().insert(key)) {
            return None;
        }
        let is_unknown = |site: &CallSite, ty: &Type| {
            // A self call without a recorded caller runs in the class it is called on.
            let singleton = site
                .caller_context
                .as_deref()
                .map_or(site.method_is_singleton, |ctx| ctx.method_is_singleton);
            let resolved = self.resolve_call_site_type_from_caller_context(
                site,
                ty,
                &mut FxHashSet::default(),
            );
            // A union with an unknown part may fold a known call with an unknown one.
            self.resolve_deferred_refs_for_context(caller_class.as_str(), singleton, &resolved)
                == Type::Untyped
        };
        let self_calls = data.call_sites.iter().filter(|site| {
            site.method_name.as_ref() == method.name.as_str()
                && site.method_is_singleton == method.is_singleton
                && site
                    .caller_context
                    .as_deref()
                    .map_or(site.self_call, |ctx| {
                        ctx.class_name.as_ref() == caller_class.as_str()
                    })
        });
        for site in self_calls {
            let args = Self::synthesize_keyword_hash_arg(site, &method.param_infos);
            for (index, name, unknown, known) in &mut returned {
                if *known {
                    continue;
                }
                let arg = match index {
                    Some(index) if site.open_splat.is_none() => args.get(*index),
                    Some(_) => None,
                    None => site.keyword_arg_types.get(name),
                };
                match arg {
                    Some(ty) if is_unknown(site, ty) => *unknown = true,
                    _ => *known = true,
                }
            }
        }
        RETURNED_ARGUMENT_CHECKS.with(|cell| cell.borrow_mut().remove(&key));
        let unknown: Vec<String> = returned
            .into_iter()
            .filter(|(_, _, unknown, known)| *unknown && !*known)
            .map(|(_, name, _, _)| name.to_string())
            .collect();
        RETURNED_ARGUMENT_MEMO.with(|cell| {
            if let Some(memo) = cell.borrow_mut().as_mut() {
                memo.insert(memo_key, unknown.clone());
            }
        });
        (!unknown.is_empty()).then_some((raw, unknown))
    }

    /// Whether the callee of `call` returns its block's value, so the call's own block matters.
    pub(crate) fn call_reads_own_block(&self, call: &Type) -> bool {
        let Type::MethodReturnRef(ref_class, method_name) = call else {
            return false;
        };
        [false, true].into_iter().any(|singleton| {
            self.first_method_call_owner_cached(ref_class, method_name, singleton)
                .and_then(|(owner, is_singleton)| {
                    self.lookup_method_def(owner.as_ref(), method_name, is_singleton)
                })
                .is_some_and(|method| {
                    Self::type_contains_matching(&method.raw_return_type, &|leaf| {
                        matches!(leaf, Type::BlockReturnRef)
                    })
                })
        })
    }

    /// The result of the call `ty` of `method_name` on `ref_class`. A call that passes its own
    /// block reads that block's value where the callee returns its block's value; other calls
    /// read the block values merged over the callers.
    #[allow(clippy::too_many_arguments)]
    fn resolve_method_return_ref(
        &self,
        class_name: &str,
        ty: &Type,
        (ref_class, method_name): (Sym, Sym),
        own_block: Option<&Type>,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        let ref_class = &ref_class;
        let method_name = &method_name;
        let mut found_definition = false;
        for singleton in [false, true] {
            if let Some((owner, is_singleton)) =
                self.first_method_call_owner_cached(ref_class, method_name, singleton)
            {
                let Some(data) = self.class_data.get(owner.as_ref()) else {
                    continue;
                };
                let Some(method) =
                    Self::method_for_lookup_kind(data, method_name, Some(is_singleton))
                else {
                    continue;
                };
                found_definition = true;
                if Self::rbs_overload_returns_disagree(&method.rbs_method_types) {
                    return Type::Untyped;
                }
                let unknown_arguments =
                    self.returned_unknown_arguments(*ref_class, owner.as_ref(), method);
                let raw_return = unknown_arguments
                    .as_ref()
                    .map_or(&method.raw_return_type, |(raw, _)| *raw);
                let on_receiver = self
                    .module_body_receiver(owner.as_ref(), is_singleton, ref_class.as_str())
                    .filter(|(module, _)| Self::body_reads_module_self(raw_return, *module))
                    .map(|(module, receiver)| {
                        self.module_body_on_receiver(raw_return, module, receiver)
                    });
                let raw_return = on_receiver.as_ref().unwrap_or(raw_return);
                // The call's own block is read once the callee's own references resolve, so the
                // callee's parameters do not bind it.
                let raw_with_block = match own_block {
                    Some(_) => raw_return.clone(),
                    None => self.resolve_block_return_refs(owner.as_ref(), method, raw_return),
                };
                let raw = Self::without_return_position_self_ref(
                    self.resolve_deferred_refs_depth(
                        owner.as_ref(),
                        is_singleton,
                        &raw_with_block,
                        depth + 1,
                        memo,
                        visiting,
                    ),
                    ty,
                );
                // `resolve_param_refs_from_resolved` reads `params` only at a reachable
                // `ParamRef`/`KeywordParamRef`, which is exactly what
                // `type_contains_param_ref` detects, so resolving the owner's params is
                // pure waste otherwise.
                let mut params = if Self::type_contains_param_ref(&raw) {
                    self.resolve_params(owner.as_ref(), method)
                } else {
                    Vec::new()
                };
                if let Some((_, unknown)) = &unknown_arguments {
                    for param in &mut params {
                        if unknown.contains(&param.name) {
                            param.param_type = Type::Untyped;
                        }
                    }
                }
                let mut resolved = self.resolve_param_refs_from_resolved(&raw, &params);
                if let Some(block) = own_block {
                    resolved = Self::substitute_block_return_refs(&resolved, &|| block.clone());
                }
                if !is_singleton {
                    resolved =
                        self.column_type_under_untyped_override(ref_class, method_name, resolved);
                }
                if resolved != Type::Untyped {
                    return self.bind_instance_outside_ref_class(class_name, ref_class, resolved);
                }
                if let Some(ivar_ty) =
                    self.resolve_attr_reader_return_type(owner.as_ref(), method_name, is_singleton)
                {
                    return ivar_ty;
                }
                // An instance method that stays unknown is not answered by a same-named class-object method.
                if !singleton && !is_singleton {
                    break;
                }
            }
        }
        let subclass_return = self.lookup_method_return_type_in_subclasses(ref_class, method_name);
        if let Some(ret) = &subclass_return
            && !matches!(ret, Type::MethodReturnRef(..) | Type::BlockCallRef(..))
        {
            let resolved =
                self.resolve_deferred_refs_depth(ref_class, false, ret, depth + 1, memo, visiting);
            if resolved != Type::Untyped {
                return resolved;
            }
        }
        // A module's self call reaches the method through the classes that include it.
        if !found_definition
            && let Some(ret) =
                self.lookup_method_return_type_via_including_classes(ref_class, method_name)
        {
            let resolved =
                self.resolve_deferred_refs_depth(ref_class, false, &ret, depth + 1, memo, visiting);
            if resolved != Type::Untyped {
                return resolved;
            }
        }
        if !found_definition
            && subclass_return.is_none()
            && self.is_inferring_method_body(*ref_class, *method_name)
        {
            // The body being inferred reaches itself through a callee (mutual
            // recursion). It is not registered yet, so keep the reference for the
            // global fixpoint instead of fixing it to `untyped`.
            return ty.clone();
        }
        Type::Untyped
    }

    fn resolve_deferred_ref_node(
        &self,
        class_name: &str,
        singleton_context: bool,
        ty: &Type,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        match ty {
            Type::GlobalVariableRef(name) => self
                .lookup_global_variable_type(name)
                .unwrap_or(Type::Untyped),
            Type::IvarRef(ivar_name) => {
                let ivar_type = if singleton_context {
                    self.lookup_singleton_ivar_type(class_name, ivar_name)
                } else {
                    self.lookup_ivar_type_for_reader(class_name, ivar_name)
                };
                // A write guarded on the ivar itself (`@x[k] = v if @x`) adds no other value.
                let ivar_type =
                    ivar_type.and_then(|ty| Self::without_ivar_back_edges(ty, ivar_name.as_str()));
                match ivar_type {
                    Some(Type::Untyped)
                    | None
                    | Some(Type::ParamRef(_))
                    | Some(Type::KeywordParamRef(_)) => {
                        if singleton_context {
                            Type::Untyped
                        } else {
                            self.infer_attr_type_from_initialize(class_name, ivar_name)
                                .unwrap_or(Type::Untyped)
                        }
                    }
                    Some(ty) => ty,
                }
            }
            Type::KeywordParamRef(_) => ty.clone(),
            Type::MethodReturnRef(ref_class, method_name) => self.resolve_method_return_ref(
                class_name,
                ty,
                (*ref_class, *method_name),
                None,
                depth,
                memo,
                visiting,
            ),
            Type::BlockCallRef(call, _) if !self.call_reads_own_block(call) => {
                if let Type::ReceiverMethodRef(receiver, method_name) = &**call {
                    let receiver = self.resolve_deferred_refs_depth(
                        class_name,
                        singleton_context,
                        receiver,
                        depth + 1,
                        memo,
                        visiting,
                    );
                    if let Some(result) =
                        self.active_record_block_call_return(&receiver, method_name.as_str())
                    {
                        return result;
                    }
                }
                self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    call,
                    depth + 1,
                    memo,
                    visiting,
                )
            }
            Type::BlockCallRef(call, block) => {
                let Type::MethodReturnRef(ref_class, method_name) = &**call else {
                    return Type::Untyped;
                };
                // The block's references belong to the caller.
                let block = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    block,
                    depth + 1,
                    memo,
                    visiting,
                );
                self.resolve_method_return_ref(
                    class_name,
                    call,
                    (*ref_class, *method_name),
                    Some(&block),
                    depth,
                    memo,
                    visiting,
                )
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                if let Some(module) = ty.module_self_class_owner() {
                    return match self.module_self_class_in(module, class_name) {
                        module_self_class::ModuleSelfClass::Receiver(class) => class,
                        module_self_class::ModuleSelfClass::MixedIn { module } => {
                            self.module_self_class_of_mixers(module.as_str())
                        }
                    };
                }
                let resolved_receiver = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    receiver_type,
                    depth + 1,
                    memo,
                    visiting,
                );
                if Self::type_contains_param_ref(&resolved_receiver) {
                    Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name)
                } else {
                    self.resolve_method_on_resolved_receiver(
                        class_name,
                        &resolved_receiver,
                        method_name,
                        depth,
                        memo,
                        visiting,
                    )
                }
            }
            Type::BlockYieldRef(call, spread) => match &**call {
                Type::ReceiverMethodRef(receiver_type, method_name) => {
                    let resolved_receiver = self.resolve_deferred_refs_depth(
                        class_name,
                        singleton_context,
                        receiver_type,
                        depth + 1,
                        memo,
                        visiting,
                    );
                    if Self::type_contains_param_ref(&resolved_receiver) {
                        Type::BlockYieldRef(
                            Box::new(Type::ReceiverMethodRef(
                                Box::new(resolved_receiver),
                                *method_name,
                            )),
                            *spread,
                        )
                    } else {
                        self.resolve_block_yield_on_resolved_receiver(
                            &resolved_receiver,
                            method_name,
                            *spread,
                            depth,
                            memo,
                            visiting,
                        )
                    }
                }
                // A call without a receiver runs on an instance or on the class itself.
                Type::MethodReturnRef(ref_class, method_name) => {
                    let receiver = match self.self_call_block_receiver(*ref_class, method_name) {
                        Some(receiver) => receiver,
                        None => return Type::Untyped,
                    };
                    self.resolve_block_yield_on_resolved_receiver(
                        &receiver,
                        method_name,
                        *spread,
                        depth,
                        memo,
                        visiting,
                    )
                }
                _ => Type::Untyped,
            },
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_deferred_refs_depth(
                        class_name,
                        singleton_context,
                        part,
                        depth + 1,
                        memo,
                        visiting,
                    )
                })
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                let resolved_inner = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    inner,
                    depth + 1,
                    memo,
                    visiting,
                );
                let projected = match ty {
                    Type::TruthyProjection(_) => Type::project_truthy(&resolved_inner),
                    Type::FalsyProjection(_) => Type::project_falsy(&resolved_inner),
                    Type::NonNilProjection(_) => Some(Type::project_non_nil(&resolved_inner)),
                    Type::OrWriteReader(_) => Type::settle_or_write_reader(&resolved_inner),
                    _ => unreachable!(),
                };
                // An ivar resolves to its stored value, which can itself be a reference; the
                // projection of that reference resolves one step further. A value that reads
                // another method's parameters cannot settle here: resolving it again only
                // unfolds the refs around those parameters, and each round can grow the type.
                let projected = projected.map(|projected| {
                    if projected != *ty
                        && !Self::is_concrete_for_global_resolve(&projected)
                        && !Self::type_contains_param_ref(&projected)
                    {
                        self.resolve_deferred_refs_depth(
                            class_name,
                            singleton_context,
                            &projected,
                            depth + 1,
                            memo,
                            visiting,
                        )
                    } else {
                        projected
                    }
                });
                projected.unwrap_or(Type::Bot)
            }
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                Self::resolve_pattern_index_ref(&resolved_subject, *index)
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                Self::resolve_pattern_rest_ref(&resolved_subject)
            }
            Type::SplatRef(subject) => {
                let resolved_subject = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                self.resolve_splat_parts(&resolved_subject)
            }
            Type::PatternTrailingRef(subject, from_end) => {
                let resolved_subject = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                Self::resolve_pattern_trailing_ref(&resolved_subject, *from_end)
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                Self::resolve_pattern_key_ref(&resolved_subject, key)
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    subject,
                    depth + 1,
                    memo,
                    visiting,
                );
                Self::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
            }
            // children with no deferred ref pass through as-is; skip re-normalizing if nothing changed (avoids sorting huge param unions on every wake).
            Type::Union(parts) => {
                let has_short_circuit_projection = parts.iter().any(|part| {
                    matches!(
                        part,
                        Type::TruthyProjection(_)
                            | Type::FalsyProjection(_)
                            | Type::NonNilProjection(_)
                            | Type::OrWriteReader(_)
                    )
                });
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| {
                        if !Self::type_needs_deferred_resolution(t) {
                            t.clone()
                        } else {
                            self.resolve_deferred_refs_depth(
                                class_name,
                                singleton_context,
                                t,
                                depth + 1,
                                memo,
                                visiting,
                            )
                        }
                    })
                    .collect();
                if resolved == *parts {
                    ty.clone()
                } else if has_short_circuit_projection {
                    Type::from_type_vec_preserve_short_circuit_array_shape(resolved)
                } else {
                    Type::from_type_vec_preserve_untyped(resolved)
                }
            }
            Type::Intersection(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| {
                        if !Self::type_needs_deferred_resolution(t) {
                            t.clone()
                        } else {
                            self.resolve_deferred_refs_depth(
                                class_name,
                                singleton_context,
                                t,
                                depth + 1,
                                memo,
                                visiting,
                            )
                        }
                    })
                    .collect();
                if resolved == *parts {
                    ty.clone()
                } else {
                    Type::Intersection(resolved)
                }
            }
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    inner,
                    depth + 1,
                    memo,
                    visiting,
                ))))
            }
            Type::Hash(Some(k), Some(v)) => Type::Hash(
                Some(Box::new(self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    k,
                    depth + 1,
                    memo,
                    visiting,
                ))),
                Some(Box::new(self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    v,
                    depth + 1,
                    memo,
                    visiting,
                ))),
            ),
            Type::Hash(Some(k), None) => Type::Hash(
                Some(Box::new(self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    k,
                    depth + 1,
                    memo,
                    visiting,
                ))),
                None,
            ),
            Type::Hash(None, Some(v)) => Type::Hash(
                None,
                Some(Box::new(self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    v,
                    depth + 1,
                    memo,
                    visiting,
                ))),
            ),
            Type::Record(fields) => {
                let resolved: Vec<RecordField> = fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_deferred_refs_depth(
                            class_name,
                            singleton_context,
                            &field.value,
                            depth + 1,
                            memo,
                            visiting,
                        ),
                        optional: field.optional,
                    })
                    .collect();
                Type::Record(resolved)
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                self.resolve_deferred_refs_depth(
                    class_name,
                    singleton_context,
                    return_type,
                    depth + 1,
                    memo,
                    visiting,
                )
            }))),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|t| {
                        self.resolve_deferred_refs_depth(
                            class_name,
                            singleton_context,
                            t,
                            depth + 1,
                            memo,
                            visiting,
                        )
                    })
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    /// `x = C | x` has least solution `C`, so a cycle back to `self_ref` in return position adds
    /// nothing. A body made only of that cycle gives no evidence and stays `untyped`. Nested
    /// occurrences (`[x]`) are left for the caller to degrade.
    /// `instance` in a self call's result names the receiver's class. Read from a class that
    /// does not inherit the method (a value yielded to another class's block), that receiver is
    /// `ref_class`, not the reading class.
    pub(crate) fn bind_instance_outside_ref_class(
        &self,
        class_name: &str,
        ref_class: &str,
        ty: Type,
    ) -> Type {
        if class_name == ref_class
            || !ty.contains_instance_type()
            || self
                .ordered_ancestor_names(class_name)
                .is_some_and(|ancestors| ancestors.iter().any(|name| name.as_ref() == ref_class))
        {
            return ty;
        }
        ty.replace_instance_type(&Type::Class(Sym::new(ref_class)))
    }

    fn without_return_position_self_ref(resolved: Type, self_ref: &Type) -> Type {
        // A truthiness projection of `x` (from `x || y`, `x&.m`) is still a back edge to `x`.
        let is_self = |part: &Type| {
            let mut part = part;
            while let Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) = part
            {
                part = inner;
            }
            part == self_ref
        };
        match resolved {
            Type::Union(parts) if parts.iter().any(is_self) => {
                let rest: Vec<Type> = parts.into_iter().filter(|part| !is_self(part)).collect();
                if rest.is_empty() {
                    Type::Untyped
                } else {
                    Type::from_type_vec_preserve_untyped(rest)
                }
            }
            resolved if is_self(&resolved) => Type::Untyped,
            resolved => resolved,
        }
    }

    /// The receiver whose definition tells what a call without a receiver in `class_name`
    /// gives its block.
    fn self_call_block_receiver(&self, class_name: Sym, method_name: &str) -> Option<Type> {
        [false, true].into_iter().find_map(|is_singleton| {
            self.source_method_yield_types(class_name.as_str(), method_name, is_singleton, 0)
                .map(|_| {
                    if is_singleton {
                        Type::Singleton(class_name)
                    } else {
                        Type::Class(class_name)
                    }
                })
        })
    }

    /// Whether `subject`, a block value that waited for a definition, resolved to a known
    /// value, so a part of it can be read now.
    fn is_answered_block_yield(subject: &Type, resolved: &Type) -> bool {
        matches!(subject, Type::BlockYieldRef(..))
            && !matches!(resolved, Type::BlockYieldRef(..) | Type::Untyped)
    }

    /// Resolves a reference to what a call gives its block once the receiver of the call is
    /// known; with a receiver that still waits, the reference stays.
    fn resolve_block_yield_with_known_receiver(&self, block_yield: Type) -> Type {
        let receiver_waits = matches!(
            &block_yield,
            Type::BlockYieldRef(call, _)
                if matches!(&**call, Type::ReceiverMethodRef(receiver, _)
                    if !Self::is_concrete_for_global_resolve(receiver))
        );
        if receiver_waits {
            block_yield
        } else {
            // The call names its class, so the context does not matter.
            self.resolve_deferred_refs_for_context("Object", false, &block_yield)
        }
    }

    /// Whether a definition tells what `call` gives its block. A call whose receiver still
    /// waits counts as answered: it is asked again once the receiver is known.
    fn block_yield_call_is_answered(&self, call: &Type) -> bool {
        match call {
            Type::ReceiverMethodRef(receiver, method_name) => {
                if !Self::is_concrete_for_global_resolve(receiver) {
                    return true;
                }
                Self::type_to_class_name(receiver).is_some_and(|class_name| {
                    self.source_method_yield_types(
                        &class_name,
                        method_name,
                        matches!(**receiver, Type::Singleton(_)),
                        0,
                    )
                    .is_some()
                })
            }
            Type::MethodReturnRef(class_name, method_name) => self
                .self_call_block_receiver(*class_name, method_name)
                .is_some(),
            _ => false,
        }
    }

    /// The type as its walk would have built it had it known the block values that turn out
    /// unknown. A block parameter with an unknown value is `untyped`, which is no evidence
    /// for the parameter or the block value the type flows into. A call with a receiver and
    /// no definition tells nothing about any of its block parameters, so a part of its
    /// block value is `untyped` too.
    pub(crate) fn without_unanswered_block_yields(&self, ty: &Type) -> Type {
        match ty {
            Type::BlockYieldRef(call, spread) => {
                let call = self.without_unanswered_block_yields(call);
                if self.block_yield_is_unknown(&call, *spread) {
                    Type::Untyped
                } else {
                    Type::BlockYieldRef(Box::new(call), *spread)
                }
            }
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
                if self.is_part_of_undefined_receiver_call_block(subject) =>
            {
                Type::Untyped
            }
            _ => ty.map_parts(&mut |part| self.without_unanswered_block_yields(part)),
        }
    }

    /// `ty` with the type of each block value the registry settles in place of its
    /// reference. A block value it cannot settle stays a reference. A destructured part of
    /// a block value settles on its own, whatever the other parts are.
    pub(crate) fn with_settled_block_yields(&self, ty: &Type) -> Type {
        if !ty.contains_block_yield_ref() {
            return ty.clone();
        }
        if let Some(call) = Self::block_value_call(ty) {
            let receiver_waits = matches!(call, Type::ReceiverMethodRef(receiver, _)
                if !Self::is_concrete_for_global_resolve(receiver));
            if receiver_waits {
                return ty.clone();
            }
            // The call names its class, so the context does not matter.
            let resolved = self.resolve_deferred_refs_for_context("Object", false, ty);
            let settled = Self::is_concrete_for_global_resolve(&resolved)
                && !Self::type_contains_untyped_member(&resolved);
            return if settled { resolved } else { ty.clone() };
        }
        ty.map_parts(&mut |part| self.with_settled_block_yields(part))
    }

    /// The call whose block value `ty` is, or is a destructured part of.
    fn block_value_call(ty: &Type) -> Option<&Type> {
        match ty {
            Type::BlockYieldRef(call, _) => Some(call),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _) => Self::block_value_call(subject),
            _ => None,
        }
    }

    /// What the block of a call site returns, as evidence for the block's return type. A
    /// block value reads as the type the registry settles for it, and one it cannot settle
    /// as `untyped`.
    pub(crate) fn block_return_evidence(&self, block_return: &Type) -> Type {
        if !block_return.contains_block_yield_ref() {
            return block_return.clone();
        }
        Self::with_untyped_block_values(&self.with_settled_block_yields(block_return))
    }

    /// `ty` with `untyped` in place of each block value it still refers to.
    fn with_untyped_block_values(ty: &Type) -> Type {
        if !ty.contains_block_yield_ref() {
            return ty.clone();
        }
        if Self::block_value_call(ty).is_some() {
            return Type::Untyped;
        }
        ty.map_parts(&mut |part| Self::with_untyped_block_values(part))
    }

    fn is_part_of_undefined_receiver_call_block(&self, subject: &Type) -> bool {
        Self::block_value_call(subject).is_some_and(|call| {
            matches!(call, Type::ReceiverMethodRef(..)) && !self.block_yield_call_is_answered(call)
        })
    }

    /// Whether the block value of `call` resolves to plain `untyped`. A call whose receiver
    /// still waits is not unknown yet.
    fn block_yield_is_unknown(&self, call: &Type, spread: bool) -> bool {
        if !self.block_yield_call_is_answered(call) {
            return true;
        }
        if matches!(call, Type::ReceiverMethodRef(receiver, _)
            if !Self::is_concrete_for_global_resolve(receiver))
        {
            return false;
        }
        thread_local! {
            static SETTLING_CALLS: std::cell::RefCell<Vec<Type>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        // A yielded type that reads this block value again does not make it unknown.
        if SETTLING_CALLS.with(|stack| stack.borrow().contains(call)) {
            return false;
        }
        SETTLING_CALLS.with(|stack| stack.borrow_mut().push(call.clone()));
        let block_yield = Type::BlockYieldRef(Box::new(call.clone()), spread);
        // The call names its class, so the context does not matter.
        let resolved = self.resolve_deferred_refs_for_context("Object", false, &block_yield);
        SETTLING_CALLS.with(|stack| stack.borrow_mut().pop());
        resolved == Type::Untyped
    }

    /// What the method gives its block on a receiver with a known class, from the yields of
    /// its source definition. With `spread` this is the value a block with several
    /// parameters destructures; otherwise it is the first value. A method that tells nothing
    /// about its block gives `untyped`.
    fn resolve_block_yield_on_resolved_receiver(
        &self,
        resolved_receiver: &Type,
        method_name: &str,
        spread: bool,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        let Some(cls) = Self::type_to_class_name(resolved_receiver) else {
            return Type::Untyped;
        };
        let prefer_singleton = matches!(resolved_receiver, Type::Singleton(_));
        let Some(yields) = self.source_method_yield_types(&cls, method_name, prefer_singleton, 0)
        else {
            return Type::Untyped;
        };
        let mut values: Vec<Type> = yields
            .types
            .iter()
            .map(|ty| {
                let ty = Self::deferred_self_return(ty, resolved_receiver);
                // The yielded types read the definition's own class and parameters.
                let resolved = self.resolve_deferred_refs_depth(
                    &yields.owner,
                    yields.is_singleton,
                    &ty,
                    depth + 1,
                    memo,
                    visiting,
                );
                // A yielded parameter is what this call passed, which the reference does not
                // keep.
                if Self::type_contains_param_ref(&resolved) {
                    Type::Untyped
                } else {
                    resolved
                }
            })
            .collect();
        if !spread {
            return if values.is_empty() {
                Type::Nil
            } else {
                values.swap_remove(0)
            };
        }
        // One yielded array spreads over the parameters; any other value is the first one.
        if values.len() == 1 {
            let spread_arm = |arm: &Type| match arm {
                Type::Tuple(_) | Type::Array(_) | Type::Untyped => arm.clone(),
                other => Type::Tuple(vec![other.clone()]),
            };
            return match &values[0] {
                Type::Union(arms) => Type::from_type_vec(arms.iter().map(spread_arm).collect()),
                single => spread_arm(single),
            };
        }
        Type::Tuple(values)
    }

    fn resolve_method_on_resolved_receiver(
        &self,
        _class_name: &str,
        resolved_receiver: &Type,
        method_name: &str,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        if let Some(ivar_name) = Self::receiver_ivar_reflection_name(method_name) {
            return self.resolve_receiver_ivar_reflection(
                resolved_receiver,
                ivar_name,
                depth,
                memo,
                visiting,
            );
        }
        if let Some(variable_name) = Self::receiver_class_variable_reflection_name(method_name) {
            return self.resolve_receiver_class_variable_reflection(
                resolved_receiver,
                variable_name,
                depth,
                memo,
                visiting,
            );
        }
        if let Some(result) =
            self.active_record_relation_method_return(resolved_receiver, method_name)
        {
            return result;
        }
        // A relation delegates the model's class methods and scopes (`pipelines.external`).
        if let Some(Type::Class(model)) =
            crate::rails::relation_api::relation_element_type(resolved_receiver)
            && self
                .lookup_method_def(model.as_str(), method_name, true)
                .is_some()
        {
            return self.resolve_method_on_resolved_receiver(
                _class_name,
                &Type::Singleton(*model),
                method_name,
                depth,
                memo,
                visiting,
            );
        }
        if let Some(records) = crate::rails::relation_api::records_receiver(
            resolved_receiver,
            method_name,
            false,
            |name| self.has_method_variant("Enumerable", name, false),
        ) {
            return self.resolve_method_on_resolved_receiver(
                _class_name,
                &records,
                method_name,
                depth,
                memo,
                visiting,
            );
        }
        if let Some(cls) = Self::type_to_class_name(resolved_receiver) {
            let prefer_singleton = matches!(resolved_receiver, Type::Singleton(_));
            let ret = self
                .lookup_argless_receiver_return(&cls, method_name, prefer_singleton)
                .unwrap_or(Type::Untyped);
            let ret = self.module_return_on_receiver(ret, &cls, method_name, prefer_singleton);
            let ret = Self::deferred_self_return(&ret, resolved_receiver);
            visiting.entering_call = Some(Type::ReceiverMethodRef(
                Box::new(resolved_receiver.clone()),
                Sym::new(method_name),
            ));
            let resolved = self.resolve_deferred_refs_depth(
                &cls,
                prefer_singleton,
                &ret,
                depth + 1,
                memo,
                visiting,
            );
            visiting.entering_call = None;
            if resolved != Type::Untyped {
                return Self::keep_receiver_type_arguments(
                    resolved,
                    resolved_receiver,
                    method_name,
                );
            }
            if let Some(ivar_ty) =
                self.resolve_attr_reader_return_type(&cls, method_name, prefer_singleton)
            {
                return ivar_ty;
            }
            if cls == crate::rails::time_with_zone::TIME_WITH_ZONE_CLASS
                && let Some(own) = crate::rails::time_with_zone::own_method_return(method_name)
            {
                return own;
            }
            if cls == crate::rails::parameters::PARAMETERS_CLASS
                && let Some(ret) = crate::rails::parameters::method_return(method_name)
            {
                return ret;
            }
            if let Some(target) =
                crate::rails::time_with_zone::method_missing_target(&cls, method_name)
            {
                let forwarded = self.resolve_method_on_resolved_receiver(
                    _class_name,
                    &target,
                    method_name,
                    depth,
                    memo,
                    visiting,
                );
                if forwarded != Type::Untyped {
                    return crate::rails::time_with_zone::wrap_forwarded_result(forwarded);
                }
            }
            // The deferred path has no lazy stdlib loader; return-invariant entries still apply.
            return stdlib_returns::stdlib_receiver_method_return(resolved_receiver, method_name)
                .or_else(|| self.rails_string_method_return(resolved_receiver, method_name))
                .unwrap_or(resolved);
        }
        if let Type::Union(parts) = resolved_receiver {
            let mut resolved_parts: Vec<Type> = Vec::new();
            for part in parts {
                if *part == Type::Untyped {
                    resolved_parts.push(Type::Untyped);
                } else if *part == Type::Nil && method_name == "nil?" {
                    // `Object#nil?` would answer for nil when `NilClass` is not loaded.
                    resolved_parts.push(Type::True);
                } else if crate::rails::relation_api::relation_element_type(part).is_some() {
                    let resolved = self.resolve_method_on_resolved_receiver(
                        _class_name,
                        part,
                        method_name,
                        depth,
                        memo,
                        visiting,
                    );
                    if resolved != Type::Untyped {
                        resolved_parts.push(resolved);
                    }
                } else if let Some(cls) = Self::type_to_class_name(part) {
                    let prefer_singleton = matches!(part, Type::Singleton(_));
                    let ret = self
                        .lookup_argless_receiver_return(&cls, method_name, prefer_singleton)
                        .unwrap_or(Type::Untyped);
                    let ret =
                        self.module_return_on_receiver(ret, &cls, method_name, prefer_singleton);
                    let ret = Self::substitute_self_type(&ret, part);
                    visiting.entering_call = Some(Type::ReceiverMethodRef(
                        Box::new(part.clone()),
                        Sym::new(method_name),
                    ));
                    let resolved = self.resolve_deferred_refs_depth(
                        &cls,
                        prefer_singleton,
                        &ret,
                        depth + 1,
                        memo,
                        visiting,
                    );
                    visiting.entering_call = None;
                    if resolved != Type::Untyped {
                        resolved_parts.push(resolved);
                    } else if let Some(ivar_ty) =
                        self.resolve_attr_reader_return_type(&cls, method_name, prefer_singleton)
                    {
                        resolved_parts.push(ivar_ty);
                    }
                }
            }
            if !resolved_parts.is_empty() {
                // don't drop untyped contained in a member's resolution result
                // (otherwise `nil | untyped` narrows to `nil`, giving the wrong concrete type).
                return Type::from_type_vec_preserve_untyped(resolved_parts);
            }
        }
        Type::Untyped
    }

    /// Keep the common Active Record relation chain alive while resolving a
    /// deferred receiver outside the inference engine. A source file may
    /// return a relation from a model method defined in another file; the
    /// registry has no AST call node at that point, but these methods preserve
    /// the relation shape independently of their arguments.
    fn active_record_relation_method_return(
        &self,
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        use crate::rails::relation_api;
        let model = relation_api::relation_element_type(receiver_type)?;
        let receiver = relation_api::Receiver::of_relation(receiver_type)?;
        let method = relation_api::lookup(method_name, receiver)
            .filter(|method| self.rails_at_least(method.since.0, method.since.1))?;
        Some(method.return_type(
            || receiver_type.clone(),
            model,
            || self.active_record_primary_key_type(model),
        ))
    }

    /// The block form of an Active Record method whose result differs with a block
    /// (`find_each { }` is nil). A model class is known by the methods its class body
    /// registered for the Active Record API.
    fn active_record_block_call_return(&self, receiver: &Type, method_name: &str) -> Option<Type> {
        use crate::rails::relation_api;
        let kind = match receiver {
            Type::Singleton(name) if self.registered_active_record_method(name, method_name) => {
                relation_api::Receiver::Model
            }
            _ => relation_api::Receiver::of_relation(receiver)?,
        };
        let method = relation_api::lookup(method_name, kind)
            .filter(|method| self.rails_at_least(method.since.0, method.since.1))?;
        (method.block == relation_api::BlockForm::Nil).then_some(Type::Nil)
    }

    /// Whether the class object answers `method_name` with a method a class body registered
    /// for the Active Record API, on the class itself or an ancestor.
    pub(crate) fn registered_active_record_method(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> bool {
        self.first_method_call_owner_cached(class_name, method_name, true)
            .and_then(|(owner, is_singleton)| {
                self.lookup_method_def(owner.as_ref(), method_name, is_singleton)
            })
            .is_some_and(|method| method.origin.is_synthetic_dsl())
    }

    fn rails_string_method_return(&self, receiver: &Type, method_name: &str) -> Option<Type> {
        (self.rails_string_inflections
            && matches!(receiver, Type::String | Type::LiteralString(_))
            && crate::rails::RAILS_STRING_RETURNING_METHODS.contains(&method_name))
        .then_some(Type::String)
    }

    pub fn set_rails_string_inflections(&mut self, enabled: bool) {
        self.rails_string_inflections = enabled;
    }

    pub fn set_rails_view_helpers(&mut self, enabled: bool) {
        self.rails_view_helpers = enabled;
    }

    /// Whether an object the program does not show runs `module_name`'s methods too and
    /// answers `method_name` itself, so the classes that include the module do not decide a
    /// self call to it alone.
    fn outside_receiver_answers(&self, module_name: &str, method_name: &str) -> bool {
        self.rails_view_helpers
            && crate::rails::view_helpers::view_answers(method_name)
            && crate::rails::view_helpers::is_view_helper(module_name)
    }

    pub fn set_rails_version(&mut self, version: Option<crate::project::RailsVersion>) {
        self.rails_version = version;
    }

    pub(crate) fn rails_at_least(&self, major: u16, minor: u16) -> bool {
        self.rails_version
            .unwrap_or_else(crate::project::RailsVersion::latest_stable)
            >= crate::project::RailsVersion::new(major, minor, 0)
    }

    /// The model's `id` reader type (a uuid primary key reads as String); Integer by default.
    pub(crate) fn active_record_primary_key_type(&self, model: &Type) -> Type {
        let Type::Class(name) = model else {
            return Type::Integer;
        };
        match self.lookup_method_return_type(name, "id") {
            Some(ty) if !Type::contains_deferred_receiver_ref(&ty) => {
                match Type::project_non_nil(&ty) {
                    Type::Untyped | Type::Nil => Type::Integer,
                    key => key,
                }
            }
            _ => Type::Integer,
        }
    }

    fn receiver_ivar_reflection_name(method_name: &str) -> Option<&str> {
        method_name.strip_prefix("__tyda_instance_variable_get__:")
    }

    fn receiver_class_variable_reflection_name(method_name: &str) -> Option<&str> {
        method_name.strip_prefix("__tyda_class_variable_get__:")
    }

    /// What the methods of `class_name`'s ancestors (superclasses and modules) write to
    /// `ivar_name`, with the class each write belongs to.
    fn ancestors_writing_ivar(&self, class_name: &str, ivar_name: &str) -> Vec<(String, Type)> {
        let mut seen = FxHashSet::default();
        let mut found = Vec::new();
        let mut pending: Vec<String> = vec![class_name.to_string()];
        while let Some(owner) = pending.pop() {
            if !seen.insert(owner.clone()) || seen.len() > MAX_RESOLVE_DEPTH {
                continue;
            }
            if owner != class_name
                && let Some(ty) = self.lookup_ivar_type(&owner, ivar_name)
            {
                found.push((owner.clone(), ty));
            }
            for ancestor in self.declared_ancestor_names(&owner) {
                pending.push(self.resolve_scoped_class_ref(&owner, &ancestor));
            }
        }
        found
    }

    fn resolve_receiver_ivar_reflection(
        &self,
        resolved_receiver: &Type,
        ivar_name: &str,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        if let Some(cls) = Self::type_to_class_name(resolved_receiver) {
            let singleton_context = matches!(resolved_receiver, Type::Singleton(_));
            let (cls, raw) = if singleton_context {
                let raw = self.lookup_singleton_ivar_type(&cls, ivar_name);
                (cls, raw)
            } else {
                // Methods of a superclass or an included module write it on this object too.
                let mut parts: Vec<Type> =
                    self.lookup_ivar_type(&cls, ivar_name).into_iter().collect();
                for (owner, ty) in self.ancestors_writing_ivar(&cls, ivar_name) {
                    parts.push(self.resolve_deferred_refs_depth(
                        &owner,
                        false,
                        &ty,
                        depth + 1,
                        memo,
                        visiting,
                    ));
                }
                let raw = (!parts.is_empty()).then(|| Type::from_type_vec(parts));
                (cls, raw)
            };
            return match raw {
                Some(Type::Untyped)
                | Some(Type::ParamRef(_))
                | Some(Type::KeywordParamRef(_))
                | None
                    if !singleton_context =>
                {
                    self.infer_attr_type_from_initialize(&cls, ivar_name)
                        .unwrap_or(Type::Untyped)
                }
                Some(ty) => self.resolve_deferred_refs_depth(
                    &cls,
                    singleton_context,
                    &ty,
                    depth + 1,
                    memo,
                    visiting,
                ),
                None => Type::Untyped,
            };
        }

        if let Type::Union(parts) = resolved_receiver {
            let resolved_parts: Vec<Type> = parts
                .iter()
                .map(|part| {
                    self.resolve_receiver_ivar_reflection(part, ivar_name, depth, memo, visiting)
                })
                .filter(|ty| *ty != Type::Untyped)
                .collect();
            if !resolved_parts.is_empty() {
                return Type::from_type_vec(resolved_parts);
            }
        }

        Type::Untyped
    }

    fn resolve_receiver_class_variable_reflection(
        &self,
        resolved_receiver: &Type,
        variable_name: &str,
        depth: usize,
        memo: &mut DeferredMemo,
        visiting: &mut DeferredVisiting,
    ) -> Type {
        if let Type::Singleton(cls) = resolved_receiver {
            return self
                .lookup_class_variable_type(cls, variable_name)
                .map(|ty| {
                    self.resolve_deferred_refs_depth(cls, true, &ty, depth + 1, memo, visiting)
                })
                .unwrap_or(Type::Untyped);
        }

        if let Type::Union(parts) = resolved_receiver {
            let resolved_parts: Vec<Type> = parts
                .iter()
                .map(|part| {
                    self.resolve_receiver_class_variable_reflection(
                        part,
                        variable_name,
                        depth,
                        memo,
                        visiting,
                    )
                })
                .filter(|ty| *ty != Type::Untyped)
                .collect();
            if !resolved_parts.is_empty() {
                return Type::from_type_vec(resolved_parts);
            }
        }

        Type::Untyped
    }

    pub fn type_to_class_name_pub(ty: &Type) -> Option<String> {
        Self::type_to_class_name(ty)
    }

    fn type_to_class_name(ty: &Type) -> Option<String> {
        match ty {
            Type::Integer | Type::LiteralInteger(_) => Some("Integer".to_string()),
            Type::Float | Type::LiteralFloat(_) => Some("Float".to_string()),
            Type::String | Type::LiteralString(_) => Some("String".to_string()),
            Type::Symbol | Type::LiteralSymbol(_) => Some("Symbol".to_string()),
            Type::Bool => Some("bool".to_string()),
            Type::True => Some("TrueClass".to_string()),
            Type::False => Some("FalseClass".to_string()),
            Type::Nil => Some("NilClass".to_string()),
            Type::Array(_) | Type::Tuple(_) => Some("Array".to_string()),
            Type::Hash(_, _) | Type::Record(_) => Some("Hash".to_string()),
            Type::Class(name) => Some(Self::strip_type_arguments(name).to_string()),
            Type::Generic { base, .. } => Some(base.as_str().to_string()),
            Type::Singleton(name) => Some((name.clone()).to_string()),
            _ => None,
        }
    }

    /// singleton receiver->instance type, used to resolve `instance` returns at the call site.
    fn instance_type_for_receiver(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Singleton(name) => Type::Class(*name),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts.iter().map(Self::instance_type_for_receiver).collect(),
            ),
            other => other.clone(),
        }
    }

    fn substitute_self_type(ty: &Type, receiver_type: &Type) -> Type {
        match ty {
            Type::SelfType => receiver_type.clone(),
            Type::InstanceType => Self::instance_type_for_receiver(receiver_type),
            // `self` inside a Generic resolves to the receiver's instance type (even for a singleton, it's `X` not `singleton(X)`, for compatibility with the old flat form).
            Type::Generic { base, args } => {
                let arg_receiver = Self::type_to_class_name(receiver_type)
                    .map(|name| Type::Class(name.into()))
                    .unwrap_or_else(|| receiver_type.clone());
                Type::Generic {
                    base: *base,
                    args: args
                        .iter()
                        .map(|arg| Self::substitute_self_type(arg, &arg_receiver))
                        .collect(),
                }
            }
            Type::Union(parts) => {
                let preserve_short_circuit_array_shape =
                    Type::is_short_circuit_array_shape_union(ty);
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| Self::substitute_self_type(t, receiver_type))
                    .collect();
                if preserve_short_circuit_array_shape && !resolved.contains(&Type::Untyped) {
                    Type::from_type_vec_preserve_short_circuit_array_shape(resolved)
                } else {
                    Type::from_type_vec_preserve_untyped(resolved)
                }
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|t| Self::substitute_self_type(t, receiver_type))
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(Self::substitute_self_type(
                inner,
                receiver_type,
            )))),
            Type::Hash(Some(k), Some(v)) => Type::Hash(
                Some(Box::new(Self::substitute_self_type(k, receiver_type))),
                Some(Box::new(Self::substitute_self_type(v, receiver_type))),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|t| Self::substitute_self_type(t, receiver_type))
                    .collect(),
            ),
            Type::DeferredSafeNavigation(receiver, result) => Type::DeferredSafeNavigation(
                Box::new(Self::substitute_self_type(receiver, receiver_type)),
                Box::new(Self::substitute_self_type(result, receiver_type)),
            ),
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(Self::substitute_self_type(block, receiver_type)),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: Self::substitute_self_type(&field.value, receiver_type),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    /// The caller-context walk resolves parameter refs, source-method return refs, and calls
    /// on a receiver (`self.name` in a file without `name`). Every other
    /// node is rebuilt from its children, which reproduces the input exactly — except
    /// `Type::Union`, which goes back through `from_type_vec_preserve_untyped` and can
    /// come out re-normalized. A subtree with neither is handed straight back.
    fn call_site_walk_is_identity(ty: &Type, resolve_method_return_refs: bool) -> bool {
        match ty {
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::Union(_)
            | Type::TruthyProjection(..)
            | Type::FalsyProjection(..)
            | Type::NonNilProjection(..)
            | Type::OrWriteReader(..)
            | Type::DeferredSafeNavigation(..)
            | Type::BlockCallRef(..) => false,
            Type::MethodReturnRef(..) => !resolve_method_return_refs,
            Type::Intersection(parts) | Type::Tuple(parts) => parts
                .iter()
                .all(|part| Self::call_site_walk_is_identity(part, resolve_method_return_refs)),
            Type::Array(Some(inner)) => {
                Self::call_site_walk_is_identity(inner, resolve_method_return_refs)
            }
            Type::Hash(key, value) => {
                key.as_deref().is_none_or(|key| {
                    Self::call_site_walk_is_identity(key, resolve_method_return_refs)
                }) && value.as_deref().is_none_or(|value| {
                    Self::call_site_walk_is_identity(value, resolve_method_return_refs)
                })
            }
            Type::Record(fields) => fields.iter().all(|field| {
                Self::call_site_walk_is_identity(&field.value, resolve_method_return_refs)
            }),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::SplatRef(subject) => {
                Self::call_site_walk_is_identity(subject, resolve_method_return_refs)
            }
            Type::ReceiverMethodRef(..) => false,
            Type::Proc(proc_type) => {
                Self::call_site_walk_is_identity(&proc_type.return_type, resolve_method_return_refs)
            }
            _ => true,
        }
    }

    fn type_contains_receiver_method_ref(ty: &Type, method_name: Sym) -> bool {
        match ty {
            Type::ReceiverMethodRef(receiver, name) => {
                *name == method_name
                    || Self::type_contains_receiver_method_ref(receiver, method_name)
            }
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_receiver_method_ref(receiver, method_name)
                    || Self::type_contains_receiver_method_ref(result, method_name)
            }
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => parts
                .iter()
                .any(|part| Self::type_contains_receiver_method_ref(part, method_name)),
            Type::Array(Some(inner)) => Self::type_contains_receiver_method_ref(inner, method_name),
            Type::Hash(key, value) => {
                key.as_deref()
                    .is_some_and(|ty| Self::type_contains_receiver_method_ref(ty, method_name))
                    || value
                        .as_deref()
                        .is_some_and(|ty| Self::type_contains_receiver_method_ref(ty, method_name))
            }
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_receiver_method_ref(&field.value, method_name)),
            Type::PatternIndexRef(inner, _)
            | Type::PatternRestRef(inner)
            | Type::PatternTrailingRef(inner, _)
            | Type::BlockYieldRef(inner, _)
            | Type::PatternKeyRef(inner, _)
            | Type::PatternKeyRestRef(inner, _)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => Self::type_contains_receiver_method_ref(inner, method_name),
            Type::Proc(proc_type) => {
                Self::type_contains_receiver_method_ref(&proc_type.return_type, method_name)
            }
            Type::Generic { args, .. } => args
                .iter()
                .any(|arg| Self::type_contains_receiver_method_ref(arg, method_name)),
            _ => false,
        }
    }

    fn resolve_call_site_type_from_caller_context(
        &self,
        call_site: &CallSite,
        ty: &Type,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Type {
        if Self::call_site_walk_is_identity(ty, true) {
            return ty.clone();
        }
        let memo_key = call_site.caller_context.as_deref().map(|ctx| {
            (
                ctx.class_name.clone(),
                ctx.method_name.clone(),
                ctx.method_is_singleton,
                ty.clone(),
            )
        });
        if let Some(key) = &memo_key {
            let hit = CALLER_CTX_MEMO.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .and_then(|memo| memo.get(key).cloned())
            });
            if let Some(hit) = hit {
                return hit;
            }
        }
        let resolved =
            self.resolve_call_site_type_from_caller_context_uncached(call_site, ty, visiting);
        if let Some(key) = memo_key {
            CALLER_CTX_MEMO.with(|cell| {
                if let Some(memo) = cell.borrow_mut().as_mut() {
                    memo.insert(key, resolved.clone());
                }
            });
        }
        resolved
    }

    pub(crate) fn resolve_keyword_rest_shape_for_call_site(
        &self,
        call_site: &CallSite,
        shape: &Type,
    ) -> Type {
        self.resolve_call_site_type_from_caller_context(call_site, shape, &mut FxHashSet::default())
    }

    fn resolve_call_site_type_from_caller_context_uncached(
        &self,
        call_site: &CallSite,
        ty: &Type,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Type {
        // A caller in a module runs on any class that mixes the module in.
        if let Some(module) = ty.module_self_class_owner() {
            return match self.module_self_class_of_mixers(module.as_str()) {
                Type::Untyped => ty.clone(),
                classes => classes,
            };
        }
        match ty {
            Type::BlockCallRef(call, _) if !self.call_reads_own_block(call) => {
                self.resolve_call_site_type_from_caller_context(call_site, call, visiting)
            }
            Type::BlockCallRef(call, block) => {
                let Type::MethodReturnRef(class_name, method_name) = &**call else {
                    return ty.clone();
                };
                let block =
                    self.resolve_call_site_type_from_caller_context(call_site, block, visiting);
                let walked = Type::BlockCallRef(call.clone(), Box::new(block));
                let key = (class_name.to_string(), method_name.to_string(), false);
                if !visiting.insert(key.clone()) {
                    return walked;
                }
                let resolved = self.resolve_deferred_refs_for_context(class_name, false, &walked);
                visiting.remove(&key);
                if Self::is_concrete_for_global_resolve(&resolved) {
                    resolved
                } else {
                    walked
                }
            }
            Type::MethodReturnRef(class_name, method_name) => {
                let key = (class_name.to_string(), method_name.to_string(), false);
                if !visiting.insert(key.clone()) {
                    return ty.clone();
                }
                let resolved = self.resolve_deferred_refs_for_context(class_name, false, ty);
                visiting.remove(&key);
                if !Self::is_concrete_for_global_resolve(&resolved) {
                    ty.clone()
                } else {
                    resolved
                }
            }
            Type::ParamRef(idx) => self
                .resolve_caller_positional_param_type(call_site, *idx, visiting)
                .unwrap_or(Type::Untyped),
            Type::IvarRef(_) => {
                let Some(ctx) = call_site.caller_context.as_deref() else {
                    return ty.clone();
                };
                let resolved = self.resolve_deferred_refs_for_context(
                    &ctx.class_name,
                    ctx.method_is_singleton,
                    ty,
                );
                // The caller's flow facts are gone here, so a nilable ivar would lose its guard.
                if Self::is_concrete_for_global_resolve(&resolved) && !Type::contains_nil(&resolved)
                {
                    resolved
                } else {
                    ty.clone()
                }
            }
            Type::KeywordParamRef(name) => self
                .resolve_caller_keyword_param_type(call_site, name, visiting)
                .unwrap_or(Type::Untyped),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| {
                        self.resolve_call_site_type_from_caller_context(call_site, part, visiting)
                    })
                    .collect(),
            ),
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|part| {
                        self.resolve_call_site_type_from_caller_context(call_site, part, visiting)
                    })
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                self.resolve_call_site_type_from_caller_context(call_site, inner, visiting),
            ))),
            Type::Hash(Some(key), Some(value)) => Type::Hash(
                Some(Box::new(self.resolve_call_site_type_from_caller_context(
                    call_site, key, visiting,
                ))),
                Some(Box::new(self.resolve_call_site_type_from_caller_context(
                    call_site, value, visiting,
                ))),
            ),
            Type::Hash(Some(key), None) => Type::Hash(
                Some(Box::new(self.resolve_call_site_type_from_caller_context(
                    call_site, key, visiting,
                ))),
                None,
            ),
            Type::Hash(None, Some(value)) => Type::Hash(
                None,
                Some(Box::new(self.resolve_call_site_type_from_caller_context(
                    call_site, value, visiting,
                ))),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|elem| {
                        self.resolve_call_site_type_from_caller_context(call_site, elem, visiting)
                    })
                    .collect(),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: self.resolve_call_site_type_from_caller_context(
                            call_site,
                            &field.value,
                            visiting,
                        ),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::PatternIndexRef(subject, index) => {
                let resolved =
                    self.resolve_call_site_type_from_caller_context(call_site, subject, visiting);
                if Self::is_answered_block_yield(subject, &resolved) {
                    Self::resolve_pattern_index_ref(&resolved, *index)
                } else {
                    Type::PatternIndexRef(Box::new(resolved), *index)
                }
            }
            Type::PatternRestRef(subject) => {
                let resolved =
                    self.resolve_call_site_type_from_caller_context(call_site, subject, visiting);
                if Self::is_answered_block_yield(subject, &resolved) {
                    Self::resolve_pattern_rest_ref(&resolved)
                } else {
                    Type::PatternRestRef(Box::new(resolved))
                }
            }
            Type::SplatRef(subject) => self.resolve_splat_parts(
                &self.resolve_call_site_type_from_caller_context(call_site, subject, visiting),
            ),
            Type::BlockYieldRef(call, spread) => self.resolve_block_yield_with_known_receiver(
                Type::block_yield_with_receiver(call, *spread, |receiver| {
                    self.resolve_call_site_type_from_caller_context(call_site, receiver, visiting)
                }),
            ),
            Type::PatternTrailingRef(subject, from_end) => {
                let resolved =
                    self.resolve_call_site_type_from_caller_context(call_site, subject, visiting);
                if Self::is_answered_block_yield(subject, &resolved) {
                    Self::resolve_pattern_trailing_ref(&resolved, *from_end)
                } else {
                    Type::PatternTrailingRef(Box::new(resolved), *from_end)
                }
            }
            Type::PatternKeyRef(subject, key) => Type::PatternKeyRef(
                Box::new(
                    self.resolve_call_site_type_from_caller_context(call_site, subject, visiting),
                ),
                key.clone(),
            ),
            Type::PatternKeyRestRef(subject, keys) => Type::PatternKeyRestRef(
                Box::new(
                    self.resolve_call_site_type_from_caller_context(call_site, subject, visiting),
                ),
                keys.clone(),
            ),
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver = self.resolve_call_site_type_from_caller_context(
                    call_site,
                    receiver_type,
                    visiting,
                );
                if PARAM_TABLE_MODE.with(|cell| cell.get())
                    && Self::type_contains_receiver_method_ref(&resolved_receiver, *method_name)
                {
                    Type::ReceiverMethodRef(receiver_type.clone(), *method_name)
                } else {
                    let resolved_return = Self::type_to_class_name(&resolved_receiver)
                        .and_then(|receiver_class| {
                            let key = (receiver_class.clone(), method_name.to_string(), false);
                            if !visiting.insert(key.clone()) {
                                return None;
                            }
                            // `self` and `instance` in the return are the receiver (`dup`,
                            // `Model.create`).
                            let prefer_singleton = matches!(resolved_receiver, Type::Singleton(_));
                            let resolved = self
                                .lookup_argless_receiver_return(
                                    &receiver_class,
                                    method_name,
                                    prefer_singleton,
                                )
                                .filter(|return_type| {
                                    !self.return_names_ancestor_owner(
                                        &receiver_class,
                                        method_name.as_str(),
                                        prefer_singleton,
                                        return_type,
                                    )
                                })
                                .map(|return_type| {
                                    let return_type = Self::deferred_self_return(
                                        &return_type,
                                        &resolved_receiver,
                                    );
                                    self.resolve_call_site_type_from_caller_context(
                                        call_site,
                                        &return_type,
                                        visiting,
                                    )
                                });
                            visiting.remove(&key);
                            resolved
                        })
                        .filter(Self::is_concrete_for_global_resolve);
                    resolved_return.unwrap_or_else(|| {
                        Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name)
                    })
                }
            }
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_call_site_type_from_caller_context(call_site, part, visiting)
                })
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                self.resolve_call_site_type_from_caller_context(call_site, return_type, visiting)
            }))),
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                let resolved_inner =
                    self.resolve_call_site_type_from_caller_context(call_site, inner, visiting);
                if Self::type_contains_param_ref(&resolved_inner)
                    || Self::type_needs_deferred_resolution(&resolved_inner)
                {
                    match ty {
                        Type::TruthyProjection(_) => {
                            Type::TruthyProjection(Box::new(resolved_inner))
                        }
                        Type::FalsyProjection(_) => Type::FalsyProjection(Box::new(resolved_inner)),
                        Type::NonNilProjection(_) => {
                            Type::NonNilProjection(Box::new(resolved_inner))
                        }
                        Type::OrWriteReader(_) => Type::OrWriteReader(Box::new(resolved_inner)),
                        _ => unreachable!(),
                    }
                } else {
                    let projected = match ty {
                        Type::TruthyProjection(_) => Type::project_truthy(&resolved_inner),
                        Type::FalsyProjection(_) => Type::project_falsy(&resolved_inner),
                        Type::NonNilProjection(_) => Some(Type::project_non_nil(&resolved_inner)),
                        Type::OrWriteReader(_) => Type::project_or_write_reader(&resolved_inner),
                        _ => unreachable!(),
                    };
                    projected.unwrap_or(Type::Bot)
                }
            }
            _ => ty.clone(),
        }
    }

    fn resolve_caller_positional_param_type(
        &self,
        call_site: &CallSite,
        index: usize,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Option<Type> {
        let context = call_site.caller_context.as_ref()?;
        let params = self.resolve_method_params_with_caller_context(
            context.class_name.as_ref(),
            context.method_name.as_ref(),
            context.method_is_singleton,
            ParamSelector::Positional(index),
            visiting,
        )?;
        params
            .into_iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .nth(index)
            .map(|param| param.param_type)
    }

    fn resolve_caller_keyword_param_type(
        &self,
        call_site: &CallSite,
        name: &str,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Option<Type> {
        let context = call_site.caller_context.as_ref()?;
        let params = self.resolve_method_params_with_caller_context(
            context.class_name.as_ref(),
            context.method_name.as_ref(),
            context.method_is_singleton,
            ParamSelector::Keyword(name),
            visiting,
        )?;
        params
            .into_iter()
            .find(|param| {
                param.name == name
                    && matches!(
                        param.kind,
                        ParamKind::KeywordRequired | ParamKind::KeywordOptional
                    )
            })
            .map(|param| param.param_type)
    }

    /// The parameters of a caller, of which the call site reads only `selector`. Outside the
    /// table and the frozen cache the others come back `untyped` without being resolved.
    fn resolve_method_params_with_caller_context(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        selector: ParamSelector<'_>,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Option<Vec<Param>> {
        let _guard = ResolveDepthGuard::enter()?;
        let table_key = (
            self.shared_name(class_name),
            self.shared_name(method_name),
            is_singleton,
        );
        if PARAM_TABLE_MODE.with(|cell| cell.get()) {
            note_param_table_read(table_key.clone());
            return self.resolve_params_cache.get(&table_key);
        }
        if self
            .resolve_params_cache_frozen
            .load(std::sync::atomic::Ordering::Acquire)
            && let Some(params) = self.resolve_params_cache.get(&table_key)
        {
            return Some(params);
        }
        let key = (
            class_name.to_string(),
            method_name.to_string(),
            is_singleton,
        );
        if !visiting.insert(key.clone()) {
            return None;
        }
        let params = self
            .lookup_method_def(class_name, method_name, is_singleton)
            .map(|method| {
                self.resolve_selected_params(class_name, method, Some(selector), visiting)
            });
        visiting.remove(&key);
        params
    }

    /// consults the call-site index (classes below the threshold return `None`->linear scan).
    fn matching_call_site_indices(
        &self,
        class_name: &str,
        data: &ClassData,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Vec<u32>> {
        if data.call_sites.len() < CallSiteIndexCache::LINEAR_SCAN_THRESHOLD {
            return None;
        }
        let shard = self.call_site_index.shard(class_name);
        if let Ok(guard) = shard.read()
            && let Some(entry) = guard.get(class_name)
            && entry.0 == data.call_sites_revision
        {
            return Some(
                entry
                    .1
                    .get(&(self.shared_name(method_name), is_singleton))
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        let mut grouped: FxHashMap<(SharedName, bool), Vec<u32>> = FxHashMap::default();
        for (idx, site) in data.call_sites.iter().enumerate() {
            grouped
                .entry((site.method_name.clone(), site.method_is_singleton))
                .or_default()
                .push(idx as u32);
        }
        let result = grouped
            .get(&(self.shared_name(method_name), is_singleton))
            .cloned()
            .unwrap_or_default();
        if let Ok(mut guard) = shard.write() {
            guard.insert(
                self.shared_name(class_name),
                std::sync::Arc::new((data.call_sites_revision, grouped)),
            );
        }
        Some(result)
    }

    fn resolve_params(&self, class_name: &str, method: &MethodDef) -> Vec<Param> {
        let Some(_guard) = ResolveDepthGuard::enter() else {
            return Vec::new();
        };
        if PARAM_TABLE_MODE.with(|cell| cell.get()) {
            let table_key = (
                self.shared_name(class_name),
                self.shared_name(method.name.as_str()),
                method.is_singleton,
            );
            note_param_table_read(table_key.clone());
            // table mode: the solver writes in bulk at round end; misses wait for a wake.
            return self
                .resolve_params_cache
                .get(&table_key)
                .unwrap_or_default();
        }
        let _memo_scope = CallerCtxMemoScope::enter();
        let cache_key = (
            self.shared_name(class_name),
            self.shared_name(method.name.as_str()),
            method.is_singleton,
        );
        if let Some(cached) = self.resolve_params_cache.get(&cache_key) {
            return cached;
        }
        let mut visiting = FxHashSet::default();
        let key = (
            class_name.to_string(),
            method.name.to_string(),
            method.is_singleton,
        );
        visiting.insert(key.clone());
        let params = self.resolve_params_inner(class_name, method, &mut visiting);
        visiting.remove(&key);
        // writing to the frozen cache would insert in a scheduling-dependent order, making parallel render nondeterministic.
        if !self
            .resolve_params_cache_frozen
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            // LSP long-lived cache cap: deep `Vec<Param>`s are the dominant driver of unbounded growth.
            self.resolve_params_cache.insert_capped(
                cache_key,
                params.clone(),
                Self::RESOLVE_PARAMS_CACHE_CAP / 16,
            );
        }
        params
    }

    // CLI batch: prewarm the param cache in a pure context, then freeze it (prevents nondeterminism in parallel render).
    pub fn prewarm_and_freeze_resolve_params(&self) {
        use rayon::prelude::*;

        self.resolve_params_cache_frozen
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // cache from an early phase reflects pre-global-resolution state -> recomputing is fresher.
        self.resolve_params_cache.clear();
        // prewarm jobs are granular at (class, method) (avoids one huge class becoming a serial tail as a single task).
        let prewarm_start = std::time::Instant::now();
        // every class gets a table entry (nested resolution may query any method; prevents permanent placeholders).
        let mut jobs: Vec<(&Sym, &MethodDef, usize)> = self
            .class_data
            .iter()
            .flat_map(|(class_name, data)| {
                data.methods
                    .iter()
                    .map(move |method| (class_name, method.as_ref(), data.call_sites.len()))
            })
            .collect();
        // prewarm LPT scheduling: avoids adjacent jobs for the same class being serialized onto one rayon worker (values are unaffected).
        // The parallel sort is stable too, so it gives the same order.
        jobs.par_sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| a.0.cmp(b.0))
                .then_with(|| a.1.name.cmp(&b.1.name))
                .then_with(|| a.1.is_singleton.cmp(&b.1.is_singleton))
        });
        let job_timing = std::env::var_os("TYDA_PREWARM_JOB_TIMING").is_some();
        let round_timing = std::env::var_os("TYDA_RESOLUTION_TIMING").is_some();

        // param table Jacobi: evaluate in table mode, write in bulk at round end, re-evaluate only when a read entry changed.
        type SolverResult = (
            usize,
            Option<Vec<Param>>,
            Vec<(SharedName, SharedName, bool)>,
        );
        // Built once: the rounds look keys up many times, and each lookup may allocate.
        let job_keys: Vec<(SharedName, SharedName, bool)> = jobs
            .par_iter()
            .map(|&(class_name, method, _)| {
                (
                    self.shared_name(class_name),
                    self.shared_name(method.name.as_str()),
                    method.is_singleton,
                )
            })
            .collect();
        let job_key = |job_idx: usize| job_keys[job_idx].clone();
        let mut wake_keys: Vec<Vec<(SharedName, SharedName, bool)>> = vec![Vec::new(); jobs.len()];
        let mut eval_set: Vec<usize> = (0..jobs.len()).collect();
        // cyclic param feedback causes union growth -> the refinement cap converges deterministically, matching legacy behavior.
        const MAX_KEY_REFINEMENTS: u32 = 8;
        let mut refinement_counts: FxHashMap<(SharedName, SharedName, bool), u32> =
            FxHashMap::default();
        let mut frozen_keys: FxHashSet<(SharedName, SharedName, bool)> = FxHashSet::default();
        // defer hub methods (thousands of call sites) until the light tier converges (avoids re-running every round; convergence is unaffected).
        const HUB_CALL_SITE_THRESHOLD: usize = 1000;
        let mut deferred_hubs: FxHashSet<usize> = FxHashSet::default();
        const ROUND_BACKSTOP: usize = 64;
        for round in 0..=ROUND_BACKSTOP {
            if round == ROUND_BACKSTOP {
                crate::guard_stats::hit(crate::guard_stats::Guard::ParamRoundBackstop);
                eprintln!(
                    "tyda: param fixpoint did not settle after {ROUND_BACKSTOP} rounds; freezing current table"
                );
                break;
            }
            if round > 0 {
                let light: Vec<usize> = eval_set
                    .iter()
                    .copied()
                    .filter(|&job_idx| jobs[job_idx].2 < HUB_CALL_SITE_THRESHOLD)
                    .collect();
                if light.is_empty() {
                    // Only hubs are awake: run them all now.
                    eval_set.extend(deferred_hubs.drain());
                    eval_set.sort_unstable();
                    eval_set.dedup();
                } else {
                    for &job_idx in &eval_set {
                        if jobs[job_idx].2 >= HUB_CALL_SITE_THRESHOLD {
                            deferred_hubs.insert(job_idx);
                        }
                    }
                    eval_set = light;
                }
            }
            if eval_set.is_empty() {
                break;
            }
            let round_start = std::time::Instant::now();
            let results: Vec<SolverResult> = eval_set
                .par_iter()
                .with_max_len(1)
                .map(|&job_idx| {
                    let (class_name, method, _) = jobs[job_idx];
                    let Some(_guard) = ResolveDepthGuard::enter() else {
                        return (job_idx, None, Vec::new());
                    };
                    let job_start = job_timing.then(std::time::Instant::now);
                    let table_scope = ParamTableScope::enter();
                    let _memo_scope = CallerCtxMemoScope::enter();
                    let mut visiting = FxHashSet::default();
                    visiting.insert((
                        class_name.to_string(),
                        method.name.to_string(),
                        method.is_singleton,
                    ));
                    let params = self.resolve_params_inner(class_name, method, &mut visiting);
                    let reads = ParamTableScope::take_reads();
                    drop(table_scope);
                    if let Some(job_start) = job_start {
                        let elapsed = job_start.elapsed();
                        if elapsed.as_millis() >= 100 {
                            eprintln!(
                                "prewarm-job {class_name}#{} ({}): {:.3}s",
                                method.name,
                                if method.is_singleton { "s" } else { "i" },
                                elapsed.as_secs_f64()
                            );
                        }
                    }
                    (job_idx, Some(params), reads)
                })
                .collect();
            let mut changed_keys: FxHashSet<(SharedName, SharedName, bool)> = FxHashSet::default();
            let mut update_count = 0usize;
            for (job_idx, params, reads) in results {
                wake_keys[job_idx] = reads;
                let Some(params) = params else {
                    continue;
                };
                let key = job_key(job_idx);
                if frozen_keys.contains(&key) {
                    continue;
                }
                if !self.resolve_params_cache.holds(&key, &params) {
                    self.resolve_params_cache
                        .insert_uncapped(key.clone(), params);
                    let count = refinement_counts.entry(key.clone()).or_insert(0);
                    *count += 1;
                    if *count >= MAX_KEY_REFINEMENTS {
                        crate::guard_stats::hit(crate::guard_stats::Guard::KeyRefinements);
                        frozen_keys.insert(key.clone());
                    }
                    changed_keys.insert(key);
                    update_count += 1;
                }
            }
            if round_timing {
                eprintln!(
                    "param-fixpoint round {round}: evaluated={} updates={update_count} {:.3}s",
                    eval_set.len(),
                    round_start.elapsed().as_secs_f64()
                );
            }
            if changed_keys.is_empty() && deferred_hubs.is_empty() {
                break;
            }
            eval_set = (0..jobs.len())
                .filter(|&job_idx| {
                    // Most jobs read no other entry, so their key is not built at all.
                    let reads = &wake_keys[job_idx];
                    !reads.is_empty()
                        && !frozen_keys.contains(&job_keys[job_idx])
                        && reads.iter().any(|key| changed_keys.contains(key))
                })
                .collect();
        }
        self.resolve_params_cache_frozen
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if round_timing {
            eprintln!(
                "param-prewarm: {} entries {:.3}s",
                jobs.len(),
                prewarm_start.elapsed().as_secs_f64()
            );
        }
    }

    /// `LocalEnv.new(@lenv.file_context)` passes back what `initialize` stored from this
    /// parameter (`@file_context = file_context`), so it adds nothing to the parameter.
    fn reads_back_initialize_param(
        &self,
        class_name: &str,
        method: &MethodDef,
        index: usize,
        arg: &Type,
        call_site: &CallSite,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> bool {
        let Type::ReceiverMethodRef(receiver, reader) = arg else {
            return false;
        };
        if method.name != "initialize" || method.is_singleton {
            return false;
        }
        let Some(param) = method.param_infos.get(index) else {
            return false;
        };
        let reads_param_ivar = self
            .attr_ivar_name_through_ancestors(class_name, reader.as_str(), false)
            .is_some_and(|ivar| ivar.strip_prefix('@') == Some(param.name.as_str()));
        reads_param_ivar
            && matches!(
                self.resolve_call_site_type_from_caller_context(call_site, receiver, visiting),
                Type::Class(name) if name.as_str() == class_name
            )
    }

    fn resolve_params_inner(
        &self,
        class_name: &str,
        method: &MethodDef,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Vec<Param> {
        self.resolve_selected_params(class_name, method, None, visiting)
    }

    /// The index in `param_infos` of the parameter `selector` reads.
    fn selected_param_index(
        param_infos: &[ParamInfo],
        selector: ParamSelector<'_>,
    ) -> Option<usize> {
        match selector {
            ParamSelector::Positional(position) => param_infos
                .iter()
                .enumerate()
                .filter(|(_, pi)| {
                    matches!(
                        pi.kind,
                        ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                    )
                })
                .nth(position)
                .map(|(index, _)| index),
            ParamSelector::Keyword(name) => param_infos.iter().position(|pi| {
                pi.name == name
                    && matches!(
                        pi.kind,
                        ParamKind::KeywordRequired | ParamKind::KeywordOptional
                    )
            }),
        }
    }

    /// The argument types each positional parameter of `method` receives from its call sites.
    fn positional_arg_types(
        &self,
        class_name: &str,
        data: &ClassData,
        method: &MethodDef,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Vec<Vec<Type>> {
        let positional_count = Self::positional_param_count(&method.param_infos);
        let mut param_types: Vec<Vec<Type>> = vec![Vec::new(); positional_count];
        let site_iter = self
            .method_call_sites(class_name, data, method.name.as_str(), method.is_singleton)
            .chain(self.ancestor_self_call_sites(
                class_name,
                method.name.as_str(),
                method.is_singleton,
            ));
        for call_site in site_iter {
            if call_site.method_name.as_ref() == method.name.as_str()
                && call_site.method_is_singleton == method.is_singleton
            {
                // skip resolving remaining call sites once the union cap saturates (avoids wasted CPU after a hub method is already pinned to untyped by the cap).
                if positional_count > 0
                    && param_types
                        .iter()
                        .all(|types| Type::union_parts_saturated(types))
                {
                    break;
                }
                // skip self-referential call sites (re-entering params into the same method would recurse infinitely, e.g. with duplicate `def self.`/`class_methods`).
                if let Some(ctx) = call_site.caller_context.as_ref()
                    && ctx.class_name.as_ref() == class_name
                    && ctx.method_name.as_ref() == method.name.as_str()
                    && ctx.method_is_singleton == method.is_singleton
                {
                    continue;
                }
                let resolved_arg_types = self
                    .call_site_argument_evidence(call_site, &method.param_infos)
                    .into_iter()
                    .enumerate()
                    .map(|(index, ty)| {
                        if self.reads_back_initialize_param(
                            class_name, method, index, &ty, call_site, visiting,
                        ) {
                            return Type::Bot;
                        }
                        self.resolve_call_site_type_from_caller_context(call_site, &ty, visiting)
                    })
                    .collect::<Vec<_>>();
                let mut resolved_arg_types = resolved_arg_types;
                let mut open_splat = call_site.open_splat;
                // An open splat of a value known only later spreads once the value is a tuple.
                if let Some(index) = open_splat.map(usize::from)
                    && let Some(Type::SplatRef(parts)) = call_site.arg_types.get(index)
                    && index < resolved_arg_types.len()
                    && let Type::Tuple(resolved_parts) =
                        self.resolve_call_site_type_from_caller_context(call_site, parts, visiting)
                    && let [Type::Tuple(elems)] = resolved_parts.as_slice()
                {
                    resolved_arg_types.splice(index..=index, elems.iter().cloned());
                    open_splat = None;
                }
                Self::merge_resolved_positional_arg_types(
                    &mut param_types,
                    &resolved_arg_types,
                    open_splat,
                    &method.param_infos,
                );
            }
        }
        for types in &mut param_types {
            types.retain(|ty| *ty != Type::Bot);
        }
        param_types
    }

    /// Resolves the parameters of `method`. With a `selector` the caller reads one parameter
    /// only, and the others stay `untyped`: resolving them too would follow every reader and
    /// call site they depend on, and each of those asks for one parameter of this method again.
    fn resolve_selected_params(
        &self,
        class_name: &str,
        method: &MethodDef,
        selector: Option<ParamSelector<'_>>,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Vec<Param> {
        if method.param_infos.is_empty() {
            return Vec::new();
        }
        let lone = match selector {
            None => None,
            Some(selector) => {
                let Some(index) = Self::selected_param_index(&method.param_infos, selector) else {
                    return Vec::new();
                };
                // A default that reads another parameter needs the positional ones before it.
                method.param_infos[index]
                    .default_type
                    .as_ref()
                    .is_none_or(|default| !Self::type_contains_param_ref(default))
                    .then_some(index)
            }
        };
        let skipped = |index: usize| lone.is_some_and(|lone| lone != index);
        let unresolved = |pi: &ParamInfo| Param {
            name: pi.name.clone(),
            param_type: Type::Untyped,
            kind: pi.kind,
        };

        let Some(data) = self.class_data.get(class_name) else {
            return method
                .param_infos
                .iter()
                .map(|pi| Param {
                    name: pi.name.clone(),
                    param_type: pi.default_type.clone().unwrap_or(Type::Untyped),
                    kind: pi.kind,
                })
                .collect();
        };

        if method.has_annotation() {
            let param_names = method.effective_param_names();
            return method
                .param_infos
                .iter()
                .enumerate()
                .map(|(i, param_info)| {
                    if skipped(i) {
                        return unresolved(param_info);
                    }
                    let mut ty = data
                        .cold()
                        .annotated_params
                        .get(&(method.name, method.is_singleton))
                        .and_then(|params| params.get(&i))
                        .cloned()
                        .unwrap_or(Type::Untyped);
                    if ty == Type::Untyped
                        && let Some(default_ty) = method
                            .param_infos
                            .get(i)
                            .and_then(|pi| pi.default_type.clone())
                    {
                        // Struct/Data synthesized `initialize`/`with`: resolve `default_type`'s ivar deferred ref symmetrically to the reader.
                        ty = if Self::type_is_deferred_ref(&default_ty) {
                            let resolved = self.resolve_deferred_refs_for_context(
                                class_name,
                                method.is_singleton,
                                &default_ty,
                            );
                            if Self::is_concrete_for_global_resolve(&resolved) {
                                resolved
                            } else {
                                Type::Untyped
                            }
                        } else {
                            default_ty
                        };
                    }
                    let kind = method
                        .param_infos
                        .get(i)
                        .map(|pi| pi.kind)
                        .unwrap_or(ParamKind::Required);
                    Param {
                        name: param_names
                            .get(i)
                            .cloned()
                            .unwrap_or_else(|| param_info.name.clone()),
                        param_type: ty,
                        kind,
                    }
                })
                .collect();
        }

        // A lone keyword parameter takes nothing from the positional arguments.
        let reads_positional_args = lone.is_none_or(|lone| {
            matches!(
                method.param_infos[lone].kind,
                ParamKind::Required | ParamKind::Optional | ParamKind::Rest
            )
        });
        let positional_count = Self::positional_param_count(&method.param_infos);
        let param_types = if reads_positional_args {
            self.positional_arg_types(class_name, data, method, visiting)
        } else {
            vec![Vec::new(); positional_count]
        };

        let mut positional_idx = 0;
        let mut resolved_positional_types = Vec::new();
        method
            .param_infos
            .iter()
            .enumerate()
            .map(|(index, pi)| {
                if skipped(index) {
                    if matches!(
                        pi.kind,
                        ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                    ) {
                        positional_idx += 1;
                        resolved_positional_types.push(Type::Untyped);
                    }
                    return unresolved(pi);
                }
                let passthrough_type = (method.name == "initialize" && !method.is_singleton)
                    .then(|| self.resolve_initialize_param_passthrough_type(class_name, &pi.name))
                    .flatten();
                let resolved_default_type = pi
                    .default_type
                    .as_ref()
                    .map(|ty| Self::substitute_param_refs_static(ty, &resolved_positional_types));
                let (ty, kind) = match pi.kind {
                    ParamKind::Required => {
                        let mut ty = if positional_idx < param_types.len()
                            && !param_types[positional_idx].is_empty()
                        {
                            Type::merge_param_arg_vec(param_types[positional_idx].clone())
                                .widen_arg_for_param()
                        } else {
                            Type::Untyped
                        };
                        if ty == Type::Untyped
                            && let Some(ref passthrough_ty) = passthrough_type
                        {
                            ty = passthrough_ty.clone();
                        }
                        if ty == Type::Untyped
                            && let Some(ref default_ty) = pi.default_type
                        {
                            ty = default_ty.clone();
                        }
                        positional_idx += 1;
                        (ty, ParamKind::Required)
                    }
                    ParamKind::Optional => {
                        let mut ty = if positional_idx < param_types.len()
                            && !param_types[positional_idx].is_empty()
                        {
                            Type::merge_param_arg_vec(param_types[positional_idx].clone())
                                .widen_arg_for_param()
                        } else {
                            Type::Untyped
                        };
                        positional_idx += 1;
                        if ty == Type::Untyped
                            && let Some(ref passthrough_ty) = passthrough_type
                        {
                            ty = passthrough_ty.clone();
                        }
                        if let Some(ref default_ty) = resolved_default_type {
                            let default_ty = default_ty.clone().widen_arg_for_param();
                            if ty == Type::Untyped {
                                ty = default_ty;
                            } else {
                                ty = ty.union_with(default_ty);
                            }
                        }
                        (ty, ParamKind::Optional)
                    }
                    ParamKind::Rest => {
                        let ty = if positional_idx < param_types.len()
                            && !param_types[positional_idx].is_empty()
                        {
                            Type::merge_param_arg_vec(param_types[positional_idx].clone())
                                .widen_arg_for_param()
                        } else {
                            passthrough_type.clone().unwrap_or(Type::Untyped)
                        };
                        positional_idx += 1;
                        (ty, ParamKind::Rest)
                    }
                    ParamKind::KeywordRequired => {
                        let mut ty = self.resolve_keyword_param_type(
                            class_name,
                            data,
                            &method.name,
                            method.is_singleton,
                            &pi.name,
                            visiting,
                        );
                        if ty == Type::Untyped
                            && let Some(ref passthrough_ty) = passthrough_type
                        {
                            ty = passthrough_ty.clone();
                        }
                        (ty, ParamKind::KeywordRequired)
                    }
                    ParamKind::KeywordOptional => {
                        let call_ty = self.resolve_keyword_param_type(
                            class_name,
                            data,
                            &method.name,
                            method.is_singleton,
                            &pi.name,
                            visiting,
                        );
                        let ty = if call_ty == Type::Untyped {
                            let passthrough_ty = passthrough_type.clone().unwrap_or(Type::Untyped);
                            if passthrough_ty == Type::Untyped {
                                resolved_default_type.clone().unwrap_or(Type::Untyped)
                            } else if let Some(ref default_ty) = resolved_default_type {
                                passthrough_ty.union_with(default_ty.clone())
                            } else {
                                passthrough_ty
                            }
                        } else if let Some(ref default_ty) = resolved_default_type {
                            call_ty.union_with(default_ty.clone())
                        } else {
                            call_ty
                        };
                        (ty, ParamKind::KeywordOptional)
                    }
                    ParamKind::DoubleRest => {
                        let named: HashSet<&str> = method
                            .param_infos
                            .iter()
                            .filter(|p| {
                                matches!(
                                    p.kind,
                                    ParamKind::KeywordRequired | ParamKind::KeywordOptional
                                )
                            })
                            .map(|p| p.name.as_str())
                            .collect();
                        let mut values: Vec<Type> = Vec::new();
                        for site in data.call_sites.iter().filter(|site| {
                            site.method_name.as_ref() == method.name.as_str()
                                && site.method_is_singleton == method.is_singleton
                        }) {
                            for (name, ty) in &site.keyword_arg_types {
                                if named.contains(name.as_ref()) {
                                    continue;
                                }
                                values.push(self.keyword_argument_evidence(ty).into_owned());
                            }
                            if let Some(shape) = site.keyword_rest_shape.as_deref() {
                                let resolved_shape = self
                                    .resolve_call_site_type_from_caller_context(
                                        site, shape, visiting,
                                    );
                                let mut append_record_values = |fields: &[RecordField]| {
                                    for field in fields {
                                        if let RecordKey::Symbol(name) = &field.key
                                            && !named.contains(name.as_str())
                                        {
                                            values.push(field.value.clone());
                                        }
                                    }
                                };
                                match &resolved_shape {
                                    Type::Record(fields) => append_record_values(fields),
                                    Type::Union(parts) => {
                                        for part in parts {
                                            if let Type::Record(fields) = part {
                                                append_record_values(fields);
                                            }
                                        }
                                    }
                                    Type::Hash(_, Some(value)) => {
                                        values.push(value.as_ref().clone())
                                    }
                                    Type::Untyped => values.push(Type::Untyped),
                                    _ => {}
                                }
                            }
                        }
                        let ty = if values.is_empty() {
                            Type::Untyped
                        } else {
                            Type::from_type_vec(values).widen_arg_for_param()
                        };
                        (ty, ParamKind::DoubleRest)
                    }
                    ParamKind::Block => (Type::Untyped, ParamKind::Block),
                };
                if matches!(
                    kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                ) {
                    let resolved_ty = self.resolve_param_signature_type(
                        class_name,
                        &ty,
                        resolved_default_type.is_some(),
                    );
                    resolved_positional_types.push(resolved_ty.clone());
                    return Param {
                        name: pi.name.clone(),
                        param_type: resolved_ty,
                        kind,
                    };
                }
                Param {
                    name: pi.name.clone(),
                    param_type: self.resolve_param_signature_type(
                        class_name,
                        &ty,
                        resolved_default_type.is_some(),
                    ),
                    kind,
                }
            })
            .collect()
    }

    fn resolve_param_signature_type(
        &self,
        class_name: &str,
        ty: &Type,
        force_top_level: bool,
    ) -> Type {
        if force_top_level {
            return self.resolve_deferred_refs(class_name, ty);
        }
        ty.clone()
    }

    fn resolve_keyword_param_type(
        &self,
        class_name: &str,
        data: &ClassData,
        method_name: &str,
        method_is_singleton: bool,
        kw_name: &str,
        visiting: &mut FxHashSet<(String, String, bool)>,
    ) -> Type {
        let mut types = Vec::new();
        let site_iter = self
            .method_call_sites(class_name, data, method_name, method_is_singleton)
            .chain(self.ancestor_self_call_sites(class_name, method_name, method_is_singleton));
        for call_site in site_iter {
            if call_site.method_name.as_ref() == method_name
                && call_site.method_is_singleton == method_is_singleton
                && let Some(ty) = call_site.keyword_arg_types.get(kw_name)
            {
                let ty = self.keyword_argument_evidence(ty);
                let resolved =
                    self.resolve_call_site_type_from_caller_context(call_site, &ty, visiting);
                Type::append_argument_parts(&mut types, resolved);
            }
        }
        if types.is_empty() {
            Type::Untyped
        } else {
            Type::from_type_vec(types)
        }
    }

    pub fn set_class_type_params(&mut self, class_name: &str, params: Vec<String>) {
        self.class_data_mut(class_name).cold_mut().class_type_params = params;
    }

    /// Copies the type parameter declarations of `class_name` from `source` unless this
    /// registry already declares some.
    pub fn copy_class_type_params_from(&mut self, class_name: &str, source: &TypeRegistry) {
        let Some(source) = source.class_data_for(class_name).map(ClassData::cold) else {
            return;
        };
        if source.class_type_params.is_empty() || !self.get_class_type_params(class_name).is_empty()
        {
            return;
        }
        let cold = self.class_data_mut(class_name).cold_mut();
        cold.class_type_params = source.class_type_params.clone();
        cold.class_type_param_bounds = source.class_type_param_bounds.clone();
        cold.class_type_param_modifiers = source.class_type_param_modifiers.clone();
        cold.class_type_param_defaults = source.class_type_param_defaults.clone();
    }

    pub fn get_class_type_params(&self, class_name: &str) -> &[String] {
        self.class_data
            .get(class_name)
            .map(|d| d.cold().class_type_params.as_slice())
            .unwrap_or(&[])
    }

    pub fn set_class_type_param_bounds(
        &mut self,
        class_name: &str,
        bounds: Vec<(String, rbs_ir::RbsType)>,
    ) {
        self.class_data_mut(class_name)
            .cold_mut()
            .class_type_param_bounds = bounds;
    }

    pub fn get_class_type_param_bounds(&self, class_name: &str) -> &[(String, rbs_ir::RbsType)] {
        self.class_data
            .get(class_name)
            .map(|d| d.cold().class_type_param_bounds.as_slice())
            .unwrap_or(&[])
    }

    pub fn set_class_type_param_modifiers(
        &mut self,
        class_name: &str,
        param_name: &str,
        modifiers: rbs_sys::TypeParamModifiers,
    ) {
        let cold = self.class_data_mut(class_name).cold_mut();
        match cold
            .class_type_param_modifiers
            .iter_mut()
            .find(|(name, _)| name == param_name)
        {
            Some((_, existing)) => *existing = modifiers,
            None => cold
                .class_type_param_modifiers
                .push((param_name.to_string(), modifiers)),
        }
    }

    /// Adds an upper bound unless the parameter already has one.
    pub fn add_class_type_param_bound(
        &mut self,
        class_name: &str,
        param_name: &str,
        bound: rbs_ir::RbsType,
    ) {
        let cold = self.class_data_mut(class_name).cold_mut();
        if !cold
            .class_type_param_bounds
            .iter()
            .any(|(name, _)| name == param_name)
        {
            cold.class_type_param_bounds
                .push((param_name.to_string(), bound));
        }
    }

    pub fn set_param_flows(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        flows: Vec<(usize, ParamFlow)>,
        return_type: &Type,
        proc_calls: Vec<(usize, Box<[Type]>)>,
    ) {
        let key = (Sym::new(method_name), is_singleton);
        let existing = self
            .class_data
            .get(class_name)
            .is_some_and(|data| data.cold().param_flows.iter().any(|(k, _)| *k == key));
        // A method that returns its block's value needs the body's return too.
        let keep = !flows.is_empty() || output::mentions_block_return(return_type);
        if !keep && !existing {
            return;
        }
        let cold = self.class_data_mut(class_name).cold_mut();
        cold.param_flows.retain(|(k, _)| *k != key);
        if keep {
            cold.param_flows.push((
                key,
                ParamFlows {
                    params: flows.into_boxed_slice(),
                    return_type: return_type.clone(),
                    proc_calls: proc_calls.into_boxed_slice(),
                },
            ));
        }
    }

    /// Replaces the body's return of a method without positional parameters after a replay.
    pub fn refresh_param_flows_return(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        return_type: &Type,
    ) {
        let (flows, proc_calls) = self
            .param_flows(class_name, method_name, is_singleton)
            .map(|flows| (flows.params.to_vec(), flows.proc_calls.to_vec()))
            .unwrap_or_default();
        self.set_param_flows(
            class_name,
            method_name,
            is_singleton,
            flows,
            return_type,
            proc_calls,
        );
    }

    pub fn record_define_method_macro(&mut self, class_name: &str, template: DefineMethodMacro) {
        let cold = self.class_data_mut(class_name).cold_mut();
        if let Some(existing) = cold.define_method_macros.iter_mut().find(|existing| {
            existing.class_method == template.class_method && existing.name == template.name
        }) {
            *existing = template;
        } else {
            cold.define_method_macros.push(template);
        }
    }

    /// The `define_method` templates of the class method `class_method` as `class_name` calls
    /// it, found on the class that defines it.
    pub fn define_method_macros_for(
        &self,
        class_name: &str,
        class_method: &str,
    ) -> Vec<DefineMethodMacro> {
        self.resolve_method_call_owners(class_name, class_method, true)
            .into_iter()
            .filter(|(_, is_singleton)| *is_singleton)
            .filter_map(|(owner, _)| self.class_data.get(owner.as_str()))
            .flat_map(|data| data.cold().define_method_macros.iter())
            .filter(|template| template.class_method.as_str() == class_method)
            .cloned()
            .collect()
    }

    /// Once all files are merged, a class-method call with literal arguments defines the
    /// methods of that class method's `define_method` templates on the receiving class, when
    /// the file of the call did not see the templates.
    fn expand_define_method_macro_call_sites(&mut self) {
        let macro_methods: HashSet<Sym> = self
            .class_data
            .values()
            .flat_map(|data| data.cold().define_method_macros.iter())
            .map(|template| template.class_method)
            .collect();
        if macro_methods.is_empty() {
            return;
        }
        let mut additions: Vec<(Sym, MethodDef)> = Vec::new();
        for (class_name, data) in &self.class_data {
            for site in data.call_sites.iter() {
                if !site.method_is_singleton
                    || !macro_methods.contains(&Sym::new(site.method_name.as_ref()))
                {
                    continue;
                }
                for template in self.define_method_macros_for(class_name, &site.method_name) {
                    if let Some(method) =
                        Self::expand_define_method_macro(&template, class_name, &site.arg_types)
                    {
                        additions.push((*class_name, method));
                    }
                }
            }
        }
        for (class_name, method) in additions {
            if self
                .lookup_method_def(class_name.as_str(), method.name.as_str(), false)
                .is_none()
            {
                self.add_method_def(class_name.as_str(), method);
            }
        }
    }

    /// The method a `define_method` template defines for these call arguments, when every
    /// argument its name reads is a literal.
    pub fn expand_define_method_macro(
        template: &DefineMethodMacro,
        class_name: &str,
        arg_types: &[Type],
    ) -> Option<MethodDef> {
        let name: String = template
            .name
            .iter()
            .map(|part| match part {
                MacroNamePart::Literal(text) => Some(text.clone()),
                MacroNamePart::Arg(index) => {
                    arg_types.get(*index).and_then(Self::literal_name_text)
                }
            })
            .collect::<Option<String>>()?;
        if name.is_empty() {
            return None;
        }
        let bindings: Vec<Type> = (0..template.params.len())
            .map(Type::ParamRef)
            .chain(arg_types.iter().cloned())
            .collect();
        Some(MethodDef {
            name: Sym::new(&name),
            param_infos: template.params.clone(),
            raw_return_type: Self::move_self_method_refs(
                &Self::substitute_param_refs_static(&template.return_type, &bindings),
                template.owner,
                Sym::new(class_name),
            ),
            sorbet_modifier_comments: Vec::new(),
            rbs_annotated: false,
            origin: MethodOrigin::RubySource,
            attr_ivar: None,
            is_singleton: false,
            rbs_method_types: Default::default(),
            extra_overloads: Vec::new(),
            loc: None,
        })
    }

    /// Moves the self calls a macro template left as references to its owner over to the class
    /// that calls the macro, so that class's own methods answer them.
    fn move_self_method_refs(ty: &Type, owner: Sym, class_name: Sym) -> Type {
        let recurse = |ty: &Type| Self::move_self_method_refs(ty, owner, class_name);
        match ty {
            Type::MethodReturnRef(ref_class, method) if *ref_class == owner => {
                Type::MethodReturnRef(class_name, *method)
            }
            Type::Union(parts) => {
                Type::from_type_vec_preserve_untyped(parts.iter().map(recurse).collect())
            }
            Type::ReceiverMethodRef(receiver, method) => {
                Type::ReceiverMethodRef(Box::new(recurse(receiver)), *method)
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::DeferredSafeNavigation(Box::new(recurse(receiver)), Box::new(recurse(result)))
            }
            Type::BlockCallRef(call, block) => {
                Type::BlockCallRef(Box::new(recurse(call)), Box::new(recurse(block)))
            }
            Type::BlockYieldRef(call, spread) => {
                Type::BlockYieldRef(Box::new(recurse(call)), *spread)
            }
            Type::TruthyProjection(inner) => Type::TruthyProjection(Box::new(recurse(inner))),
            Type::FalsyProjection(inner) => Type::FalsyProjection(Box::new(recurse(inner))),
            Type::NonNilProjection(inner) => Type::NonNilProjection(Box::new(recurse(inner))),
            Type::OrWriteReader(inner) => Type::OrWriteReader(Box::new(recurse(inner))),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(recurse(inner)))),
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(recurse))),
            other => other.map_children(recurse),
        }
    }

    pub fn literal_name_text(ty: &Type) -> Option<String> {
        match ty {
            Type::LiteralSymbol(name) => Some(name.to_string()),
            Type::LiteralString(text) => Some(text.to_string()),
            Type::LiteralInteger(value) => Some(value.to_string()),
            _ => None,
        }
    }

    pub fn record_proc_literal_call(
        &mut self,
        class_name: &str,
        id: crate::types::ProcLiteralId,
        arg_types: Vec<Type>,
        result: Type,
    ) {
        let cold = self.class_data_mut(class_name).cold_mut();
        match cold
            .proc_literal_calls
            .iter_mut()
            .find(|(existing, _, _)| *existing == id)
        {
            Some((_, joined, joined_result)) if joined.len() == arg_types.len() => {
                for (slot, ty) in joined.iter_mut().zip(arg_types) {
                    let current = std::mem::replace(slot, Type::Untyped);
                    *slot = current.union_with(ty);
                }
                let current = std::mem::replace(joined_result, Type::Untyped);
                *joined_result = current.union_with(result);
            }
            Some(_) => {}
            None => cold.proc_literal_calls.push((id, arg_types, result)),
        }
    }

    /// A lambda literal that this class's calls passed arguments to shows their types as its
    /// parameter types, and its return for them.
    pub(crate) fn proc_with_called_param_types(&self, class_name: &str, ty: &Type) -> Type {
        match ty {
            Type::Proc(proc_type) => {
                let Some(id) = proc_type.literal else {
                    return ty.clone();
                };
                let Some((_, arg_types, result)) =
                    self.class_data.get(class_name).and_then(|data| {
                        data.cold()
                            .proc_literal_calls
                            .iter()
                            .find(|(existing, _, _)| *existing == id)
                    })
                else {
                    return ty.clone();
                };
                if !proc_type.exact_params
                    || arg_types.len() != proc_type.param_count()
                    || proc_type.params.iter().any(|param| *param != Type::Untyped)
                {
                    return ty.clone();
                }
                let return_type = self.resolve_deferred_refs(class_name, result);
                Type::proc(arg_types.clone(), return_type, true, proc_type.literal)
            }
            Type::Union(parts) => Type::Union(
                parts
                    .iter()
                    .map(|part| self.proc_with_called_param_types(class_name, part))
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    pub fn param_flows(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<&ParamFlows> {
        self.class_data
            .get(class_name)
            .and_then(|data| {
                data.cold()
                    .param_flows
                    .iter()
                    .find(|((name, singleton), _)| {
                        name.as_str() == method_name && *singleton == is_singleton
                    })
            })
            .map(|(_, flows)| flows)
    }

    /// Resolves an annotation type in the class scope and remembers which names it wrote
    /// short. Also returns whether a name is not known yet.
    pub(crate) fn resolve_scoped_annotation_type(
        &mut self,
        class_name: &str,
        ty: &Type,
    ) -> (Type, bool) {
        let mut short_names = Vec::new();
        let mut any_unresolved = false;
        let resolved = Self::map_nominal_names(ty, &mut |name| match self
            .resolve_scoped_nominal_name(class_name, name)
        {
            Some(canonical) => {
                if canonical != name.trim_scope_prefix() && !name.starts_with("::") {
                    short_names.push(Sym::new(&canonical));
                }
                Some(canonical)
            }
            None => {
                any_unresolved = true;
                None
            }
        });
        if !short_names.is_empty() {
            let cold = self.class_data_mut(class_name).cold_mut();
            for name in short_names {
                if !cold.scoped_annotation_names.contains(&name) {
                    cold.scoped_annotation_names.push(name);
                }
            }
        }
        (resolved, any_unresolved)
    }

    pub fn add_embedded_rbs(&mut self, class_name: &str, text: String) {
        let cold = self.class_data_mut(class_name).cold_mut();
        if !cold.embedded_rbs.contains(&text) {
            cold.embedded_rbs.push(text);
        }
    }

    pub fn set_class_type_param_defaults(
        &mut self,
        class_name: &str,
        defaults: Vec<(String, Type)>,
    ) {
        self.class_data_mut(class_name)
            .cold_mut()
            .class_type_param_defaults = defaults;
    }

    pub fn get_class_type_param_defaults(&self, class_name: &str) -> &[(String, Type)] {
        self.class_data
            .get(class_name)
            .map(|d| d.cold().class_type_param_defaults.as_slice())
            .unwrap_or(&[])
    }

    pub fn add_class_type_param(&mut self, class_name: &str, param_name: String) {
        let cold = self.class_data_mut(class_name).cold_mut();
        if !cold.class_type_params.contains(&param_name) {
            cold.class_type_params.push(param_name);
        }
    }

    pub fn lookup_rbs_method_types(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> &[rbs_ir::MethodType] {
        self.lookup_rbs_method_types_with_hint(class_name, method_name, false)
    }
    pub fn lookup_rbs_method_types_with_hint(
        &self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> &[rbs_ir::MethodType] {
        let order = if prefer_singleton {
            [true, false]
        } else {
            [false, true]
        };
        // RBS overload pass 1: only match the caller's singleton intent (prevents the opposite overload from hijacking instance/singleton).
        if let Some((owner, _)) =
            self.resolve_first_method_call_owner_ref(class_name, method_name, order[0])
            && let Some(data) = self.class_data.get(owner)
            && let Some(m) = Self::method_for_lookup_kind(data, method_name, Some(order[0]))
            && !m.rbs_method_types.is_empty()
        {
            return &m.rbs_method_types;
        }
        // RBS pass 2: don't fall through to the opposite side if the primary already resolved an owner (including an empty RBS).
        if self
            .resolve_first_method_call_owner_ref(class_name, method_name, order[0])
            .is_none()
            && let Some((owner, _)) =
                self.resolve_first_method_call_owner_ref(class_name, method_name, order[1])
            && let Some(data) = self.class_data.get(owner)
            && let Some(m) = Self::method_for_lookup_kind(data, method_name, Some(order[1]))
            && !m.rbs_method_types.is_empty()
        {
            return &m.rbs_method_types;
        }
        &[]
    }

    pub fn set_class_location(&mut self, class_name: &str, loc: SourceLocation) {
        let data = self.class_data_mut(class_name);
        if data.loc.is_none() {
            data.loc = Some(loc);
        }
    }

    /// A `class` / `module` keyword or a `Class.new` / `Struct.new` constant in the source
    /// declares the class there, even with an empty body, so the RBS output declares it too.
    pub fn record_source_definition(&mut self, class_name: &str, loc: SourceLocation) {
        self.set_class_location(class_name, loc);
        self.mark_user_defined(class_name);
    }

    pub fn set_file_path(&mut self, class_name: &str, file_path: &str) {
        self.file_contribution_names.insert(class_name.to_string());
        let data = self.class_data_mut(class_name);
        if data.file_path.is_none() {
            data.file_path = Some(SharedPath::from(file_path));
        }
    }

    pub(crate) fn file_contribution_names(&self) -> &HashSet<String> {
        &self.file_contribution_names
    }

    pub(crate) fn file_contribution_method_names(&self) -> &HashSet<Sym> {
        &self.file_contribution_method_names
    }

    /// Forgets the superclass an external declaration gave `class_name`, for a class another
    /// declaration owns.
    pub fn clear_superclass(&mut self, class_name: &str) {
        if self
            .class_data
            .get(class_name)
            .is_some_and(|data| data.superclass.is_some())
        {
            self.class_data_mut(class_name).superclass = None;
        }
    }

    pub fn set_superclass(&mut self, class_name: &str, superclass: &str) {
        self.set_superclass_with_absolute(class_name, superclass, superclass.starts_with("::"));
    }

    pub fn set_superclass_with_absolute(
        &mut self,
        class_name: &str,
        superclass: &str,
        is_absolute: bool,
    ) {
        let superclass = self.intern_name(superclass.trim_scope_prefix());
        self.invalidate_owner_walks();
        let data = self.class_data_mut(class_name);
        data.superclass = Some(superclass);
        data.superclass_is_absolute = is_absolute;
        data.superclass_is_unknown = false;
        data.user_defined = true;
    }

    pub fn mark_superclass_unknown(&mut self, class_name: &str) {
        self.class_data_mut(class_name).superclass_is_unknown = true;
    }

    pub fn set_superclass_type_args(&mut self, class_name: &str, type_args: Vec<rbs_ir::RbsType>) {
        self.class_data_mut(class_name)
            .cold_mut()
            .superclass_type_args = type_args;
    }

    pub fn get_superclass_type_args(&self, class_name: &str) -> &[rbs_ir::RbsType] {
        self.class_data
            .get(class_name)
            .map(|data| data.cold().superclass_type_args.as_slice())
            .unwrap_or(&[])
    }

    pub fn set_is_module(&mut self, class_name: &str, is_module: bool) {
        let data = self.class_data_mut(class_name);
        data.is_module = is_module;
        data.user_defined = true;
    }

    /// record a method's visibility override. Removed from the map for `Public` since it's the default
    /// (covers the case of reverting from non-public via a `public` section / `public :sym`).
    pub fn set_method_visibility(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        visibility: Option<Visibility>,
    ) {
        let key = (Sym::new(method_name), is_singleton);
        let cold = self.class_data_mut(class_name).cold_mut();
        match visibility {
            Some(visibility) => {
                cold.method_visibility.insert(key, visibility);
            }
            None => {
                cold.method_visibility.remove(&key);
            }
        }
    }

    /// record a hand-written bare ivar reader (`def x = @x` / `def x; @x; end`) into the cold set.
    /// called during collection (def walk); feeds the pure-reader check for self-fact narrowing.
    pub fn mark_bare_ivar_reader(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        let key = (Sym::new(method_name), is_singleton);
        self.class_data_mut(class_name)
            .cold_mut()
            .bare_ivar_readers
            .insert(key);
    }

    pub(crate) fn record_generated_module_methods(
        &mut self,
        class_name: &str,
        methods: Vec<((Sym, bool), Type)>,
    ) {
        if methods.is_empty() {
            return;
        }
        self.class_data_mut(class_name)
            .cold_mut()
            .generated_module_methods
            .extend(methods);
    }

    /// The return of the generated method a `def` in `class_name` overrides, which its
    /// `super` calls.
    pub(crate) fn generated_module_method_return(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Type> {
        self.class_data
            .get(class_name)?
            .cold()
            .generated_module_methods
            .iter()
            .rev()
            .find(|((name, singleton), _)| *name == method_name && *singleton == is_singleton)
            .map(|(_, ty)| ty.clone())
    }

    /// record a DSL-declared memoized reader for flow narrowing.
    pub fn mark_memoized_reader(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        let key = (Sym::new(method_name), is_singleton);
        self.class_data_mut(class_name)
            .cold_mut()
            .memoized_readers
            .insert(key);
    }

    /// Ruby always makes these instance methods private, whatever their definition says.
    const ALWAYS_PRIVATE_INSTANCE_METHODS: [&'static str; 5] = [
        "initialize",
        "initialize_copy",
        "initialize_clone",
        "initialize_dup",
        "respond_to_missing?",
    ];

    pub fn is_private_method(&self, owner: &str, method_name: &str, is_singleton: bool) -> bool {
        (!is_singleton && Self::ALWAYS_PRIVATE_INSTANCE_METHODS.contains(&method_name))
            || self.method_visibility(owner, method_name, is_singleton) == Some(Visibility::Private)
    }

    /// look up a method's visibility override. Treated as `Public` (returns `None`) if there's no entry.
    pub fn method_visibility(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Visibility> {
        self.class_data
            .get(class_name)
            .and_then(|data| {
                data.cold()
                    .method_visibility
                    .get(&(Sym::new(method_name), is_singleton))
            })
            .copied()
    }

    pub fn add_mixin(&mut self, class_name: &str, module_name: &str, kind: MixinKind) -> bool {
        self.add_mixin_with_source(class_name, module_name, kind, Vec::new(), false)
    }

    /// Adds a source mixin that names a generic module with `untyped_type_arity` type
    /// parameters and no arguments.
    pub fn add_mixin_with_untyped_arity(
        &mut self,
        class_name: &str,
        module_name: &str,
        kind: MixinKind,
        untyped_type_arity: u8,
    ) -> bool {
        let changed = self.add_mixin(class_name, module_name, kind.clone());
        let module_name = self.intern_name(module_name);
        if let Some(mixin) = self
            .class_data_mut(class_name)
            .mixins
            .iter_mut()
            .find(|m| m.module_name == module_name && m.kind == kind && !m.external_source)
        {
            mixin.untyped_type_arity = untyped_type_arity;
        }
        changed
    }

    pub fn add_external_mixin(
        &mut self,
        class_name: &str,
        module_name: &str,
        kind: MixinKind,
    ) -> bool {
        self.add_mixin_with_source(class_name, module_name, kind, Vec::new(), true)
    }

    pub fn add_external_mixin_with_type_args(
        &mut self,
        class_name: &str,
        module_name: &str,
        kind: MixinKind,
        type_args: Vec<rbs_ir::RbsType>,
    ) -> bool {
        self.add_mixin_with_source(class_name, module_name, kind, type_args, true)
    }

    fn add_mixin_with_source(
        &mut self,
        class_name: &str,
        module_name: &str,
        kind: MixinKind,
        type_args: Vec<rbs_ir::RbsType>,
        external_source: bool,
    ) -> bool {
        let module_name = self.intern_name(module_name);
        let data = self.class_data_mut(class_name);
        if let Some(existing) = data
            .mixins
            .iter_mut()
            .find(|m| m.module_name == module_name && m.kind == kind)
        {
            if existing.type_args.is_empty() && !type_args.is_empty() {
                existing.type_args = type_args;
                self.invalidate_reverse_indexes();
                self.mixin_hook_mixins_applied = false;
                self.includer_bound_dsl_applied = false;
                return true;
            }
            if !external_source && existing.external_source {
                let module_name = existing.module_name.clone();
                data.mixins.retain(|m| {
                    !(m.module_name == module_name && m.kind == kind && m.external_source)
                });
                data.mixins.push(Mixin {
                    module_name,
                    type_args,
                    kind,
                    external_source,
                    untyped_type_arity: 0,
                });
                self.invalidate_reverse_indexes();
                self.mixin_hook_mixins_applied = false;
                self.includer_bound_dsl_applied = false;
                return true;
            }
        } else {
            data.mixins.push(Mixin {
                module_name,
                type_args,
                kind,
                external_source,
                untyped_type_arity: 0,
            });
            self.invalidate_reverse_indexes();
            self.mixin_hook_mixins_applied = false;
            self.includer_bound_dsl_applied = false;
            return true;
        }
        false
    }

    pub fn add_mixin_hook_mixin(
        &mut self,
        module_name: &str,
        hook_kind: MixinKind,
        target_module_name: &str,
        kind: MixinKind,
    ) {
        let target_module_name = self.intern_name(target_module_name);
        let data = self.class_data_mut(module_name);
        let hook_mixins = data.hook_mixins_mut().by_kind_mut(&hook_kind);
        if hook_mixins
            .iter()
            .any(|existing| existing.module_name == target_module_name && existing.kind == kind)
        {
            return;
        }
        hook_mixins.push(Mixin {
            module_name: target_module_name,
            type_args: Vec::new(),
            kind,
            external_source: false,
            untyped_type_arity: 0,
        });
        self.has_mixin_hook_mixins = true;
        self.invalidate_reverse_indexes();
        self.mixin_hook_mixins_applied = false;
        self.includer_bound_dsl_applied = false;
    }

    fn resolve_mixin_hook_mixin_target(&self, hook_owner: &str, raw_name: &str) -> String {
        raw_name
            .strip_prefix("::")
            .map(ToString::to_string)
            .unwrap_or_else(|| self.resolve_scoped_class_ref(hook_owner, raw_name))
    }

    fn is_mixin_hook_method(method_name: &str, is_singleton: bool) -> bool {
        is_singleton && matches!(method_name, "included" | "extended" | "prepended")
    }

    fn method_needs_mixin_hook_call_site(method: &MethodDef) -> bool {
        Self::is_mixin_hook_method(method.name.as_str(), method.is_singleton)
            && !method.has_annotation()
            && !method.is_external_rbs_source()
            && !method.origin.is_synthetic_dsl()
            && method.param_infos.iter().any(|param| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
    }

    fn refresh_mixin_hook_method_flag(&mut self) {
        self.has_mixin_hook_methods = self.class_data.values().any(|data| {
            data.methods
                .iter()
                .any(|method| Self::method_needs_mixin_hook_call_site(method))
        });
    }

    fn add_mixin_hook_call_sites(&mut self) {
        if !self.has_mixin_hook_methods {
            return;
        }

        let mut callbacks: Vec<(String, &'static str, Sym)> = Vec::new();
        for (target_class, data) in &self.class_data {
            for mixin in &data.mixins {
                let hook_owner = self
                    .resolve_scoped_class_ref(target_class.as_str(), mixin.module_name.as_ref());
                let Some(hook_owner_data) = self.class_data.get(hook_owner.as_str()) else {
                    continue;
                };
                if !hook_owner_data.is_module {
                    continue;
                }
                let hook_method_name = mixin.kind.hook_method_name();
                let Some(hook_method_idx) = hook_owner_data
                    .method_index
                    .get(hook_method_name)
                    .and_then(|slots| slots.singleton)
                else {
                    continue;
                };
                let Some(hook_method) = hook_owner_data.methods.get(hook_method_idx) else {
                    continue;
                };
                if !Self::method_needs_mixin_hook_call_site(hook_method) {
                    continue;
                }
                callbacks.push((hook_owner, hook_method_name, *target_class));
            }
        }
        callbacks.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then(left.1.cmp(right.1))
                .then(left.2.cmp(&right.2))
        });

        let generated_callback_count = callbacks.len();
        for (hook_owner, hook_method_name, target_class) in callbacks {
            self.add_call_site(
                &hook_owner,
                CallSite {
                    method_name: hook_method_name.into(),
                    method_is_singleton: true,
                    arg_types: vec![Type::Singleton(target_class)],
                    keyword_arg_types: KeywordArgTypes::new(),
                    keyword_rest_shape: None,
                    block: None,
                    caller_context: None,
                    open_splat: None,
                    self_call: false,
                },
            );
        }
        if generated_callback_count > 0 {
            self.invalidate_resolve_cache();
        }
    }

    pub fn apply_mixin_hook_mixins(&mut self) {
        if !self.mixin_hook_mixins_applied {
            self.apply_deferred_constant_mixins();
            // A class macro can add a mixin whose hook adds more, and a hook can extend the
            // module that defines a macro, so both repeat until neither adds a mixin.
            loop {
                self.apply_hook_mixins();
                if !self.apply_class_macro_surfaces() {
                    break;
                }
            }
            self.add_mixin_hook_call_sites();
            self.mixin_hook_mixins_applied = true;
        }
        self.apply_includer_bound_dsl();
    }

    fn apply_hook_mixins(&mut self) {
        if self.has_mixin_hook_mixins {
            for _ in 0..8 {
                let mut additions: Vec<(String, String, MixinKind)> = Vec::new();
                for (class_name, data) in &self.class_data {
                    for mixin in &data.mixins {
                        let hook_owner =
                            self.resolve_scoped_class_ref(class_name, mixin.module_name.as_ref());
                        let Some(hook_owner_data) = self.class_data.get(hook_owner.as_str()) else {
                            continue;
                        };
                        let hook_mixins = hook_owner_data.hook_mixins_by_kind(&mixin.kind);
                        for hook_mixin in hook_mixins {
                            let target = self.resolve_mixin_hook_mixin_target(
                                &hook_owner,
                                hook_mixin.module_name.as_ref(),
                            );
                            additions.push((
                                class_name.to_string(),
                                target,
                                hook_mixin.kind.clone(),
                            ));
                        }
                    }
                }
                let mut changed = false;
                for (class_name, target, kind) in additions {
                    changed |= self.add_mixin(&class_name, &target, kind);
                }
                if !changed {
                    break;
                }
            }
        }
    }

    pub fn add_required_ancestor(&mut self, class_name: &str, ancestor_name: &str) {
        self.add_required_ancestor_with_type_args(class_name, ancestor_name, Vec::new());
    }

    pub fn add_required_ancestor_with_type_args(
        &mut self,
        class_name: &str,
        ancestor_name: &str,
        type_args: Vec<rbs_ir::RbsType>,
    ) {
        let ancestor_name =
            self.intern_name(ancestor_name.strip_prefix("::").unwrap_or(ancestor_name));
        let cold = self.class_data_mut(class_name).cold_mut();
        if !cold
            .required_ancestors
            .iter()
            .any(|existing| existing == &ancestor_name)
        {
            cold.required_ancestors.push(ancestor_name.clone());
        }
        if !type_args.is_empty() {
            if let Some((_, existing_args)) = cold
                .required_ancestor_type_args
                .iter_mut()
                .find(|(name, _)| name == &ancestor_name)
            {
                if existing_args.is_empty() {
                    *existing_args = type_args;
                }
            } else {
                cold.required_ancestor_type_args
                    .push((ancestor_name, type_args));
            }
        }
    }

    pub fn set_class_modifier_comments(&mut self, class_name: &str, comments: Vec<String>) {
        if comments.is_empty() {
            return;
        }
        let cold = self.class_data_mut(class_name).cold_mut();
        for comment in comments {
            if !cold.sorbet_modifier_comments.contains(&comment) {
                cold.sorbet_modifier_comments.push(comment);
            }
        }
    }

    /// Changes whenever any class may have changed (see `ClassTable`).
    pub(crate) fn class_generation(&self) -> u64 {
        self.class_data.generation()
    }

    pub fn class_data_for(&self, class_name: &str) -> Option<&ClassData> {
        self.class_data.get(class_name).map(|data| &**data)
    }

    pub fn has_class(&self, class_name: &str) -> bool {
        self.class_data.contains_key(class_name)
    }

    fn is_concern_module(&self, module_name: &str) -> bool {
        let module_name = module_name.trim_scope_prefix();
        if let Some(data) = self.class_data.get(module_name) {
            data.mixins.iter().any(|m| {
                m.kind == MixinKind::Extend && m.module_name.as_ref() == "ActiveSupport::Concern"
            })
        } else {
            false
        }
    }

    /// a concern's `ClassMethods` module name (resolved as class methods on the including class's singleton).
    fn concern_class_methods_owner(&self, module_name: &str) -> Option<&str> {
        let candidate = crate::sym::join_scope(module_name.trim_scope_prefix(), "ClassMethods");
        self.class_data
            .get_key_value(candidate.as_str())
            .map(|(key, _)| key.as_str())
    }

    fn class_data_mut(&mut self, class_name: &str) -> &mut ClassData {
        // Without a pool, interning only builds a name to drop it.
        if self.name_pool_enabled {
            self.intern_name(class_name);
        }
        if !self.class_data.contains_key(class_name) {
            self.invalidate_owner_walks();
        }
        self.class_data.get_or_insert_default(Sym::new(class_name))
    }

    /// At most one owner: every arm either propagates a nested result or
    /// returns the class it matched in, so the walk never accumulates.
    fn included_by_earlier_mixin(&self, class_name: &str, earlier: &[Mixin], target: &str) -> bool {
        let mut visited = Vec::new();
        earlier.iter().any(|mixin| {
            mixin.kind == MixinKind::Include
                && self.module_includes(
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref()),
                    target,
                    &mut visited,
                )
        })
    }

    fn module_includes<'a>(
        &'a self,
        module: &'a str,
        target: &str,
        visited: &mut Vec<&'a str>,
    ) -> bool {
        if module == target {
            return true;
        }
        if visited.contains(&module) {
            return false;
        }
        visited.push(module);
        self.class_data.get(module).is_some_and(|data| {
            data.mixins.iter().any(|mixin| {
                mixin.kind == MixinKind::Include
                    && self.module_includes(
                        self.resolve_scoped_class_ref_borrow(module, mixin.module_name.as_ref()),
                        target,
                        visited,
                    )
            })
        })
    }

    fn resolve_method_call_owners_inner_refs<'a>(
        &'a self,
        class_name: &'a str,
        method_name: &str,
        method_is_singleton: bool,
        seen: &mut Vec<(&'a str, bool)>,
    ) -> Option<(&'a str, bool)> {
        if seen.contains(&(class_name, method_is_singleton)) {
            return None;
        }
        seen.push((class_name, method_is_singleton));

        let data = self.class_data.get(class_name)?;

        // Ruby applies the last mixin first during instance method lookup.
        if !method_is_singleton {
            for mixin in data.mixins.iter().rev() {
                if mixin.kind != MixinKind::Prepend {
                    continue;
                }
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if let Some(owners) =
                    self.resolve_method_call_owners_inner_refs(mixin_ref, method_name, false, seen)
                {
                    return Some(owners);
                }
            }
        }

        if Self::method_is_undefined_for_lookup(data, method_name, method_is_singleton) {
            return None;
        }

        // RBS declares the class factory `Struct.new` / `Data.new` on the base class, but a
        // class they build defines its own `new` that constructs an instance, as `Class#new`.
        let factory_from_subclass = method_is_singleton
            && method_name == "new"
            && matches!(class_name, "Struct" | "Data")
            && seen
                .first()
                .is_some_and(|(origin, _)| *origin != class_name);
        if !factory_from_subclass
            && Self::method_for_lookup_kind(data, method_name, Some(method_is_singleton)).is_some()
        {
            return Some((class_name, method_is_singleton));
        }

        if method_is_singleton {
            // `extend` and Concern class methods follow the same reverse
            // application order as the singleton ancestor chain.
            for mixin in data.mixins.iter().rev() {
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                if mixin.kind == MixinKind::Extend {
                    if let Some(owners) = self.resolve_method_call_owners_inner_refs(
                        mixin_ref,
                        method_name,
                        false,
                        seen,
                    ) {
                        return Some(owners);
                    }
                } else {
                    // a Concern's `class_methods do` is collected as the module's singleton -> chained into the singleton on include.
                    if self.is_concern_module(mixin_ref)
                        && let Some(owners) = self.resolve_method_call_owners_inner_refs(
                            mixin_ref,
                            method_name,
                            true,
                            seen,
                        )
                    {
                        return Some(owners);
                    }
                    // `M::ClassMethods` instance method -> includer class method (the `self.included` convention, independent of Concern).
                    if let Some(class_methods) = self.concern_class_methods_owner(mixin_ref)
                        && let Some(owners) = self.resolve_method_call_owners_inner_refs(
                            class_methods,
                            method_name,
                            false,
                            seen,
                        )
                    {
                        return Some(owners);
                    }
                }
            }
            if let Some(superclass) = &data.superclass {
                let super_ref = self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
                if let Some(owners) =
                    self.resolve_method_call_owners_inner_refs(super_ref, method_name, true, seen)
                {
                    return Some(owners);
                }
            }
            // end of the singleton chain: instance methods of Class/Module/Object become singleton methods (e.g. `new`/`send`).
            for fallback in ["Class", "Module", "Object"] {
                if class_name == fallback {
                    continue;
                }
                if let Some(owners) =
                    self.resolve_method_call_owners_inner_refs(fallback, method_name, false, seen)
                {
                    return Some(owners);
                }
            }
        } else {
            for (index, mixin) in data.mixins.iter().enumerate().rev() {
                // Prepend was already walked before checking the class
                // itself; Extend lives on the singleton side.
                if mixin.kind != MixinKind::Include {
                    continue;
                }
                let mixin_ref =
                    self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
                let seen_mark = seen.len();
                if let Some(owners) =
                    self.resolve_method_call_owners_inner_refs(mixin_ref, method_name, false, seen)
                {
                    // Including a module that an earlier include already brought in keeps it at
                    // the earlier position.
                    if self.included_by_earlier_mixin(class_name, &data.mixins[..index], mixin_ref)
                    {
                        seen.truncate(seen_mark);
                        continue;
                    }
                    return Some(owners);
                }
            }

            if let Some(superclass) = &data.superclass {
                let super_ref = self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
                if let Some(owners) =
                    self.resolve_method_call_owners_inner_refs(super_ref, method_name, false, seen)
                {
                    return Some(owners);
                }
            }

            for ancestor in &data.cold().required_ancestors {
                if let Some(owners) = self.resolve_method_call_owners_inner_refs(
                    ancestor.as_ref(),
                    method_name,
                    false,
                    seen,
                ) {
                    return Some(owners);
                }
            }

            if class_name != "Object"
                && let Some(owners) =
                    self.resolve_method_call_owners_inner_refs("Object", method_name, false, seen)
            {
                return Some(owners);
            }

            for fallback in ["Kernel", "Comparable", "BasicObject"] {
                if let Some(owners) =
                    self.resolve_method_call_owners_inner_refs(fallback, method_name, false, seen)
                {
                    return Some(owners);
                }
            }
        }

        None
    }
    pub fn ancestor_knowledge_complete(&self, class_name: &str) -> bool {
        let mut visited: Vec<String> = Vec::new();
        let mut touched_framework_base = false;
        self.ancestor_knowledge_complete_inner(
            class_name.trim_scope_prefix(),
            &mut visited,
            &mut touched_framework_base,
        )
    }

    // determines method-surface completeness: dynamic surfaces like AR and `method_missing` can't be proven absent.
    pub fn method_surface_knowledge_complete(
        &self,
        class_name: &str,
        generated_artifacts_present: bool,
    ) -> bool {
        // A relation forwards the methods it does not define to its model class.
        if Self::is_active_record_relation_base(class_name.trim_scope_prefix()) {
            return false;
        }
        let mut visited: Vec<String> = Vec::new();
        let mut touched_framework_base = false;
        if !self.ancestor_knowledge_complete_inner(
            class_name.trim_scope_prefix(),
            &mut visited,
            &mut touched_framework_base,
        ) {
            return false;
        }
        if self.walked_closure_defines_method_missing(&visited)
            || self.walked_closure_has_dynamic_method_surface(&visited)
            || self.walked_closure_runs_opening_mixin_hook(&visited)
        {
            return false;
        }
        // ActiveRecord synthesizes attribute methods from the database schema.
        // Without schema metadata, a source-defined model's method surface is
        // still open even when its superclass chain is known.
        let generated_surface_known = generated_artifacts_present
            && self.walked_closure_has_declaration_backed_methods(&visited);
        let inherits_active_record = self.class_inherits_from_active_record(class_name);
        // A table can name a model whose class is not in the analyzed source (`License` from an
        // `ee/` directory); its columns alone say nothing about the rest of its surface.
        let schema_columns = self.schema_columns(class_name);
        if !inherits_active_record && schema_columns.is_some() {
            return false;
        }
        if inherits_active_record
            && schema_columns.is_none_or(|columns| columns.open)
            && !generated_surface_known
        {
            return false;
        }
        if !touched_framework_base {
            return true;
        }
        !generated_artifacts_present || generated_surface_known
    }

    /// Like `method_surface_knowledge_complete`, for calls on the class object. A model
    /// class answers the whole `ActiveRecord::Base` class API (naming, schema, persistence,
    /// connection handling) and class methods that gems add to it. Tyda models only part of
    /// that API and the schema only proves instance attributes, so the class surface is
    /// provable only from generated declarations.
    pub fn singleton_method_surface_knowledge_complete(
        &self,
        class_name: &str,
        generated_artifacts_present: bool,
    ) -> bool {
        if !self.method_surface_knowledge_complete(class_name, generated_artifacts_present) {
            return false;
        }
        if !self.class_inherits_from_active_record(class_name) {
            return true;
        }
        let mut visited: Vec<String> = Vec::new();
        let mut touched_framework_base = false;
        self.ancestor_knowledge_complete_inner(
            class_name.trim_scope_prefix(),
            &mut visited,
            &mut touched_framework_base,
        );
        generated_artifacts_present && self.walked_closure_has_declaration_backed_methods(&visited)
    }

    pub(crate) fn is_active_record_relation_base(name: &str) -> bool {
        matches!(
            name,
            "ActiveRecord::Relation"
                | "ActiveRecord::AssociationRelation"
                | "ActiveRecord::Associations::CollectionProxy"
        )
    }

    fn class_inherits_from_active_record(&self, class_name: &str) -> bool {
        let mut current = class_name.trim_scope_prefix().to_string();
        let mut visited = Vec::new();
        for _ in 0..MAX_RESOLVE_DEPTH {
            if matches!(current.as_str(), "ActiveRecord::Base" | "ApplicationRecord") {
                return true;
            }
            if visited.iter().any(|seen| seen == &current) {
                return false;
            }
            visited.push(current.clone());
            let Some(data) = self.class_data.get(current.as_str()) else {
                return false;
            };
            let Some(superclass) = &data.superclass else {
                return false;
            };
            current = self
                .resolve_superclass_ref_borrow(&current, superclass.as_ref())
                .trim_scope_prefix()
                .to_string();
        }
        false
    }

    fn walked_closure_defines_method_missing(&self, classes: &[String]) -> bool {
        classes
            .iter()
            .filter_map(|name| self.class_data.get(name.as_str()))
            .any(|data| data.method_index.contains_key("method_missing"))
    }

    fn walked_closure_has_declaration_backed_methods(&self, classes: &[String]) -> bool {
        classes
            .iter()
            .filter_map(|name| self.class_data.get(name.as_str()))
            .any(|data| {
                data.method_file_paths
                    .values()
                    .any(|path| path.ends_with(".rbi"))
                    || data
                        .methods
                        .iter()
                        .any(|method| method.origin.is_external_rbs())
            })
    }

    fn ancestor_knowledge_complete_inner(
        &self,
        class_name: &str,
        visited: &mut Vec<String>,
        touched_framework_base: &mut bool,
    ) -> bool {
        // the chain is complete at the universal root / modeled framework base (method-surface completeness is left to the caller).
        if Self::is_universal_ancestor_root(class_name) {
            return true;
        }
        if Self::is_modeled_framework_base(class_name) {
            *touched_framework_base = true;
            return true;
        }
        if visited.iter().any(|seen| seen == class_name) {
            // Cyclic edge (`class A < A`): treat as terminated rather than
            // unknown so a genuine cycle does not blanket-mute diagnostics.
            return true;
        }
        visited.push(class_name.to_string());

        let Some(data) = self.class_data.get(class_name) else {
            // Referenced but never declared -> unknowable surface.
            return false;
        };
        // An empty speculative stub (no loc / methods / superclass / mixins)
        // carries no method surface; a genuine empty declaration keeps a loc.
        if !data.has_type_substance() {
            return false;
        }

        if let Some(superclass) = &data.superclass {
            let super_ref = self.resolve_superclass_ref_borrow(class_name, superclass.as_ref());
            let super_ref = super_ref.trim_scope_prefix().to_string();
            if !self.ancestor_knowledge_complete_inner(&super_ref, visited, touched_framework_base)
            {
                return false;
            }
        }

        for mixin in &data.mixins {
            if !matches!(mixin.kind, MixinKind::Include | MixinKind::Prepend) {
                continue;
            }
            let mixin_ref =
                self.resolve_scoped_class_ref_borrow(class_name, mixin.module_name.as_ref());
            let mixin_ref = mixin_ref.trim_scope_prefix().to_string();
            if !self.ancestor_knowledge_complete_inner(&mixin_ref, visited, touched_framework_base)
            {
                return false;
            }
        }

        for ancestor in &data.cold().required_ancestors {
            let ancestor_ref = ancestor.trim_scope_prefix().to_string();
            if !self.ancestor_knowledge_complete_inner(
                &ancestor_ref,
                visited,
                touched_framework_base,
            ) {
                return false;
            }
        }

        true
    }

    /// method surface is complete once a known stdlib ancestor root is reached (even in an isolated snapshot).
    pub(crate) fn is_universal_ancestor_root(name: &str) -> bool {
        matches!(
            name,
            "Object"
                | "BasicObject"
                | "Kernel"
                | "Comparable"
                | "Class"
                | "Module"
                | "Struct"
                | "Data"
        )
    }

    pub(crate) fn is_modeled_framework_base(name: &str) -> bool {
        let bare = name.trim_scope_prefix();
        // Rails convention base classes: even absent from an isolated snapshot, subclasses are usually AR/controller/mailer.
        if matches!(
            bare,
            "ApplicationRecord"
                | "ApplicationController"
                | "ApplicationMailer"
                | "ApplicationJob"
                | "ApplicationCable::Channel"
                | "ApplicationCable::Connection"
        ) {
            return true;
        }
        let root = bare.split("::").next().unwrap_or(bare);
        matches!(
            root,
            "ActiveRecord"
                | "ActionController"
                | "ActionMailer"
                | "ActionView"
                | "ActiveJob"
                | "ActionCable"
                | "ActiveStorage"
                | "ActiveModel"
                | "AbstractController"
                | "ActionDispatch"
                | "ActionText"
        )
    }

    fn type_contains_param_ref(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_) | Type::KeywordParamRef(_) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_contains_param_ref)
            }
            Type::Array(Some(inner)) => Self::type_contains_param_ref(inner),
            Type::Hash(Some(key), Some(value)) => {
                Self::type_contains_param_ref(key) || Self::type_contains_param_ref(value)
            }
            Type::Hash(Some(key), None) => Self::type_contains_param_ref(key),
            Type::Hash(None, Some(value)) => Self::type_contains_param_ref(value),
            Type::Tuple(elems) => elems.iter().any(Self::type_contains_param_ref),
            Type::Generic { args, .. } => args.iter().any(Self::type_contains_param_ref),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_param_ref(&field.value)),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::SplatRef(subject) => Self::type_contains_param_ref(subject),
            Type::PatternKeyRef(subject, _) | Type::PatternKeyRestRef(subject, _) => {
                Self::type_contains_param_ref(subject)
            }
            Type::ReceiverMethodRef(receiver_type, _) => {
                Self::type_contains_param_ref(receiver_type)
            }
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_param_ref(receiver) || Self::type_contains_param_ref(result)
            }
            Type::TruthyProjection(inner) | Type::FalsyProjection(inner) => {
                Self::type_contains_param_ref(inner)
            }
            Type::NonNilProjection(inner) | Type::OrWriteReader(inner) => {
                Self::type_contains_param_ref(inner)
            }
            Type::Proc(proc_type) => Self::type_contains_param_ref(&proc_type.return_type),
            _ => false,
        }
    }

    fn lookup_method_sig_in_class_kind(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<MethodSig> {
        let data = self.class_data.get(class_name)?;
        let method = Self::method_for_lookup_kind(data, method_name, Some(is_singleton))?;
        Some(self.build_method_sig(class_name, method))
    }

    fn method_for_lookup_kind<'a>(
        data: &'a ClassData,
        method_name: &str,
        is_singleton: Option<bool>,
    ) -> Option<&'a MethodDef> {
        // Names are interned, so comparing the indexed `Sym` matches the same methods as
        // comparing text.
        let (name, slots) = data.method_index.get_entry(method_name)?;
        match is_singleton {
            Some(true) if !slots.has(true) => return None,
            Some(false) if !slots.has(false) => return None,
            _ => {}
        }
        let mut best: Option<&'a MethodDef> = None;
        let mut best_priority: u8 = 4;
        for method in data.methods.iter().rev() {
            if method.name != name {
                continue;
            }
            if let Some(flag) = is_singleton
                && method.is_singleton != flag
            {
                continue;
            }
            let priority = if !method.origin.is_rbs_file_source() && method.has_annotation() {
                1
            } else if method.origin.is_rbs_file_source() {
                2
            } else {
                3
            };
            if priority < best_priority {
                best = Some(method);
                best_priority = priority;
                if priority == 1 {
                    break;
                }
            }
        }
        best
    }

    fn method_is_undefined_for_lookup(
        data: &ClassData,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        data.cold()
            .undefined_methods
            .iter()
            .any(|(name, singleton)| name.as_ref() == method_name && *singleton == is_singleton)
    }

    fn set_method_slot(data: &mut ClassData, method_name: Sym, is_singleton: bool, idx: usize) {
        data.method_index.set_slot(method_name, is_singleton, idx);
    }

    fn index_method_if_absent(
        data: &mut ClassData,
        method_name: Sym,
        is_singleton: bool,
        idx: usize,
    ) {
        data.method_index
            .set_slot_if_absent(method_name, is_singleton, idx);
    }

    fn rebuild_method_index(data: &mut ClassData) {
        data.method_index.clear();
        let methods: Vec<(Sym, bool, bool)> = data
            .methods
            .iter()
            .map(|method| {
                (
                    method.name,
                    method.is_singleton,
                    method.origin.is_rbs_file_source(),
                )
            })
            .collect();
        // rebuild the method index: user definitions take priority, RBS/synthetic only fill empty keys (matches `add_method_def` shadowing order).
        for (idx, (method_name, is_singleton, rbs_file_source)) in methods.iter().enumerate() {
            if !rbs_file_source {
                Self::index_method_if_absent(data, *method_name, *is_singleton, idx);
            }
        }
        for (idx, (method_name, is_singleton, rbs_file_source)) in methods.into_iter().enumerate() {
            if rbs_file_source {
                Self::index_method_if_absent(data, method_name, is_singleton, idx);
            }
        }
    }

    pub fn class_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.class_data.keys().map(|k| k.to_string()).collect();
        names.sort();
        names
    }

    pub fn class_count(&self) -> usize {
        self.class_data.len()
    }

    /// per-class holder breakdown for `--memory-breakdown`.
    pub fn breakdown_totals(&self) -> RegistryBreakdownTotals {
        let mut totals = RegistryBreakdownTotals {
            class_count: self.class_data.len(),
            ..Default::default()
        };
        for data in self.class_data.values() {
            totals.method_count += data.methods.len();
            totals.method_index_count += data.method_index.len();
            totals.constant_count += data.constants.len();
            totals.ivar_count += data.ivars.len();
            totals.singleton_ivar_count += data.cold().singleton_ivars.len();
            totals.class_variable_count += data.cold().class_variables.len();
            totals.call_site_count += data.call_sites.len();
            totals.mixin_count += data.mixins.len();
            totals.undefined_method_count += data.cold().undefined_methods.len();
            totals.annotated_param_count += data.cold().annotated_params.len();
            for method in &data.methods {
                totals.param_count += method.param_infos.len();
                totals.rbs_overload_count += method.rbs_method_types.len();
            }
        }
        totals.method_block_meta_count = self.tail().method_block_meta.len();
        totals.name_pool_count = self.tail().name_pool.len();
        totals.type_alias_count = self.tail().type_aliases.len();
        totals.global_variable_count = self.tail().global_variables.len();
        totals
    }

    pub fn class_names_unsorted(&self) -> Vec<Sym> {
        self.class_data.keys().copied().collect()
    }

    /// The classes that hold call sites, in the order `class_names_unsorted` lists them.
    pub(crate) fn classes_with_call_sites(&self) -> Arc<[Sym]> {
        self.class_data.with_call_sites()
    }

    pub fn user_defined_class_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .class_data
            .iter()
            .filter_map(|(name, data)| data.user_defined.then_some(name.to_string()))
            .collect();
        names.sort();
        names
    }

    pub fn user_defined_class_names_unsorted(&self) -> Vec<Sym> {
        self.class_data
            .iter()
            .filter_map(|(name, data)| data.user_defined.then_some(*name))
            .collect()
    }

    /// Superclass and mixins of a class. A class without a superclass inherits `Object`.
    pub(crate) fn declared_ancestor_names(&self, class_name: &str) -> Vec<String> {
        let Some(data) = self.class_data.get(class_name) else {
            return vec!["Object".to_string()];
        };
        let mut names: Vec<String> = data
            .mixins
            .iter()
            .map(|mixin| mixin.module_name.to_string())
            .collect();
        match &data.superclass {
            Some(superclass) => names.push(superclass.to_string()),
            None if class_name != "BasicObject" => names.push("Object".to_string()),
            None => {}
        }
        names
    }

    pub fn is_user_defined_class(&self, class_name: &str) -> bool {
        self.class_data
            .get(class_name)
            .is_some_and(|data| data.user_defined)
    }

    pub fn get_call_sites(&self, class_name: &str) -> &CallSiteStore {
        static EMPTY: CallSiteStore = CallSiteStore {
            head: None,
            tail: Vec::new(),
        };
        self.class_data
            .get(class_name)
            .map(|d| &d.call_sites)
            .unwrap_or(&EMPTY)
    }

    pub fn get_methods(&self, class_name: &str) -> &[Arc<MethodDef>] {
        self.class_data
            .get(class_name)
            .map(|d| d.methods.as_slice())
            .unwrap_or(&[])
    }

    pub fn lookup_method_def(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<&MethodDef> {
        self.class_data.get(class_name).and_then(|data| {
            data.method_index
                .get(method_name)
                .and_then(|slots| slots.get(is_singleton))
                .and_then(|idx| data.methods.get(idx))
                .map(|method| method.as_ref())
        })
    }

    pub fn get_ivar_names(&self, class_name: &str) -> Vec<String> {
        self.class_data
            .get(class_name)
            .map(|d| d.ivars.keys().map(|name| name.to_string()).collect())
            .unwrap_or_default()
    }

    /// Resolve ParamRef types in an ivar's stored types using the given param_types.
    pub fn resolve_ivar_param_refs(
        &mut self,
        class_name: &str,
        ivar_name: &str,
        param_types: &[Type],
    ) {
        if let Some(data) = self.class_data.get_mut(class_name)
            && let Some(types) = data.ivars.get_mut(ivar_name)
        {
            let resolved: Vec<Type> = types
                .iter()
                .map(|t| Self::substitute_param_refs_static(t, param_types))
                .collect();
            *types = resolved;
        }
    }

    pub(crate) fn substitute_param_refs_static(ty: &Type, param_types: &[Type]) -> Type {
        Self::substitute_param_refs_static_with_keywords(ty, param_types, &HashMap::new())
    }

    fn substitute_param_refs_static_with_keywords(
        ty: &Type,
        param_types: &[Type],
        keyword_types: &HashMap<String, Type>,
    ) -> Type {
        let recur = |t: &Type| {
            Self::substitute_param_refs_static_with_keywords(t, param_types, keyword_types)
        };
        match ty {
            Type::ParamRef(idx) => param_types.get(*idx).cloned().unwrap_or(Type::Untyped),
            Type::KeywordParamRef(name) => keyword_types
                .get(name.as_str())
                .cloned()
                .unwrap_or(Type::Untyped),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts.iter().map(&recur).collect();
                // untyped coming from a `ParamRef` is kept in the union (not dropped by a concrete sibling).
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Intersection(parts) => Type::Intersection(parts.iter().map(&recur).collect()),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(recur(inner)))),
            Type::Hash(Some(k), Some(v)) => {
                Type::Hash(Some(Box::new(recur(k))), Some(Box::new(recur(v))))
            }
            Type::Hash(Some(k), None) => Type::Hash(Some(Box::new(recur(k))), None),
            Type::Hash(None, Some(v)) => Type::Hash(None, Some(Box::new(recur(v)))),
            Type::Record(fields) => {
                let resolved: Vec<RecordField> = fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: recur(&field.value),
                        optional: field.optional,
                    })
                    .collect();
                Type::Record(resolved)
            }
            Type::Tuple(elems) => Type::Tuple(elems.iter().map(&recur).collect()),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args.iter().map(&recur).collect(),
            },
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver = recur(receiver_type);
                Type::ReceiverMethodRef(Box::new(resolved_receiver), *method_name)
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::resolve_safe_navigation(receiver, result, recur)
            }
            Type::BlockCallRef(call, block) => {
                Type::BlockCallRef(call.clone(), Box::new(recur(block)))
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(
                proc_type.map_types(|return_type| recur(return_type)),
            )),
            // don't eagerly resolve while a param marker remains (`_ => Untyped` would destroy the marker -> leave it for call-site substitution).
            Type::PatternIndexRef(subject, index) => {
                let resolved_subject = recur(subject);
                if Self::type_contains_param_ref_static(&resolved_subject)
                    || matches!(resolved_subject, Type::BlockYieldRef(..))
                {
                    Type::PatternIndexRef(Box::new(resolved_subject), *index)
                } else {
                    Self::resolve_pattern_index_ref(&resolved_subject, *index)
                }
            }
            Type::PatternRestRef(subject) => {
                let resolved_subject = recur(subject);
                if Self::type_contains_param_ref_static(&resolved_subject)
                    || matches!(resolved_subject, Type::BlockYieldRef(..))
                {
                    Type::PatternRestRef(Box::new(resolved_subject))
                } else {
                    Self::resolve_pattern_rest_ref(&resolved_subject)
                }
            }
            Type::SplatRef(parts) => Type::SplatRef(Box::new(recur(parts))),
            // Only a fully known argument type resolves the projection. Otherwise it stays, so a
            // later pass can resolve it.
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                let resolved = recur(inner);
                if Self::type_contains_untyped_member(&resolved)
                    || !Self::is_concrete_for_global_resolve(&resolved)
                {
                    return ty.clone();
                }
                match ty {
                    Type::TruthyProjection(_) => {
                        Type::project_truthy(&resolved).unwrap_or(Type::Bot)
                    }
                    Type::FalsyProjection(_) => Type::project_falsy(&resolved).unwrap_or(Type::Bot),
                    _ => Type::project_non_nil(&resolved),
                }
            }
            Type::BlockYieldRef(call, spread) => {
                Type::block_yield_with_receiver(call, *spread, |receiver| recur(receiver))
            }
            Type::PatternTrailingRef(subject, from_end) => {
                let resolved_subject = recur(subject);
                if Self::type_contains_param_ref_static(&resolved_subject)
                    || matches!(resolved_subject, Type::BlockYieldRef(..))
                {
                    Type::PatternTrailingRef(Box::new(resolved_subject), *from_end)
                } else {
                    Self::resolve_pattern_trailing_ref(&resolved_subject, *from_end)
                }
            }
            Type::PatternKeyRef(subject, key) => {
                let resolved_subject = recur(subject);
                if Self::type_contains_param_ref_static(&resolved_subject)
                    || matches!(resolved_subject, Type::BlockYieldRef(..))
                {
                    Type::PatternKeyRef(Box::new(resolved_subject), key.clone())
                } else {
                    Self::resolve_pattern_key_ref(&resolved_subject, key)
                }
            }
            Type::PatternKeyRestRef(subject, matched_keys) => {
                let resolved_subject = recur(subject);
                if Self::type_contains_param_ref_static(&resolved_subject)
                    || matches!(resolved_subject, Type::BlockYieldRef(..))
                {
                    Type::PatternKeyRestRef(Box::new(resolved_subject), matched_keys.clone())
                } else {
                    Self::resolve_pattern_key_rest_ref(&resolved_subject, matched_keys)
                }
            }
            _ => ty.clone(),
        }
    }

    pub(crate) fn resolve_pattern_index_ref(subject: &Type, index: usize) -> Type {
        Self::join_pattern_slots(subject, &|part| match part {
            Type::Tuple(elems) => elems.get(index).cloned(),
            Type::Array(Some(elem)) => Some(*elem.clone()),
            Type::Untyped => Some(Type::Untyped),
            _ => None,
        })
    }

    /// Joins one destructured slot over the arms of `subject`. An arm that cannot supply the
    /// slot (`None`) adds nothing; a real `untyped` element or arm stays in the join.
    fn join_pattern_slots(subject: &Type, slot: &dyn Fn(&Type) -> Option<Type>) -> Type {
        let parts = match subject {
            Type::Union(parts) => parts.as_slice(),
            part => std::slice::from_ref(part),
        };
        let found: Vec<Type> = parts.iter().filter_map(slot).collect();
        if found.is_empty() {
            Type::Untyped
        } else {
            Type::from_type_vec_preserve_untyped(found)
        }
    }

    pub(crate) fn set_generated_artifacts_present(&mut self, present: bool) {
        self.generated_artifacts_present = present;
    }

    /// Whether a splatted value responds to `to_a`, judged from the loaded declarations. Inference
    /// and deferred resolution both decide through this, so they agree on exact and open shapes.
    pub(crate) fn splat_to_a_response(&self, ty: &Type) -> ToAResponse {
        let Some(class_name) = Self::type_to_class_name(ty) else {
            return ToAResponse::Unknown;
        };
        let is_singleton = matches!(ty, Type::Singleton(_));
        // Broad built-in types stand in for dynamically extended values.
        if matches!(
            class_name.as_str(),
            "Object" | "BasicObject" | "Class" | "Module"
        ) || !self
            .class_data
            .get(class_name.as_str())
            .is_some_and(|data| data.has_type_substance())
        {
            return ToAResponse::Unknown;
        }
        let custom_respond_to = ["respond_to?", "respond_to_missing?"].iter().any(|method| {
            self.resolve_method_call_owner_ref(&class_name, method, is_singleton)
                .is_some_and(|(owner, _)| !matches!(owner, "BasicObject" | "Kernel" | "Object"))
        });
        if custom_respond_to {
            return ToAResponse::Unknown;
        }
        if let Some((owner, owner_singleton)) =
            self.resolve_method_call_owner_ref(&class_name, "to_a", is_singleton)
        {
            return ToAResponse::Defined {
                source_defined: self.is_user_defined_class(owner),
                owner_singleton,
            };
        }
        if self.method_surface_knowledge_complete(&class_name, self.generated_artifacts_present) {
            ToAResponse::Missing
        } else {
            ToAResponse::Unknown
        }
    }

    /// What `to_a` gives for a splatted value, as far as the loaded declarations tell.
    pub(crate) fn splat_to_a(&self, ty: &Type) -> SplatToA {
        match self.splat_to_a_response(ty) {
            ToAResponse::Missing => SplatToA::Missing,
            ToAResponse::Unknown => SplatToA::Unknown,
            ToAResponse::Defined { .. } => {
                let Some(class_name) = Self::type_to_class_name(ty) else {
                    return SplatToA::Unknown;
                };
                let prefer_singleton = matches!(ty, Type::Singleton(_));
                match self.lookup_argless_receiver_return(&class_name, "to_a", prefer_singleton) {
                    Some(ret) => SplatToA::Returns(Self::deferred_self_return(&ret, ty)),
                    None => SplatToA::Unknown,
                }
            }
        }
    }

    /// Resolves the parts of a `SplatRef`, keeping it deferred while a part is still unknown.
    pub(crate) fn resolve_splat_parts(&self, parts: &Type) -> Type {
        Type::resolve_splat_ref(parts, &mut |ty| self.splat_to_a(ty))
            .unwrap_or_else(|| Type::SplatRef(Box::new(parts.clone())))
    }

    pub(crate) fn resolve_pattern_rest_ref(subject: &Type) -> Type {
        match subject {
            Type::Union(parts) => {
                let mut resolved: Vec<Type> =
                    parts.iter().map(Self::resolve_pattern_rest_ref).collect();
                if resolved
                    .iter()
                    .any(|ty| !Self::is_generic_pattern_placeholder(ty))
                {
                    resolved.retain(|ty| !Self::is_generic_pattern_placeholder(ty));
                }
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Tuple(elems) => Type::Array(Some(Box::new(Type::from_type_vec(elems.clone())))),
            Type::Array(Some(elem)) => Type::Array(Some(Box::new(*elem.clone()))),
            _ => Type::Array(Some(Box::new(Type::Untyped))),
        }
    }

    pub(crate) fn resolve_pattern_trailing_ref(subject: &Type, from_end: usize) -> Type {
        Self::join_pattern_slots(subject, &|part| match part {
            Type::Tuple(elems) => elems
                .len()
                .checked_sub(from_end + 1)
                .and_then(|index| elems.get(index).cloned()),
            Type::Array(Some(elem)) => Some(*elem.clone()),
            Type::Untyped => Some(Type::Untyped),
            _ => None,
        })
    }

    pub(crate) fn resolve_pattern_key_ref(subject: &Type, key: &RecordKey) -> Type {
        Self::join_pattern_slots(subject, &|part| match part {
            Type::Record(fields) => fields
                .iter()
                .find(|field| field.key == *key)
                .map(|field| field.value.clone()),
            Type::Hash(key_type, Some(value_type))
                if key_type
                    .as_deref()
                    .map(|key_type| Self::pattern_hash_key_type_matches(key_type, key))
                    .unwrap_or(true) =>
            {
                Some(*value_type.clone())
            }
            Type::Untyped => Some(Type::Untyped),
            _ => None,
        })
    }

    pub(crate) fn resolve_pattern_key_rest_ref(subject: &Type, matched_keys: &[RecordKey]) -> Type {
        match subject {
            Type::Union(parts) => {
                let mut resolved: Vec<Type> = parts
                    .iter()
                    .map(|part| Self::resolve_pattern_key_rest_ref(part, matched_keys))
                    .collect();
                if resolved
                    .iter()
                    .any(|ty| !Self::is_generic_pattern_placeholder(ty))
                {
                    resolved.retain(|ty| !Self::is_generic_pattern_placeholder(ty));
                }
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .filter(|field| !matched_keys.contains(&field.key))
                    .cloned()
                    .collect(),
            ),
            Type::Hash(Some(key), Some(value)) => {
                Type::Hash(Some(Box::new(*key.clone())), Some(Box::new(*value.clone())))
            }
            _ => Type::Hash(Some(Box::new(Type::Untyped)), Some(Box::new(Type::Untyped))),
        }
    }

    fn is_generic_pattern_placeholder(ty: &Type) -> bool {
        matches!(ty, Type::Untyped)
            || matches!(ty, Type::Array(Some(inner)) if **inner == Type::Untyped)
            || matches!(
                ty,
                Type::Hash(Some(key), Some(value))
                    if **key == Type::Untyped && **value == Type::Untyped
            )
    }

    fn pattern_hash_key_type_matches(key_type: &Type, key: &RecordKey) -> bool {
        match (key_type, key) {
            (Type::Untyped | Type::Top, _) => true,
            (Type::Symbol, RecordKey::Symbol(_)) => true,
            (Type::String, RecordKey::String(_)) => true,
            (Type::LiteralSymbol(expected), RecordKey::Symbol(actual)) => expected == actual,
            (Type::LiteralString(expected), RecordKey::String(actual)) => expected == actual,
            (Type::Union(parts), _) => parts
                .iter()
                .any(|part| Self::pattern_hash_key_type_matches(part, key)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// pin the `ClassData` shell at 264B (tens of thousands live at once -> directly impacts LSP footprint; evict to cold or a box when exceeded).
    #[test]
    fn class_data_shell_stays_small() {
        assert!(
            std::mem::size_of::<ClassData>() <= 272,
            "ClassData = {}B (> 272B)",
            std::mem::size_of::<ClassData>()
        );
    }

    #[test]
    fn arguments_bind_parameters_by_position() {
        let param = |name: &str, kind| ParamInfo {
            name: name.to_string(),
            kind,
            default_type: None,
        };
        let bound = |params: &[ParamInfo], position| -> Vec<String> {
            params_bound_at(params, position)
                .into_iter()
                .map(|param| param.name.clone())
                .collect()
        };
        let params = [
            param("a", ParamKind::Required),
            param("b", ParamKind::Optional),
            param("rest", ParamKind::Rest),
            param("key", ParamKind::KeywordOptional),
        ];
        assert_eq!(bound(&params, Some(0)), ["a"]);
        assert_eq!(bound(&params, Some(1)), ["b"]);
        assert_eq!(bound(&params, Some(5)), ["rest"]);
        assert_eq!(bound(&params, None), ["a", "b", "rest", "key"]);
        assert!(bound(&params[..2], Some(2)).is_empty());
        let post_required = [
            param("a", ParamKind::Required),
            param("rest", ParamKind::Rest),
            param("z", ParamKind::Required),
        ];
        assert_eq!(bound(&post_required, Some(0)), ["a", "rest", "z"]);
    }

    #[test]
    fn method_index_freeze_round_trip() {
        let mut index = MethodIndex::default();
        index.set_slot(Sym::new("save"), false, 0);
        index.set_slot(Sym::new("save"), true, 1);
        index.set_slot(Sym::new("build"), false, 2);
        index.freeze();
        assert!(matches!(index, MethodIndex::Frozen(_)));
        assert_eq!(index.len(), 2);
        assert_eq!(
            index.get("save").and_then(|slots| slots.get(false)),
            Some(0)
        );
        assert_eq!(index.get("save").and_then(|slots| slots.get(true)), Some(1));
        assert_eq!(index.get("build").and_then(|slots| slots.get(true)), None);
        assert!(index.contains_key("build"));
        assert!(!index.contains_key("missing"));
        assert!(index.get("missing").is_none());

        // a known name updates its slot in place, keeping the packed form.
        index.set_slot(Sym::new("build"), true, 3);
        index.set_slot_if_absent(Sym::new("build"), true, 9);
        assert!(matches!(index, MethodIndex::Frozen(_)));
        assert_eq!(
            index.get("build").and_then(|slots| slots.get(true)),
            Some(3)
        );

        // an unknown name rematerializes the map and keeps the frozen entries.
        index.set_slot(Sym::new("touch"), false, 4);
        assert!(matches!(index, MethodIndex::Live(_)));
        let mut entries: Vec<(String, Option<usize>, Option<usize>)> = index
            .iter()
            .map(|(name, slots)| (name.as_str().to_string(), slots.instance, slots.singleton))
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec![
                ("build".to_string(), Some(2), Some(3)),
                ("save".to_string(), Some(0), Some(1)),
                ("touch".to_string(), Some(4), None),
            ]
        );

        index.freeze();
        assert!(matches!(index, MethodIndex::Frozen(_)));
        assert_eq!(
            index.get("touch").and_then(|slots| slots.get(false)),
            Some(4)
        );
        index.clear();
        assert!(index.is_empty());
        assert!(index.get("save").is_none());
    }

    #[test]
    fn method_file_paths_freeze_round_trip() {
        let a: SharedPath = Arc::from("app/a.rb");
        let b: SharedPath = Arc::from("app/b.rb");
        let mut paths = MethodFilePaths::default();
        paths.insert((Sym::new("one"), false), a.clone());
        paths.insert((Sym::new("two"), true), a.clone());
        paths.freeze();
        assert!(matches!(paths, MethodFilePaths::Uniform(_)));
        assert_eq!(paths.len(), 2);
        assert_eq!(paths.get(&(Sym::new("one"), false)), Some(&a));
        assert_eq!(paths.get(&(Sym::new("two"), false)), None);
        assert_eq!(paths.get(&(Sym::new("missing"), false)), None);

        // a differing path materializes the map and keeps the frozen entries.
        paths.insert((Sym::new("three"), false), b.clone());
        assert!(matches!(paths, MethodFilePaths::PerMethod(_)));
        let mut entries: Vec<(String, bool, String)> = paths
            .iter()
            .map(|((name, is_singleton), path)| {
                (name.as_str().to_string(), is_singleton, path.to_string())
            })
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec![
                ("one".to_string(), false, "app/a.rb".to_string()),
                ("three".to_string(), false, "app/b.rb".to_string()),
                ("two".to_string(), true, "app/a.rb".to_string()),
            ]
        );

        paths.freeze();
        assert!(matches!(paths, MethodFilePaths::PerMethod(_)));
        paths.retain_paths(|path| path.as_ref() == "app/a.rb");
        paths.freeze();
        assert!(matches!(paths, MethodFilePaths::Uniform(_)));
        paths.remove(&(Sym::new("one"), false));
        assert_eq!(paths.len(), 1);
        paths.retain_paths(|_| false);
        assert!(paths.is_empty());
        assert!(matches!(paths, MethodFilePaths::Empty));
    }

    fn test_method(name: &str, raw_return_type: Type) -> MethodDef {
        MethodDef {
            name: Sym::new(name),
            param_infos: Vec::new(),
            raw_return_type,
            sorbet_modifier_comments: Vec::new(),
            rbs_annotated: false,
            origin: MethodOrigin::RubySource,
            attr_ivar: None,
            is_singleton: false,
            rbs_method_types: Default::default(),
            extra_overloads: Vec::new(),
            loc: None,
        }
    }

    fn test_call_site(method_name: &str) -> CallSite {
        CallSite {
            method_name: method_name.into(),
            method_is_singleton: false,
            arg_types: Vec::new(),
            keyword_arg_types: KeywordArgTypes::new(),
            keyword_rest_shape: None,
            block: None,
            caller_context: None,
            open_splat: None,
            self_call: false,
        }
    }

    #[test]
    fn call_site_deep_bytes_includes_keyword_rest_shape() {
        let mut call_site = test_call_site("target");
        let shape = Type::Record(vec![RecordField {
            key: RecordKey::Symbol("value".to_string()),
            value: Type::Array(Some(Box::new(Type::String))),
            optional: true,
        }]);
        let expected_extra = std::mem::size_of::<Type>() + shape.deep_extra_bytes();

        let without_shape = call_site.deep_bytes();
        call_site.keyword_rest_shape = Some(Box::new(shape));

        assert_eq!(call_site.deep_bytes(), without_shape + expected_extra);
    }

    #[test]
    fn attr_return_types_keep_untyped_fields_without_accepting_deferred_refs() {
        let record = Type::Record(vec![RecordField {
            key: RecordKey::Symbol("dynamic".to_string()),
            value: Type::Untyped,
            optional: false,
        }]);
        let deferred_record = Type::Record(vec![RecordField {
            key: RecordKey::Symbol("dynamic".to_string()),
            value: Type::MethodReturnRef("OptionSource".into(), "value".into()),
            optional: false,
        }]);

        assert!(TypeRegistry::is_resolved_attr_return_type(&record));
        assert!(!TypeRegistry::is_resolved_attr_return_type(
            &deferred_record
        ));
        assert!(TypeRegistry::is_resolved_attr_return_type(&Type::Union(
            vec![record, Type::Untyped,]
        )));
    }

    /// finalize also resolves nominals inside compound types in lexical order (unresolved ones stay pending -> cross-file finalize).
    #[test]
    fn finalize_pending_scoped_type_refs_resolves_composite_type_args() {
        let mut registry = TypeRegistry::new();
        let raw_array = Type::Array(Some(Box::new(Type::Class(Sym::new("Inner")))));
        let raw_nilable = Type::Union(vec![Type::Class(Sym::new("Inner")), Type::Nil]);
        registry.mark_user_defined("NS::S");
        registry.add_method_def("NS::S", test_method("xs", raw_array.clone()));
        registry.add_method_def("NS::S", test_method("y", raw_nilable.clone()));
        registry.push_pending_scoped_type_ref(PendingScopedTypeRef {
            owner_class: "NS::S".to_string(),
            method_name: "xs".to_string(),
            is_singleton: false,
            declaration_scope: "NS::S".to_string(),
            raw_type: raw_array.clone(),
        });
        registry.push_pending_scoped_type_ref(PendingScopedTypeRef {
            owner_class: "NS::S".to_string(),
            method_name: "y".to_string(),
            is_singleton: false,
            declaration_scope: "NS::S".to_string(),
            raw_type: raw_nilable,
        });

        // don't write back while the reference target is undefined; keep it pending (stays as the bare fallback).
        registry.finalize_pending_scoped_type_refs();
        assert_eq!(
            registry
                .lookup_method_def("NS::S", "xs", false)
                .unwrap()
                .raw_return_type,
            raw_array
        );

        // once `NS::Inner` is defined, it resolves to the lexical-scope side (`NS::Inner`).
        registry.mark_user_defined("NS::Inner");
        registry.finalize_pending_scoped_type_refs();
        assert_eq!(
            registry
                .lookup_method_def("NS::S", "xs", false)
                .unwrap()
                .raw_return_type,
            Type::Array(Some(Box::new(Type::Class(Sym::new("NS::Inner")))))
        );
        assert_eq!(
            registry
                .lookup_method_def("NS::S", "y", false)
                .unwrap()
                .raw_return_type,
            Type::Union(vec![Type::Class(Sym::new("NS::Inner")), Type::Nil])
        );
        // all references are resolved, so pending is empty.
        assert!(registry.take_pending_scoped_type_refs().is_empty());
    }

    #[test]
    fn method_visibility_setter_removes_entry_when_public() {
        let mut registry = TypeRegistry::new();
        registry.set_method_visibility("A", "foo", false, Some(Visibility::Private));
        assert_eq!(
            registry.method_visibility("A", "foo", false),
            Some(Visibility::Private)
        );
        // specifying `None`, equivalent to `public :foo`, removes it from the map and reverts to Public.
        registry.set_method_visibility("A", "foo", false, None);
        assert_eq!(registry.method_visibility("A", "foo", false), None);
    }

    #[test]
    fn bare_ivar_reader_is_pure_but_unmarked_method_is_not() {
        let mut registry = TypeRegistry::new();
        registry.mark_bare_ivar_reader("A", "corporation", false);
        assert!(registry.is_pure_ivar_reader_method("A", "corporation", false));
        // a method that isn't recorded is not a pure reader.
        assert!(!registry.is_pure_ivar_reader_method("A", "other", false));
        // under singleton dispatch, it doesn't match the instance's bare reader.
        assert!(!registry.is_pure_ivar_reader_method("A", "corporation", true));
    }

    #[test]
    fn schema_column_reader_is_pure_but_writer_and_predicate_are_not() {
        let mut registry = TypeRegistry::new();
        registry.register_dirty_pattern_columns("Post", vec![(Sym::new("title"), Type::String)]);
        // a DB column reader is a pure reader that doesn't write to self.
        assert!(registry.is_pure_ivar_reader_method("Post", "title", false));
        // writer/predicate names aren't in the column-name set, so they aren't pure readers.
        assert!(!registry.is_pure_ivar_reader_method("Post", "title=", false));
        assert!(!registry.is_pure_ivar_reader_method("Post", "title?", false));
        // methods that aren't a different column name are also excluded.
        assert!(!registry.is_pure_ivar_reader_method("Post", "body", false));
    }

    #[test]
    fn generated_column_reader_method_stays_pure_but_a_source_override_does_not() {
        let mut registry = TypeRegistry::new();
        registry.register_dirty_pattern_columns(
            "Post",
            vec![
                (Sym::new("title"), Type::String),
                (Sym::new("body"), Type::String),
            ],
        );
        let start = registry.method_defs_len("Post");
        registry.add_method_def("Post", test_method("title", Type::String));
        registry.add_method_def("Post", test_method("title=", Type::String));
        registry.add_method_def("Post", test_method("body", Type::String));
        registry.mark_methods_synthetic_dsl_from("Post", start);
        // a `def body` in the model may do more than read the column.
        registry.add_method_def("Post", test_method("body", Type::String));
        assert!(registry.is_pure_ivar_reader_method("Post", "title", false));
        assert!(!registry.is_pure_ivar_reader_method("Post", "title=", false));
        assert!(!registry.is_pure_ivar_reader_method("Post", "body", false));
    }

    #[test]
    fn method_visibility_merges_add_if_absent() {
        let mut source = TypeRegistry::new();
        source.set_method_visibility("A", "keep", false, Some(Visibility::Private));
        source.set_method_visibility("A", "loses", false, Some(Visibility::Protected));

        let mut target = TypeRegistry::new();
        // existing entries aren't overwritten (`AddIfAbsent`).
        target.set_method_visibility("A", "loses", false, Some(Visibility::Private));

        target.merge_rbs_registry(&source);

        assert_eq!(
            target.method_visibility("A", "keep", false),
            Some(Visibility::Private)
        );
        assert_eq!(
            target.method_visibility("A", "loses", false),
            Some(Visibility::Private)
        );
    }

    #[test]
    fn resolve_deferred_refs_breaks_recursive_cycles() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def(
            "Foo",
            test_method("a", Type::MethodReturnRef("Foo".into(), "b".into())),
        );
        registry.add_method_def(
            "Foo",
            test_method("b", Type::MethodReturnRef("Foo".into(), "a".into())),
        );

        assert_eq!(
            registry
                .resolve_deferred_refs("Foo", &Type::MethodReturnRef("Foo".into(), "a".into()),),
            Type::Untyped
        );
    }

    fn declare_class(registry: &mut TypeRegistry, name: &str) {
        registry.set_class_location(name, SourceLocation { line: 1, column: 0 });
    }

    #[test]
    fn ancestor_knowledge_complete_for_fully_resolved_chain() {
        let mut registry = TypeRegistry::new();
        // Leaf < Mid < Base (all declared), Leaf includes M (declared, empty).
        declare_class(&mut registry, "Base");
        declare_class(&mut registry, "Mid");
        registry.set_superclass("Mid", "Base");
        declare_class(&mut registry, "M");
        registry.set_is_module("M", true);
        declare_class(&mut registry, "Leaf");
        registry.set_superclass("Leaf", "Mid");
        registry.add_mixin("Leaf", "M", MixinKind::Include);

        // Every superclass / mixin edge resolves to a substantive definition;
        // an empty-but-declared module counts as a fully known surface.
        assert!(registry.ancestor_knowledge_complete("Leaf"));
    }

    #[test]
    fn mixin_lookup_and_ancestor_order_follow_latest_application() {
        let mut registry = TypeRegistry::new();

        declare_class(&mut registry, "IncludeFirst");
        registry.set_is_module("IncludeFirst", true);
        registry.add_method_def(
            "IncludeFirst",
            test_method("value", Type::LiteralInteger(1)),
        );
        declare_class(&mut registry, "IncludeSecond");
        registry.set_is_module("IncludeSecond", true);
        registry.add_method_def(
            "IncludeSecond",
            test_method("value", Type::LiteralInteger(2)),
        );
        declare_class(&mut registry, "IncludeHost");
        registry.add_mixin("IncludeHost", "IncludeFirst", MixinKind::Include);
        registry.add_mixin("IncludeHost", "IncludeSecond", MixinKind::Include);
        assert_eq!(
            registry.resolve_instance_method_call_owners("IncludeHost", "value"),
            vec!["IncludeSecond"]
        );

        declare_class(&mut registry, "PrependFirst");
        registry.set_is_module("PrependFirst", true);
        registry.add_method_def(
            "PrependFirst",
            test_method("value", Type::LiteralInteger(1)),
        );
        declare_class(&mut registry, "PrependSecond");
        registry.set_is_module("PrependSecond", true);
        registry.add_method_def(
            "PrependSecond",
            test_method("value", Type::LiteralInteger(2)),
        );
        declare_class(&mut registry, "PrependHost");
        registry.add_mixin("PrependHost", "PrependFirst", MixinKind::Prepend);
        registry.add_mixin("PrependHost", "PrependSecond", MixinKind::Prepend);
        assert_eq!(
            registry.resolve_instance_method_call_owners("PrependHost", "value"),
            vec!["PrependSecond"]
        );

        declare_class(&mut registry, "ExtendFirst");
        registry.set_is_module("ExtendFirst", true);
        registry.add_method_def("ExtendFirst", test_method("value", Type::LiteralInteger(1)));
        declare_class(&mut registry, "ExtendSecond");
        registry.set_is_module("ExtendSecond", true);
        registry.add_method_def(
            "ExtendSecond",
            test_method("value", Type::LiteralInteger(2)),
        );
        declare_class(&mut registry, "ExtendHost");
        registry.add_mixin("ExtendHost", "ExtendFirst", MixinKind::Extend);
        registry.add_mixin("ExtendHost", "ExtendSecond", MixinKind::Extend);
        assert_eq!(
            registry.resolve_method_call_owners("ExtendHost", "value", true),
            vec![("ExtendSecond".to_string(), false)]
        );

        declare_class(&mut registry, "BasicObject");
        declare_class(&mut registry, "Kernel");
        registry.set_is_module("Kernel", true);
        declare_class(&mut registry, "Object");
        registry.set_superclass("Object", "BasicObject");
        registry.add_mixin("Object", "Kernel", MixinKind::Include);
        declare_class(&mut registry, "AncestorHost");
        registry.add_mixin("AncestorHost", "IncludeFirst", MixinKind::Include);
        registry.add_mixin("AncestorHost", "IncludeSecond", MixinKind::Include);
        registry.add_mixin("AncestorHost", "PrependFirst", MixinKind::Prepend);
        registry.add_mixin("AncestorHost", "PrependSecond", MixinKind::Prepend);

        assert_eq!(
            registry
                .ordered_ancestor_names("AncestorHost")
                .expect("complete ancestor chain")
                .into_iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>(),
            vec![
                "PrependSecond",
                "PrependFirst",
                "AncestorHost",
                "IncludeSecond",
                "IncludeFirst",
                "Object",
                "Kernel",
                "BasicObject",
            ]
        );
    }

    #[test]
    fn mixin_hook_call_sites_use_singleton_targets() {
        let mut registry = TypeRegistry::new();
        registry.set_is_module("Hook", true);

        let mut hook = test_method("included", Type::Untyped);
        hook.is_singleton = true;
        hook.param_infos = vec![ParamInfo {
            name: "base".to_string(),
            kind: ParamKind::Required,
            default_type: None,
        }];
        registry.add_method_def("Hook", hook);
        registry.add_mixin("First", "Hook", MixinKind::Include);
        registry.add_mixin("Second", "Hook", MixinKind::Include);

        registry.apply_mixin_hook_mixins();

        let method = registry
            .lookup_method_def("Hook", "included", true)
            .expect("hook method should be present");
        let params = registry.resolve_params("Hook", method);
        assert_eq!(
            params[0].param_type,
            Type::from_type_vec(vec![
                Type::Singleton(Sym::new("First")),
                Type::Singleton(Sym::new("Second")),
            ])
        );
        assert_eq!(
            registry
                .get_call_sites("Hook")
                .iter()
                .filter(|site| site.method_name.as_ref() == "included")
                .count(),
            2
        );
    }

    #[test]
    fn ancestor_knowledge_incomplete_when_mixin_is_empty_stub() {
        let mut registry = TypeRegistry::new();
        declare_class(&mut registry, "Host");
        // A stub with no loc / methods / superclass / mixins (as synthesized for
        // an undefined constant) has no knowable method surface.
        registry.add_mixin("Host", "PhantomMixin", MixinKind::Include);
        let data = registry
            .class_data
            .get_or_insert_default(Sym::new("PhantomMixin"));
        assert!(!data.has_type_substance());

        assert!(!registry.ancestor_knowledge_complete("Host"));
    }

    #[test]
    fn ancestor_knowledge_incomplete_when_superclass_unresolved() {
        let mut registry = TypeRegistry::new();
        declare_class(&mut registry, "Sub");
        // Superclass name is recorded but never declared -> unknowable surface.
        registry.set_superclass("Sub", "NeverDeclaredBase");

        assert!(!registry.ancestor_knowledge_complete("Sub"));
    }

    #[test]
    fn ancestor_knowledge_complete_terminates_on_cycle() {
        let mut registry = TypeRegistry::new();
        // `class A < A` and mutual includes must terminate rather than recurse
        // forever; a cycle is treated as terminated, not unknown.
        declare_class(&mut registry, "A");
        registry.set_superclass("A", "A");
        declare_class(&mut registry, "B");
        registry.set_is_module("B", true);
        declare_class(&mut registry, "C");
        registry.set_is_module("C", true);
        registry.add_mixin("B", "C", MixinKind::Include);
        registry.add_mixin("C", "B", MixinKind::Include);

        assert!(registry.ancestor_knowledge_complete("A"));
        assert!(registry.ancestor_knowledge_complete("B"));
    }

    #[test]
    fn ancestor_knowledge_complete_for_modeled_framework_base() {
        let mut registry = TypeRegistry::new();
        // The superclass is a modeled framework base, so the constant chain is complete.
        declare_class(&mut registry, "Item");
        registry.set_superclass("Item", "ApplicationRecord");

        assert!(registry.ancestor_knowledge_complete("Item"));
    }

    #[test]
    fn open_schema_columns_leave_the_method_surface_unproven() {
        let mut registry = TypeRegistry::new();
        declare_class(&mut registry, "Item");
        registry.set_superclass("Item", "ApplicationRecord");
        registry.register_dirty_pattern_columns("Item", vec![(Sym::new("id"), Type::Integer)]);
        assert!(registry.method_surface_knowledge_complete("Item", false));

        registry.mark_schema_columns_open("Item");
        assert!(!registry.method_surface_knowledge_complete("Item", false));
        assert!(registry.schema_column_names("Item").is_none());
    }

    #[test]
    fn active_record_method_surface_requires_schema_or_generated_declarations() {
        let mut registry = TypeRegistry::new();
        declare_class(&mut registry, "Item");
        registry.set_superclass("Item", "ApplicationRecord");

        assert!(!registry.method_surface_knowledge_complete("Item", false));
        assert!(!registry.method_surface_knowledge_complete("Item", true));

        registry.register_dirty_pattern_columns("Item", vec![(Sym::new("id"), Type::Integer)]);
        assert!(registry.method_surface_knowledge_complete("Item", false));
        assert!(!registry.method_surface_knowledge_complete("Item", true));

        // Merged generated declarations (a method sourced from an `.rbi`)
        // make the surface provable again.
        registry
            .class_data_mut("Item")
            .method_file_paths
            .insert((Sym::new("person_id"), false), Arc::from("dsl/item.rbi"));
        assert!(registry.method_surface_knowledge_complete("Item", true));

        let mut rbi_only = TypeRegistry::new();
        declare_class(&mut rbi_only, "RbiItem");
        rbi_only.set_superclass("RbiItem", "ApplicationRecord");
        rbi_only
            .class_data_mut("RbiItem")
            .method_file_paths
            .insert((Sym::new("name"), false), Arc::from("dsl/item.rbi"));
        assert!(rbi_only.method_surface_knowledge_complete("RbiItem", true));
    }

    #[test]
    fn method_surface_open_when_chain_defines_method_missing() {
        let mut registry = TypeRegistry::new();
        // `method_missing` present on the chain -> the method surface is open (responds to any call; constant lookup is unaffected).
        declare_class(&mut registry, "Config");
        declare_class(&mut registry, "DynamicBase");
        registry.set_superclass("Config", "DynamicBase");
        registry.add_method_def("DynamicBase", test_method("method_missing", Type::Untyped));

        assert!(registry.ancestor_knowledge_complete("Config"));
        assert!(!registry.method_surface_knowledge_complete("Config", false));
        assert!(!registry.method_surface_knowledge_complete("Config", true));
    }

    #[test]
    fn resolve_deferred_refs_caps_deep_structural_types() {
        let registry = TypeRegistry::new();
        let cap = TypeRegistry::DEFERRED_REF_MAX_DEPTH;
        assert!(!TypeRegistry::type_needs_deferred_resolution(&Type::Array(
            Some(Box::new(Type::String))
        )));
        let mut ty = Type::Tuple(Vec::new());
        for _ in 0..cap + 9 {
            ty = Type::Array(Some(Box::new(ty)));
        }

        assert!(TypeRegistry::type_needs_deferred_resolution(&ty));
        let resolved = registry.resolve_deferred_refs_for_context("Object", false, &ty);

        let mut expected = Type::Untyped;
        for _ in 0..cap {
            expected = Type::Array(Some(Box::new(expected)));
        }
        assert_eq!(resolved, expected);

        let mut ty = Type::Tuple(Vec::new());
        for _ in 0..cap + 9 {
            ty = Type::Tuple(vec![ty]);
        }

        let resolved = registry.resolve_deferred_refs_for_context("Object", false, &ty);

        let mut expected = Type::Untyped;
        for _ in 0..cap {
            expected = Type::Tuple(vec![expected]);
        }
        assert_eq!(resolved, expected);
    }

    #[test]
    fn add_method_def_stores_param_names_in_param_infos() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def(
            "Foo",
            MethodDef {
                name: Sym::new("call"),
                param_infos: vec![ParamInfo {
                    name: "value".to_string(),
                    kind: ParamKind::Required,
                    default_type: None,
                }],
                raw_return_type: Type::Untyped,
                sorbet_modifier_comments: Vec::new(),
                rbs_annotated: false,
                origin: MethodOrigin::RubySource,
                attr_ivar: None,
                is_singleton: false,
                rbs_method_types: Default::default(),
                extra_overloads: Vec::new(),
                loc: None,
            },
        );

        let method = registry
            .lookup_method_def("Foo", "call", false)
            .expect("method should be stored");
        assert_eq!(method.param_name_at(0).as_deref(), Some("value"));
        assert_eq!(method.effective_param_names(), vec!["value".to_string()]);
    }

    #[test]
    fn take_method_body_summary_keeps_local_method_block_meta() {
        let mut registry = TypeRegistry::new();
        registry.set_file_path("Foo", "foo.rb");
        registry.set_file_path("Bar", "bar.rb");
        registry.set_method_block_meta(
            "Foo",
            "call",
            false,
            MethodBlockMeta {
                yield_param_types: vec![Type::Integer],
                return_type: None,
                forwarded_block: None,
                yields: true,
                yields_at_least_once: false,
                yield_requires_block: None,
                block_flow: None,
                blockless_return: None,
            },
        );
        registry.set_method_block_meta(
            "Foo",
            "build",
            true,
            MethodBlockMeta {
                yield_param_types: vec![Type::String],
                return_type: None,
                forwarded_block: None,
                yields: true,
                yields_at_least_once: false,
                yield_requires_block: None,
                block_flow: None,
                blockless_return: None,
            },
        );
        registry.set_method_block_meta(
            "Bar",
            "skip",
            false,
            MethodBlockMeta {
                yield_param_types: vec![Type::Symbol],
                return_type: None,
                forwarded_block: None,
                yields: true,
                yields_at_least_once: false,
                yield_requires_block: None,
                block_flow: None,
                blockless_return: None,
            },
        );

        let summary = registry.take_method_body_summary("foo.rb");
        let foo_meta = summary
            .method_block_meta_by_class
            .iter()
            .find(|(name, _)| name.as_ref() == "Foo")
            .map(|(_, meta)| meta)
            .expect("Foo method block meta should be summarized");
        assert_eq!(summary.method_block_meta_by_class.len(), 1);
        assert_eq!(
            foo_meta
                .instance
                .get("call")
                .map(|meta| meta.yield_param_types.clone()),
            Some(vec![Type::Integer])
        );
        assert_eq!(
            foo_meta
                .singleton
                .get("build")
                .map(|meta| meta.yield_param_types.clone()),
            Some(vec![Type::String])
        );
    }

    #[test]
    fn call_site_store_preserves_insertion_order_across_chunks() {
        // pins order-equivalence with the old representation that appended to a single Vec.
        // the only safe invariant is "the same elements are iterated in the same order".
        let mut store = CallSiteStore::default();
        store.push(test_call_site("t0"));
        store.push_chunk(Arc::from(vec![test_call_site("c0"), test_call_site("c1")]));
        store.push(test_call_site("t1"));
        store.push_chunk(Arc::from(vec![test_call_site("c2")]));
        store.extend([test_call_site("t2"), test_call_site("t3")]);

        let expected = ["t0", "c0", "c1", "t1", "c2", "t2", "t3"];
        assert_eq!(store.len(), expected.len());
        let flat: Vec<&str> = store.iter().map(|s| s.method_name.as_ref()).collect();
        assert_eq!(flat, expected);
        let by_index: Vec<&str> = (0..store.len())
            .map(|i| store.get(i).method_name.as_ref())
            .collect();
        assert_eq!(by_index, expected);
        let taken: Vec<String> = store
            .take_all()
            .into_iter()
            .map(|s| s.method_name.to_string())
            .collect();
        assert_eq!(taken, expected);
        assert!(store.is_empty());
    }

    #[test]
    fn merge_rbs_registry_keeps_method_block_meta_lookupable() {
        let mut rbs = TypeRegistry::new();
        rbs.set_method_block_meta(
            "Foo",
            "call",
            false,
            MethodBlockMeta {
                yield_param_types: vec![Type::Integer],
                return_type: None,
                forwarded_block: None,
                yields: true,
                yields_at_least_once: false,
                yield_requires_block: None,
                block_flow: None,
                blockless_return: None,
            },
        );

        let mut registry = TypeRegistry::new();
        registry.merge_rbs_registry(&rbs);

        let meta = registry
            .lookup_method_block_meta("Foo", "call", false)
            .expect("merged method block meta should be available");
        assert_eq!(meta.yield_param_types, vec![Type::Integer]);
    }

    #[test]
    fn merge_rbs_registry_keeps_absolute_superclass_resolution() {
        let mut rbs = TypeRegistry::new();
        rbs.set_superclass("Import::Child", "::Base");

        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("Base");
        registry.mark_user_defined("Import::Base");
        registry.merge_rbs_registry(&rbs);

        assert_eq!(registry.get_superclass("Import::Child"), Some("Base"));
    }

    #[test]
    fn class_name_pool_reuses_superclass_mixin_and_summary_names() {
        let mut registry = TypeRegistry::new_pooled();
        registry.set_superclass("Child", "Parent");
        registry.add_mixin("Child", "Enumerable", MixinKind::Include);
        registry.add_call_site(
            "Child",
            CallSite {
                method_name: "call".into(),
                method_is_singleton: false,
                arg_types: Vec::new(),
                keyword_arg_types: KeywordArgTypes::new(),
                keyword_rest_shape: None,
                block: None,
                caller_context: None,
                open_splat: None,
                self_call: false,
            },
        );
        registry.set_file_path("Child", "child.rb");

        let parent_name = registry.shared_name("Parent");
        let enumerable_name = registry.shared_name("Enumerable");
        let child_name = registry.shared_name("Child");

        let data = registry.class_data_for("Child").expect("child data");
        assert!(std::sync::Arc::ptr_eq(
            data.superclass.as_ref().expect("superclass"),
            &parent_name
        ));
        assert!(std::sync::Arc::ptr_eq(
            &data.mixins[0].module_name,
            &enumerable_name
        ));

        let summary = registry.take_method_body_summary("child.rb");
        let (summary_child_name, _) = summary
            .call_sites_by_class
            .first()
            .expect("call site summary should exist");
        assert!(std::sync::Arc::ptr_eq(summary_child_name, &child_name));
    }

    #[test]
    fn finalize_pending_call_site_summaries_merges_only_pending_classes() {
        let mut registry = TypeRegistry::new();
        registry.add_call_site("Foo", test_call_site("call"));
        registry.add_call_site("Foo", test_call_site("call"));

        let summary = MethodBodySummary {
            call_sites_by_class: vec![("Bar".into(), vec![test_call_site("run")].into())],
            ..MethodBodySummary::default()
        };
        registry.apply_method_body_summary(&summary);

        assert!(
            registry
                .class_data_for("Foo")
                .expect("foo data")
                .has_pending_call_site_summary
        );
        assert!(
            !registry
                .class_data_for("Bar")
                .expect("bar data")
                .has_pending_call_site_summary
        );

        registry.finalize_pending_call_site_summaries();

        let foo = registry.class_data_for("Foo").expect("foo data");
        assert_eq!(foo.call_sites.len(), 1);
        assert!(!foo.has_pending_call_site_summary);

        let bar = registry.class_data_for("Bar").expect("bar data");
        assert_eq!(bar.call_sites.len(), 1);
        assert!(!bar.has_pending_call_site_summary);
    }

    #[test]
    fn merged_call_sites_keep_the_order_each_method_was_first_called() {
        let mut registry = TypeRegistry::new();
        for name in ["scope_to", "operation_name", "scope_to", "feature_category"] {
            registry.add_call_site("Job", test_call_site(name));
        }
        registry.finalize_pending_call_site_summaries();

        let names: Vec<String> = registry
            .class_data_for("Job")
            .expect("job data")
            .call_sites
            .iter()
            .map(|site| site.method_name.to_string())
            .collect();
        assert_eq!(names, ["scope_to", "operation_name", "feature_category"]);
    }

    #[test]
    fn applying_method_body_summary_invalidates_resolved_parameter_cache() {
        let mut registry = TypeRegistry::new();
        let mut method = test_method("consume", Type::Untyped);
        method.is_singleton = true;
        method.param_infos.push(ParamInfo {
            name: "value".to_string(),
            kind: ParamKind::Optional,
            default_type: Some(Type::Nil),
        });
        registry.add_method_def("Receiver", method);

        let before = registry
            .lookup_method_sig_with_hint("Receiver", "consume", true)
            .expect("method signature should be available");
        assert_eq!(before.params[0].param_type, Type::Nil);

        let mut call_site = test_call_site("consume");
        call_site.method_is_singleton = true;
        call_site.arg_types.push(Type::Class(Sym::new("Item")));
        registry.apply_method_body_summary(&MethodBodySummary {
            call_sites_by_class: vec![("Receiver".into(), Arc::from(vec![call_site]))],
            ..MethodBodySummary::default()
        });

        let after = registry
            .lookup_method_sig_with_hint("Receiver", "consume", true)
            .expect("method signature should remain available");
        assert!(matches!(
            &after.params[0].param_type,
            Type::Union(parts)
                if parts.contains(&Type::Nil)
                    && parts.contains(&Type::Class(Sym::new("Item")))
        ));
    }

    /// accumulation during grouping (unnormalized union buildup) gets canonicalized on write-back,
    /// guaranteeing the same normal form as per-merge sort+dedup.
    #[test]
    fn finalize_call_site_summaries_canonicalizes_accumulated_unions() {
        let mut registry = TypeRegistry::new();
        let with_arg = |ty: Type| {
            let mut site = test_call_site("call");
            site.arg_types = vec![ty];
            site
        };
        registry.add_call_site("Foo", with_arg(Type::String));
        registry.add_call_site("Foo", with_arg(Type::Integer));
        registry.add_call_site("Foo", with_arg(Type::Nil));
        registry.add_call_site("Foo", with_arg(Type::Integer));
        registry.add_call_site("Foo", with_arg(Type::Untyped));

        registry.finalize_pending_call_site_summaries();

        let foo = registry.class_data_for("Foo").expect("foo data");
        assert_eq!(foo.call_sites.len(), 1);
        let summary = foo.call_sites.iter().next().expect("summary site");
        assert_eq!(
            summary.arg_types[0],
            Type::from_type_vec(vec![Type::String, Type::Integer, Type::Nil]),
            "accumulated slot must be canonical (sorted / deduped / untyped dropped)"
        );
    }

    /// a slot saturated past the union cap settles to untyped regardless of merge order.
    #[test]
    fn saturated_call_site_slot_collapses_to_untyped_deterministically() {
        let mut registry = TypeRegistry::new();
        for i in 0..=(Type::UNION_CARDINALITY_LIMIT) {
            let mut site = test_call_site("call");
            site.arg_types = vec![Type::LiteralInteger(i as i64)];
            registry.add_call_site("Foo", site);
        }

        registry.finalize_pending_call_site_summaries();

        let foo = registry.class_data_for("Foo").expect("foo data");
        assert_eq!(foo.call_sites.len(), 1);
        let summary = foo.call_sites.iter().next().expect("summary site");
        assert_eq!(summary.arg_types[0], Type::Untyped);
    }

    #[test]
    fn drop_transient_collection_state_keeps_lookup_facts() {
        let mut registry = TypeRegistry::new_pooled();
        registry.set_superclass("Child", "Parent");
        registry.add_call_site("Child", test_call_site("call"));
        registry.apply_global_resolution();

        registry.drop_transient_collection_state();

        let data = registry.class_data_for("Child").expect("child data");
        // the call site body stays because hover's attr type inference/propagation reads it.
        assert_eq!(data.call_sites.len(), 1);
        // fingerprint is only used for dedup during collection, so it is dropped.
        assert!(data.call_site_fingerprints.is_none());
        assert_eq!(
            data.superclass.as_deref(),
            Some("Parent"),
            "structural facts must survive the drop pass"
        );
    }

    #[test]
    fn propagate_call_sites_for_target_classes_filters_by_target_method_names() {
        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("Provider");
        registry.mark_user_defined("Child");
        registry.mark_user_defined("Noise");
        registry.set_superclass("Child", "Provider");
        registry.add_method_def("Provider", test_method("greeting", Type::String));
        registry.add_call_site("Child", test_call_site("greeting"));
        registry.add_call_site("Noise", test_call_site("unrelated"));

        let mut targets = HashSet::new();
        targets.insert("Provider".to_string());
        registry.propagate_call_sites_for_target_classes(&targets);

        let provider = registry.class_data_for("Provider").expect("provider");
        assert!(
            provider
                .call_sites
                .iter()
                .any(|site| site.method_name.as_ref() == "greeting"),
            "matching target method names should still propagate"
        );
        let noise = registry.class_data_for("Noise").expect("noise");
        assert_eq!(
            noise.call_sites.len(),
            1,
            "non-target classes should keep only their own call sites"
        );
    }

    #[test]
    fn method_index_distinguishes_instance_and_singleton_variants() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def("Foo", test_method("call", Type::Integer));
        let mut singleton = test_method("call", Type::String);
        singleton.is_singleton = true;
        registry.add_method_def("Foo", singleton);

        let instance = registry
            .lookup_method_def("Foo", "call", false)
            .expect("instance method should exist");
        let singleton = registry
            .lookup_method_def("Foo", "call", true)
            .expect("singleton method should exist");

        assert_eq!(instance.raw_return_type, Type::Integer);
        assert_eq!(singleton.raw_return_type, Type::String);
        assert!(registry.has_method_variant("Foo", "call", false));
        assert!(registry.has_method_variant("Foo", "call", true));
    }

    #[test]
    fn method_completion_orders_by_lookup_distance_then_operators_last() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def("P", test_method("parent", Type::Integer));
        registry.add_method_def("M", test_method("mixed", Type::Integer));
        registry.add_method_def("C", test_method("zeta", Type::Integer));
        registry.add_method_def("C", test_method("==", Type::Bool));
        registry.add_method_def("C", test_method("alpha", Type::Integer));
        registry.add_method_def("C", test_method("_private_ish", Type::Integer));
        registry.add_method_def("P", test_method("to_s", Type::Integer));
        registry.add_method_def("Kernel", test_method("to_s", Type::String));
        registry.add_method_def("Kernel", test_method("puts", Type::Nil));
        registry.set_superclass("C", "P");
        registry.add_mixin("C", "M", MixinKind::Include);

        let candidates =
            registry.method_completion_candidates_for_type(&Type::Class(Sym::new("C")), false);
        let entries: Vec<(&str, &str)> = candidates
            .iter()
            .map(|candidate| (candidate.name.as_str(), candidate.owner_class.as_str()))
            .collect();

        // `P#to_s` overrides `Kernel#to_s` even though `M` is visited before `P`.
        assert_eq!(
            entries,
            [
                ("_private_ish", "C"),
                ("alpha", "C"),
                ("zeta", "C"),
                ("==", "C"),
                ("mixed", "M"),
                ("parent", "P"),
                ("to_s", "P"),
                ("puts", "Kernel"),
            ]
        );
    }

    #[test]
    fn method_completion_for_union_ranks_by_farthest_member() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def("Base", test_method("shared", Type::Integer));
        registry.add_method_def("A", test_method("value", Type::Integer));
        registry.add_method_def("B", test_method("value", Type::String));
        registry.set_superclass("A", "Base");
        registry.set_superclass("B", "Base");

        let names: Vec<String> = registry
            .method_completion_candidates_for_type(
                &Type::Union(vec![Type::Class(Sym::new("A")), Type::Class(Sym::new("B"))]),
                false,
            )
            .into_iter()
            .map(|candidate| candidate.name)
            .collect();

        assert_eq!(names, ["value", "shared"]);
    }

    #[test]
    fn method_completion_for_union_merges_common_method_signature() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def("A", test_method("value", Type::Integer));
        registry.add_method_def("A", test_method("only_a", Type::Integer));
        registry.add_method_def("B", test_method("value", Type::String));

        let candidates = registry.method_completion_candidates_for_type(
            &Type::Union(vec![Type::Class(Sym::new("A")), Type::Class(Sym::new("B"))]),
            false,
        );

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].name, "value");
        assert_eq!(candidates[0].owner_class, "A | B");
        assert_eq!(
            candidates[0].sig.return_type,
            Type::from_type_vec(vec![Type::Integer, Type::String])
        );
    }

    #[test]
    fn constant_completion_candidates_follow_constant_aliases() {
        let mut registry = TypeRegistry::new();
        registry.set_is_module("Outer", true);
        registry.mark_user_defined("Outer::Inner");
        registry.set_is_module("Outer::Helper", true);
        registry.mark_user_defined("Outer::C");
        registry.set_constant("Outer", "VALUE", Type::Integer, None, None);
        registry.set_constant("Outer::Inner", "NESTED", Type::String, None, None);
        registry.set_constant(
            "Object",
            "Alias",
            Type::Singleton(Sym::new("Outer")),
            None,
            None,
        );

        let candidates = registry.constant_completion_candidates_for_namespace("Alias", "");
        let names: Vec<_> = candidates
            .iter()
            .map(|candidate| candidate.name.as_str())
            .collect();

        assert_eq!(names, vec!["C", "Helper", "Inner", "VALUE"]);
        let inner = candidates
            .iter()
            .find(|candidate| candidate.name == "Inner")
            .expect("Inner candidate");
        assert_eq!(inner.full_name, "Outer::Inner");
        assert_eq!(inner.kind, ConstantCompletionKind::Class);
        let helper = candidates
            .iter()
            .find(|candidate| candidate.name == "Helper")
            .expect("Helper candidate");
        assert_eq!(helper.kind, ConstantCompletionKind::Module);
        let value = candidates
            .iter()
            .find(|candidate| candidate.name == "VALUE")
            .expect("VALUE candidate");
        assert_eq!(value.const_type, Some(Type::Integer));

        let relative_candidates =
            registry.constant_completion_candidates_for_namespace("Inner", "Outer::C");
        assert_eq!(relative_candidates.len(), 1);
        assert_eq!(relative_candidates[0].name, "NESTED");
        assert_eq!(relative_candidates[0].full_name, "Outer::Inner::NESTED");
    }

    #[test]
    fn update_method_return_type_variant_keeps_instance_and_singleton_separate() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def("Foo", test_method("call", Type::Integer));
        let mut singleton = test_method("call", Type::String);
        singleton.is_singleton = true;
        registry.add_method_def("Foo", singleton);

        registry.update_method_return_type_variant("Foo", "call", true, Type::Bool);

        let instance = registry
            .lookup_method_def("Foo", "call", false)
            .expect("instance method should exist");
        let singleton = registry
            .lookup_method_def("Foo", "call", true)
            .expect("singleton method should exist");

        assert_eq!(instance.raw_return_type, Type::Integer);
        assert_eq!(singleton.raw_return_type, Type::Bool);
    }

    #[test]
    fn display_resolution_resolves_target_classes_via_external_method_chains() {
        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("Provider");
        registry.mark_user_defined("Consumer");
        registry.add_method_def("Provider", test_method("value", Type::Integer));
        registry.add_method_def(
            "Provider",
            test_method(
                "wrapper",
                Type::MethodReturnRef("Provider".into(), "value".into()),
            ),
        );
        registry.add_method_def(
            "Consumer",
            test_method(
                "call",
                Type::MethodReturnRef("Provider".into(), "wrapper".into()),
            ),
        );

        let target_classes = HashSet::from([String::from("Consumer")]);
        registry.apply_display_resolution_for_targets(&target_classes);

        let consumer = registry
            .lookup_method_def("Consumer", "call", false)
            .expect("consumer method should exist");
        assert_eq!(consumer.raw_return_type, Type::Integer);

        let provider = registry
            .lookup_method_def("Provider", "wrapper", false)
            .expect("provider wrapper should exist");
        assert_eq!(
            provider.raw_return_type,
            Type::MethodReturnRef("Provider".into(), "value".into())
        );
    }

    #[test]
    fn global_resolution_resolves_subclass_method_refs() {
        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("Base");
        registry.mark_user_defined("Child");
        registry.set_superclass("Child", "Base");
        registry.add_method_def("Child", test_method("value", Type::Integer));
        registry.add_method_def(
            "Base",
            test_method(
                "call_value",
                Type::MethodReturnRef("Base".into(), "value".into()),
            ),
        );

        registry.apply_global_resolution();

        let method = registry
            .lookup_method_def("Base", "call_value", false)
            .expect("base method should exist");
        assert_eq!(method.raw_return_type, Type::Integer);
    }

    #[test]
    fn global_resolution_resolves_refs_inside_structural_types() {
        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("Box");
        registry.add_method_def("Box", test_method("value", Type::Integer));
        registry.add_method_def(
            "Box",
            test_method(
                "record",
                Type::Record(vec![RecordField {
                    key: RecordKey::Symbol("value".to_string()),
                    value: Type::MethodReturnRef("Box".into(), "value".into()),
                    optional: false,
                }]),
            ),
        );
        registry.add_method_def(
            "Box",
            test_method(
                "callback",
                Type::proc_untyped_params(
                    Type::MethodReturnRef("Box".into(), "value".into()),
                    0,
                    false,
                    None,
                ),
            ),
        );
        registry.add_method_def(
            "Box",
            test_method(
                "hash",
                Type::Hash(
                    Some(Box::new(Type::Symbol)),
                    Some(Box::new(Type::MethodReturnRef(
                        "Box".into(),
                        "value".into(),
                    ))),
                ),
            ),
        );

        registry.apply_global_resolution();

        let record = registry
            .lookup_method_def("Box", "record", false)
            .expect("record method");
        assert_eq!(
            record.raw_return_type,
            Type::Record(vec![RecordField {
                key: RecordKey::Symbol("value".to_string()),
                value: Type::Integer,
                optional: false,
            }])
        );
        let callback = registry
            .lookup_method_def("Box", "callback", false)
            .expect("callback method");
        assert_eq!(
            callback.raw_return_type,
            Type::proc_untyped_params(Type::Integer, 0, false, None)
        );
        let hash = registry
            .lookup_method_def("Box", "hash", false)
            .expect("hash method");
        assert_eq!(
            hash.raw_return_type,
            Type::Hash(Some(Box::new(Type::Symbol)), Some(Box::new(Type::Integer)))
        );
    }

    #[test]
    fn global_resolution_resolves_pattern_refs_after_subject_refs() {
        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("User");
        registry.add_method_def("User", test_method("name", Type::String));
        registry.add_method_def(
            "User",
            test_method(
                "payload",
                Type::Record(vec![RecordField {
                    key: RecordKey::Symbol("name".to_string()),
                    value: Type::MethodReturnRef("User".into(), "name".into()),
                    optional: false,
                }]),
            ),
        );
        registry.add_method_def(
            "User",
            test_method(
                "extracted_name",
                Type::PatternKeyRef(
                    Box::new(Type::MethodReturnRef("User".into(), "payload".into())),
                    Box::new(RecordKey::Symbol("name".to_string())),
                ),
            ),
        );

        registry.apply_global_resolution();

        let method = registry
            .lookup_method_def("User", "extracted_name", false)
            .expect("extracted method");
        assert_eq!(method.raw_return_type, Type::String);
    }

    #[test]
    fn subclass_resolution_resolves_refs_inside_records() {
        let mut registry = TypeRegistry::new();
        registry.mark_user_defined("Base");
        registry.mark_user_defined("Child");
        registry.set_superclass("Child", "Base");
        registry.add_method_def("Child", test_method("value", Type::Integer));
        registry.add_method_def(
            "Base",
            test_method(
                "snapshot",
                Type::Record(vec![RecordField {
                    key: RecordKey::Symbol("value".to_string()),
                    value: Type::MethodReturnRef("Base".into(), "value".into()),
                    optional: false,
                }]),
            ),
        );

        registry.apply_global_resolution();

        let method = registry
            .lookup_method_def("Base", "snapshot", false)
            .expect("snapshot method");
        assert_eq!(
            method.raw_return_type,
            Type::Record(vec![RecordField {
                key: RecordKey::Symbol("value".to_string()),
                value: Type::Integer,
                optional: false,
            }])
        );
    }
}
