use super::plugins::known_class_body_dsl_method;
use super::*;
use crate::rbs::display::{
    format_hover_callable_type, format_hover_inferred_method_sig, format_hover_method_sig,
};
use crate::rbs::ir as rbs_ir;
use crate::types::Sym;
use crate::types::{HoverBlockSig, HoverOverloadSig, Param, ParamKind};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone)]
pub(crate) enum HoverTarget {
    Value(Type),
    MethodCall {
        receiver_type: Type,
        result_type: Type,
        has_block: bool,
        safe_navigation: bool,
        singleton_dispatch: bool,
        respond_to_guards: Vec<Vec<String>>,
    },
    MethodDefinition {
        owner_type: Type,
        is_singleton: bool,
    },
}

pub(crate) struct TypeExplanation {
    pub(crate) hover: crate::parser::HoverResult,
    pub(crate) steps: Vec<TypeExplanationStep>,
    pub(crate) truncated: bool,
}

#[derive(Clone)]
pub(crate) struct TypeExplanationStep {
    pub(crate) depth: usize,
    pub(crate) parent: Option<usize>,
    pub(crate) relation: String,
    pub(crate) method: Option<TypeExplanationMethod>,
    pub(crate) call_site: Option<TypeExplanationCallSite>,
    pub(crate) callers: Vec<TypeExplanationCallSite>,
    pub(crate) callers_truncated: bool,
    pub(crate) body_returns: Vec<TypeExplanationBodyReturn>,
    pub(crate) body_returns_truncated: bool,
}

#[derive(Clone)]
pub(crate) struct TypeExplanationMethod {
    pub(crate) owner: String,
    pub(crate) name: String,
    pub(crate) definition_name: String,
    pub(crate) is_singleton: bool,
    pub(crate) signature: Option<String>,
    pub(crate) origins: Vec<String>,
    pub(crate) declaration_path: Option<String>,
    pub(crate) declaration_location: Option<SourceLocation>,
}

#[derive(Clone)]
pub(crate) struct TypeExplanationCallSite {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) method_name: String,
    pub(crate) receiver_type: Type,
    pub(crate) inferred_type: Option<Type>,
    pub(crate) arguments: Vec<TypeExplanationArgument>,
}

#[derive(Clone)]
pub(crate) struct TypeExplanationArgument {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) keyword: Option<String>,
    pub(crate) positional_index: Option<usize>,
    pub(crate) inferred_type: Type,
}

#[derive(Clone)]
pub(crate) struct TypeExplanationBodyReturn {
    pub(crate) owner: String,
    pub(crate) method_name: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) inferred_type: Type,
    pub(crate) declared_types: Option<Vec<Type>>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct TypeExplanationMethodKey {
    owner: String,
    dispatch_name: String,
    definition_name: String,
    is_singleton: bool,
    declaration_path: Option<String>,
    declaration_location: Option<SourceLocation>,
}

#[derive(Clone)]
struct ResolvedTypeExplanationMethod {
    evidence: TypeExplanationMethod,
    key: TypeExplanationMethodKey,
}

struct TypeExplanationTraversal<'a> {
    source: &'a str,
    max_depth: usize,
    max_steps: usize,
    steps: Vec<TypeExplanationStep>,
    visited: HashSet<TypeExplanationMethodKey>,
    truncated: bool,
}

#[derive(Clone, Copy)]
struct TypeExplanationLink {
    depth: usize,
    parent: Option<usize>,
    relation: &'static str,
}

const MAX_EXPLANATION_CALLERS: usize = 16;
const MAX_EXPLANATION_BODY_RETURNS: usize = 8;

#[derive(Clone)]
pub(crate) struct HoverSnapshot {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
    pub(crate) target: HoverTarget,
    pub(crate) class_context: String,
    pub(crate) method_context: Option<String>,
    pub(crate) method_context_singleton_dispatch: Option<bool>,
}

#[derive(Clone)]
pub(crate) struct ArgCheckArg {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) ty: Type,
    pub(crate) keyword: Option<String>,
    pub(crate) positional_index: Option<usize>,
}

#[derive(Clone)]
pub(crate) struct ArgCheckSite {
    pub(crate) receiver_type: Type,
    pub(crate) method_name: String,
    pub(crate) is_singleton: bool,
    pub(crate) safe_navigation: bool,
    pub(crate) class_context: String,
    pub(crate) method_context: Option<String>,
    pub(crate) method_context_singleton_dispatch: Option<bool>,
    pub(crate) args: Vec<ArgCheckArg>,
    pub(crate) positional_count: usize,
    pub(crate) has_pos_splat: bool,
    pub(crate) keyword_names: Vec<String>,
    pub(crate) has_kwsplat: bool,
    pub(crate) block_shape: Option<HoverBlockShape>,
    pub(crate) block_return_type: Option<Type>,
    pub(crate) call_start: usize,
    pub(crate) call_end: usize,
}

impl ArgCheckSite {
    pub(super) fn has_same_coalescing_key(&self, other: &Self) -> bool {
        self.class_context == other.class_context
            && self.method_context == other.method_context
            && self.method_name == other.method_name
            && self.is_singleton == other.is_singleton
            && self.method_context_singleton_dispatch == other.method_context_singleton_dispatch
    }
}

#[derive(Clone, Default)]
pub(crate) struct HoverBlockShape {
    pub(crate) required_positionals: usize,
    pub(crate) rest_positionals: bool,
    pub(crate) trailing_positionals: usize,
    pub(crate) required_keywords: Vec<String>,
    pub(crate) optional_keywords: Vec<String>,
    pub(crate) rest_keywords: bool,
}

#[derive(Clone)]
struct HoverCallArguments {
    positional: Vec<Type>,
    positional_slots: Vec<Option<Type>>,
    keywords: HashMap<String, Type>,
    has_pos_splat: bool,
    has_kwsplat: bool,
    block_shape: Option<HoverBlockShape>,
    block_return_type: Option<Type>,
}

#[derive(Clone)]
pub(crate) struct UnresolvedConstantSite {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
    pub(crate) class_context: String,
}

#[derive(Clone)]
pub(crate) struct MissingRecordKeySite {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) key: String,
    pub(crate) record_key: RecordKey,
    pub(crate) receiver_type: Option<Type>,
}

// Only reports `No`; `Unknown` stays silent to avoid false positives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ArgCompat {
    Yes,
    No,
    Unknown,
}

impl<'a> InferenceEngine<'a> {
    pub(super) fn receiver_may_resolve_to_union(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Union(_)
                | Type::ParamRef(_)
                | Type::KeywordParamRef(_)
                | Type::IvarRef(_)
                | Type::GlobalVariableRef(_)
                | Type::MethodReturnRef(_, _)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(_, _)
                | Type::DeferredSafeNavigation(_, _)
                | Type::TruthyProjection(_)
                | Type::FalsyProjection(_)
                | Type::NonNilProjection(_)
                | Type::OrWriteReader(_)
        )
    }

    pub(super) fn unresolved_method_calls_for_snapshots(&mut self) -> Vec<UnresolvedMethodCall> {
        let snapshots = std::mem::take(&mut self.var_snapshots);
        let mut seen = BTreeSet::new();
        let mut calls = Vec::new();
        // Ancestor walks are memoized locally to this pass (a persistent memo could go stale while the replay registry is lazy-merging).
        let mut unknown_surface_cache: std::collections::HashMap<String, bool> =
            std::collections::HashMap::new();
        let mut ancestor_complete_cache: std::collections::HashMap<(String, bool), bool> =
            std::collections::HashMap::new();
        let mut union_surface_cache: std::collections::HashMap<(String, bool), bool> =
            std::collections::HashMap::new();
        let mut method_exists_cache: std::collections::HashMap<(Type, String), bool> =
            std::collections::HashMap::new();
        let mut first_walk_calls: rustc_hash::FxHashMap<(usize, usize), HoverSnapshot> =
            std::mem::take(&mut self.first_walk_call_snapshots)
                .into_iter()
                .map(|snap| ((snap.start, snap.end), snap))
                .collect();
        for snap in snapshots {
            let snap = first_walk_calls
                .remove(&(snap.start, snap.end))
                .unwrap_or(snap);
            if snap.start >= snap.end {
                continue;
            }
            if let Some(unresolved_members) =
                self.union_member_missing_method_calls_for_snapshot(&snap, &mut union_surface_cache)
            {
                for call in unresolved_members {
                    let key = (
                        call.start,
                        call.end,
                        call.method_name.clone(),
                        call.unresolved_method.clone(),
                    );
                    if seen.insert(key) {
                        calls.push(call);
                    }
                }
                continue;
            }
            let HoverTarget::MethodCall {
                ref receiver_type,
                ref result_type,
                singleton_dispatch,
                ref respond_to_guards,
                ..
            } = snap.target
            else {
                continue;
            };
            if respond_to_guards
                .iter()
                .flatten()
                .any(|name| *name == snap.name)
            {
                continue;
            }
            let mut resolved_receiver = None;
            let unresolved_method = Self::describe_unresolved_ref(result_type).or_else(|| {
                let Type::ReceiverMethodRef(receiver, method) = result_type else {
                    return None;
                };
                if method.as_str() != snap.name {
                    return None;
                }
                let receiver = self.resolve_type_for_snapshot(receiver, &snap, singleton_dispatch);
                let receiver = if Self::contains_nil(&receiver) {
                    Self::remove_nil(&receiver)
                } else {
                    receiver.clone()
                };
                let class = TypeRegistry::type_to_class_name_pub(&receiver)?;
                resolved_receiver = Some(receiver);
                Some(format!("{class}#{method}"))
            });
            let Some(unresolved_method) = unresolved_method else {
                continue;
            };
            if !Self::unresolved_method_matches_snapshot_name(&unresolved_method, &snap.name) {
                continue;
            }
            let method_exists_on_resolved_receiver = resolved_receiver
                .as_ref()
                .and_then(|receiver| {
                    let lookup_receiver = self.method_lookup_receiver_type(receiver);
                    self.type_to_class_name(&lookup_receiver)?;
                    let key = (lookup_receiver.clone(), snap.name.clone());
                    Some(*method_exists_cache.entry(key).or_insert_with(|| {
                        let resolved = self.resolve_method_on_type(&lookup_receiver, &snap.name);
                        let found = !matches!(
                            resolved,
                            Type::ReceiverMethodRef(resolved_receiver, method)
                                if resolved_receiver.as_ref() == &lookup_receiver
                                    && method.as_str() == snap.name
                        );
                        // A class object also answers everything `Class` declares.
                        found
                            || (matches!(lookup_receiver, Type::Singleton(_))
                                && self.class_declares_method("Class", &snap.name))
                            || self.constructor_base_declares_method(&lookup_receiver, &snap.name)
                    }))
                })
                .unwrap_or(false);
            if method_exists_on_resolved_receiver {
                continue;
            }
            if Self::is_known_class_body_dsl_unresolved_call(&snap, &unresolved_method) {
                continue;
            }
            if let Some((owner, _)) = unresolved_method.rsplit_once('#')
                && !self.diagnostic_owner_is_known(owner)
            {
                continue;
            }
            let resolved_result =
                self.resolve_type_for_snapshot(result_type, &snap, singleton_dispatch);
            if !matches!(resolved_result, Type::Untyped | Type::Todo)
                || self.method_call_is_discoverable(result_type, singleton_dispatch)
            {
                continue;
            }
            let resolved_receiver = resolved_receiver.unwrap_or_else(|| {
                self.resolve_type_for_snapshot(receiver_type, &snap, singleton_dispatch)
            });
            if self
                .dsl_plugin_method_return(&resolved_receiver, &snap.name)
                .is_some()
            {
                continue;
            }
            if snap.method_context.is_none()
                && self.dsl_plugin_consumes_class_body_call(&snap.class_context, &snap.name)
            {
                continue;
            }
            if self.module_call_resolvable_via_includers(&unresolved_method, &snap.name) {
                continue;
            }
            // Don't declare a method missing if its surface is unknowable (framework namespace / method_missing / unmodeled external base).
            if let Some((owner, _)) = unresolved_method.rsplit_once('#') {
                let owner = owner.trim_scope_prefix().to_string();
                // A bare `Object`/`Class`/`Module` means self is unknown = Unknown (e.g. receiver degraded by a block DSL).
                if owner == "Object" || owner == "Class" || owner == "Module" {
                    crate::diagnostics::record_gating_suppression(
                        crate::diagnostics::GatingReason::ObjectReceiver,
                    );
                    continue;
                }
                if !self.registry.is_user_defined_class(&owner)
                    && self
                        .external_rbs
                        .is_some_and(|registry| registry.is_known_constant_namespace(&owner))
                {
                    continue;
                }
                let unknown_surface = if let Some(cached) = unknown_surface_cache.get(&owner) {
                    *cached
                } else {
                    let result = self.receiver_defines_method_missing(&owner);
                    unknown_surface_cache.insert(owner.clone(), result);
                    result
                };
                if unknown_surface {
                    continue;
                }
                // Only report missing once the ancestor chain resolves to a real definition (framework bases only have a complete surface after the tapioca DSL RBI merge).
                // Implicit-self calls in a class body (and its DSL blocks) run on the class object.
                let singleton = matches!(resolved_receiver, Type::Singleton(_))
                    || (snap.method_context.is_none() && owner == snap.class_context);
                let cache_key = (owner.clone(), singleton);
                let complete = if let Some(cached) = ancestor_complete_cache.get(&cache_key) {
                    *cached
                } else {
                    self.ensure_class_available_with_ancestors(&owner, 0);
                    let generated = self.lazy_rbi_loader.is_some();
                    let result = if singleton {
                        self.registry
                            .singleton_method_surface_knowledge_complete(&owner, generated)
                    } else {
                        self.registry
                            .method_surface_knowledge_complete(&owner, generated)
                    };
                    ancestor_complete_cache.insert(cache_key, result);
                    result
                };
                if !complete
                    || self
                        .registry
                        .method_may_be_runtime_attribute(&owner, &snap.name)
                {
                    crate::diagnostics::record_gating_suppression(
                        crate::diagnostics::GatingReason::IncompleteAncestors,
                    );
                    continue;
                }
            }
            // `self` may be an instance of any subclass, as in a template method.
            if let Some((owner, _)) = unresolved_method.rsplit_once('#')
                && owner == snap.class_context
                && !matches!(resolved_receiver, Type::Singleton(_))
                && self.any_subclass_defines_method(owner, &snap.name)
            {
                continue;
            }
            let key = (
                snap.start,
                snap.end,
                snap.name.clone(),
                unresolved_method.clone(),
            );
            if !seen.insert(key) {
                continue;
            }
            calls.push(UnresolvedMethodCall {
                start: snap.start,
                end: snap.end,
                method_name: snap.name,
                unresolved_method,
            });
        }
        // A Rails app loads stdlib features at boot, so a core method one of them adds
        // (`to_yaml`) may exist without a require in this file. Rails DSLs detected in other
        // code do not make an app.
        if self.rails_mode
            && let Some(loader) = self.lazy_loader
        {
            calls.retain(|call| {
                let (receiver, singleton) = match call.unresolved_method.rsplit_once('#') {
                    Some((receiver, _)) => (receiver, false),
                    None => match call.unresolved_method.rsplit_once('.') {
                        Some((receiver, _)) => (receiver, true),
                        None => return true,
                    },
                };
                // Every object has what a feature adds to `Object` or `Kernel`.
                let owners = [receiver, "Object", "Kernel"];
                !owners.iter().any(|owner| {
                    loader.is_any_feature_extension(owner, &call.method_name, singleton)
                        || (singleton
                            && *owner != receiver
                            && loader.is_any_feature_extension(owner, &call.method_name, false))
                })
            });
        }
        calls
    }

    pub(super) fn unresolved_constant_refs_for_sites(&mut self) -> Vec<UnresolvedConstant> {
        let sites = std::mem::take(&mut self.unresolved_constant_sites);
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for site in sites {
            if site.start >= site.end {
                continue;
            }
            if Self::is_builtin_special_constant(&site.name) {
                continue;
            }
            if self.diagnostic_owner_is_known(&site.name) {
                continue;
            }
            // Framework / declared-gem namespaces are defined at runtime, so don't report them as undefined.
            if self
                .external_rbs
                .is_some_and(|registry| registry.is_known_constant_namespace(&site.name))
            {
                continue;
            }
            // Only phantom singletons / `untyped` are truly undefined; constants with a concrete value are excluded.
            if self.constant_resolves_to_concrete(&site.name, &site.class_context) {
                continue;
            }
            // Declared with value `untyped` is Unknown. Excludes `Const::Path.method`-shaped misreads via the scope walk.
            if self.constant_is_declared(&site.name, &site.class_context) {
                continue;
            }
            // If the outer scope's ancestor chain is unresolved, a bare constant is Unknown (it might be an inherited constant).
            if !site.name.starts_with("::")
                && !site.name.contains("::")
                && !site.class_context.is_empty()
                && self.lexical_scope_ancestors_incomplete(&site.class_context)
            {
                continue;
            }
            if !seen.insert((site.start, site.end)) {
                continue;
            }
            out.push(UnresolvedConstant {
                start: site.start,
                end: site.end,
                name: site.name,
            });
        }
        out
    }

    fn lexical_scope_ancestors_incomplete(&mut self, class_context: &str) -> bool {
        let mut scope = class_context.trim_scope_prefix().to_string();
        loop {
            if !scope.is_empty() && self.registry.class_data_for(&scope).is_some() {
                self.ensure_class_available_with_ancestors(&scope, 0);
                if !self.registry.ancestor_knowledge_complete(&scope) {
                    return true;
                }
            }
            match scope.rfind_scope_sep() {
                Some(idx) => scope.truncate(idx),
                None => return false,
            }
        }
    }

    fn is_builtin_special_constant(name: &str) -> bool {
        matches!(
            name.trim_scope_prefix(),
            "ARGV"
                | "ARGF"
                | "DATA"
                | "GC"
                | "ENV"
                | "STDIN"
                | "STDOUT"
                | "STDERR"
                | "__ENCODING__"
                | "__FILE__"
                | "__LINE__"
                | "RUBY_VERSION"
                | "RUBY_PLATFORM"
                | "RUBY_ENGINE"
                | "RUBY_RELEASE_DATE"
                | "RUBY_DESCRIPTION"
                | "RUBY_COPYRIGHT"
                | "RUBY_REVISION"
                | "RUBY_ENGINE_VERSION"
                | "RUBY_PATCHLEVEL"
        )
    }

    pub(super) fn constant_resolves_to_concrete(
        &mut self,
        name: &str,
        class_context: &str,
    ) -> bool {
        let bare = name.trim_scope_prefix();
        match self.resolve_constant_type_in_scope(name, class_context) {
            Type::Untyped => false,
            Type::Singleton(n) | Type::Class(n) => n.as_ref() != bare,
            _ => true,
        }
    }

    pub(super) fn constant_is_declared(&mut self, name: &str, class_context: &str) -> bool {
        let bare = name.trim_scope_prefix();
        if bare.is_empty() {
            return false;
        }
        if let Some((prefix, last)) = bare.rsplit_once("::") {
            for owner in Self::scoped_constant_candidates(prefix, class_context) {
                self.ensure_class_available(&owner);
                if self
                    .registry
                    .lookup_constant_through_ancestors(&owner, last)
                    .is_some()
                {
                    return true;
                }
            }
            return false;
        }
        for candidate in Self::scoped_constant_candidates(bare, class_context) {
            if let Some((owner, const_name)) = candidate.rsplit_once("::") {
                self.ensure_class_available(owner);
                if self
                    .registry
                    .lookup_constant_through_ancestors(owner, const_name)
                    .is_some()
                {
                    return true;
                }
            }
        }
        if !class_context.is_empty() {
            self.ensure_class_available(class_context);
            if self
                .registry
                .lookup_constant_through_ancestors(class_context, bare)
                .is_some()
            {
                return true;
            }
        }
        self.ensure_class_available("Object");
        self.registry
            .lookup_constant_through_ancestors("Object", bare)
            .is_some()
    }

    fn merge_diagnostic_type_candidates(left: &Type, right: &Type) -> Type {
        let stable = [left, right]
            .into_iter()
            .filter(|ty| **ty != Type::Bot && !Self::contains_unresolved_ref(ty))
            .cloned()
            .collect::<Vec<_>>();
        if !stable.is_empty() {
            return Type::from_type_vec_preserve_untyped(stable);
        }
        if *left == Type::Bot || *right == Type::Bot {
            return Type::Bot;
        }
        Type::from_type_vec_preserve_untyped(vec![left.clone(), right.clone()])
    }

    fn merge_arg_check_site(existing: &mut ArgCheckSite, incoming: ArgCheckSite) {
        existing.receiver_type = Self::merge_diagnostic_type_candidates(
            &existing.receiver_type,
            &incoming.receiver_type,
        );
        for incoming_arg in &incoming.args {
            if let Some(existing_arg) = existing.args.iter_mut().find(|existing_arg| {
                existing_arg.start == incoming_arg.start
                    && existing_arg.end == incoming_arg.end
                    && existing_arg.keyword == incoming_arg.keyword
                    && existing_arg.positional_index == incoming_arg.positional_index
            }) {
                existing_arg.ty =
                    Self::merge_diagnostic_type_candidates(&existing_arg.ty, &incoming_arg.ty);
            } else {
                existing.args.push(incoming_arg.clone());
            }
        }
        existing.block_return_type = match (
            existing.block_return_type.take(),
            incoming.block_return_type,
        ) {
            (Some(left), Some(right)) => {
                Some(Self::merge_diagnostic_type_candidates(&left, &right))
            }
            (Some(ty), None) | (None, Some(ty)) => Some(ty),
            (None, None) => None,
        };
        if existing.block_shape.is_none() {
            existing.block_shape = incoming.block_shape;
        }
        existing.safe_navigation |= incoming.safe_navigation;
    }

    fn coalesce_arg_check_sites(sites: Vec<ArgCheckSite>) -> Vec<ArgCheckSite> {
        let mut merged = Vec::with_capacity(sites.len());
        let mut indices = HashMap::new();
        for site in sites {
            let key = (
                site.class_context.clone(),
                site.method_context.clone(),
                site.method_name.clone(),
                site.is_singleton,
                site.method_context_singleton_dispatch,
                site.call_start,
                site.call_end,
            );
            if let Some(index) = indices.get(&key).copied() {
                if let Some(existing) = merged.get_mut(index) {
                    Self::merge_arg_check_site(existing, site);
                }
            } else {
                let index = merged.len();
                merged.push(site);
                indices.insert(key, index);
            }
        }
        merged
    }

    pub(super) fn take_coalesced_arg_check_sites(&mut self) -> Vec<ArgCheckSite> {
        Self::coalesce_arg_check_sites(std::mem::take(&mut self.arg_check_sites))
    }

    pub(super) fn argument_type_mismatches_for_sites(&mut self) -> Vec<ArgumentTypeMismatch> {
        let sites = self.take_coalesced_arg_check_sites();
        self.argument_type_mismatches_for_call_sites(&sites)
    }

    pub(super) fn argument_type_mismatches_for_call_sites(
        &mut self,
        sites: &[ArgCheckSite],
    ) -> Vec<ArgumentTypeMismatch> {
        let mut seen: BTreeSet<(usize, usize, Option<String>)> = BTreeSet::new();
        let mut out = Vec::new();
        for site in sites {
            let receiver = self.resolve_type_for_hover_with_context(
                &site.receiver_type,
                &site.class_context,
                site.method_context.as_deref(),
                false,
                site.method_context_singleton_dispatch,
            );
            let lookup_receiver = if Self::contains_nil(&receiver) {
                Self::remove_nil(&receiver)
            } else {
                receiver
            };
            if let Type::Union(parts) = &lookup_receiver {
                // As with missing-method checks, an unknown receiver member keeps the whole call unknown.
                if parts
                    .iter()
                    .any(|member| self.type_to_class_name(member).is_none())
                {
                    continue;
                }
                for member in parts {
                    let member_display = if matches!(
                        member,
                        Type::LiteralInteger(_)
                            | Type::LiteralFloat(_)
                            | Type::LiteralString(_)
                            | Type::LiteralSymbol(_)
                    ) {
                        self.type_to_class_name(member)
                            .unwrap_or_else(|| member.to_string())
                    } else {
                        member.to_string()
                    };
                    self.argument_type_mismatches_for_site_receiver(
                        site,
                        member,
                        Some(&member_display),
                        &mut seen,
                        &mut out,
                    );
                }
            } else {
                self.argument_type_mismatches_for_site_receiver(
                    site,
                    &lookup_receiver,
                    None,
                    &mut seen,
                    &mut out,
                );
            }
        }
        out
    }

    fn argument_type_mismatches_for_site_receiver(
        &mut self,
        site: &ArgCheckSite,
        lookup_receiver: &Type,
        receiver_type: Option<&str>,
        seen: &mut BTreeSet<(usize, usize, Option<String>)>,
        out: &mut Vec<ArgumentTypeMismatch>,
    ) {
        let Some(class_name) = self.type_to_class_name(lookup_receiver) else {
            return;
        };
        self.ensure_external_class(&class_name);
        // `new` passes its arguments to `initialize`, where a bounded class type parameter is checked.
        if site.method_name == "new"
            && let Type::Singleton(class_sym) = lookup_receiver
            && !self
                .registry
                .get_class_type_param_bounds(&class_name)
                .is_empty()
        {
            let mut initialize_site = site.clone();
            initialize_site.method_name = "initialize".to_string();
            initialize_site.is_singleton = false;
            self.argument_type_mismatches_for_site_receiver(
                &initialize_site,
                &Type::Class(*class_sym),
                receiver_type,
                seen,
                out,
            );
            return;
        }
        let prefer_singleton = site.is_singleton || matches!(lookup_receiver, Type::Singleton(_));
        if receiver_type.is_some() {
            let stdlib_classes = self
                .registry
                .lookup_method_sig_for_receiver_with_hint(
                    &class_name,
                    &site.method_name,
                    prefer_singleton,
                )
                .filter(|sig| {
                    sig.rbs_annotated || sig.origin.is_rbs_inline() || sig.origin.is_sig()
                })
                .map(|sig| {
                    let mut classes = BTreeSet::new();
                    for param in &sig.params {
                        Self::collect_diagnostic_type_classes(&param.param_type, &mut classes);
                    }
                    for overload in &sig.overloads {
                        for param in &overload.params {
                            Self::collect_diagnostic_type_classes(&param.param_type, &mut classes);
                        }
                    }
                    for arg in &site.args {
                        Self::collect_diagnostic_type_classes(&arg.ty, &mut classes);
                    }
                    classes
                })
                .unwrap_or_default();
            for class in stdlib_classes {
                if Self::is_core_rbs_class(&class) {
                    self.ensure_stdlib_class(&class);
                }
            }
        }
        let Some(sig) = self.registry.lookup_method_sig_for_receiver_with_hint(
            &class_name,
            &site.method_name,
            prefer_singleton,
        ) else {
            return;
        };
        // Only annotated declarations qualify; `rbs_file_source` alone (call-site inference from an empty RBI def) is not treated as authoritative.
        if !(sig.rbs_annotated || sig.origin.is_rbs_inline() || sig.origin.is_sig()) {
            return;
        }
        // For overloads, report only when every candidate is incompatible; stay silent if even one could match.
        if !sig.overloads.is_empty() {
            self.overloaded_arg_mismatches_for_site(
                site,
                &class_name,
                prefer_singleton,
                &sig,
                receiver_type,
                seen,
                out,
            );
            return;
        }

        let positional: Vec<&Param> = sig
            .params
            .iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        let rest_pos = positional.iter().position(|p| p.kind == ParamKind::Rest);
        // Skip when a required param follows `*rest`, since positional mapping is then ambiguous.
        let positional_ambiguous = matches!(rest_pos, Some(ri) if ri != positional.len() - 1);
        let fixed_count = rest_pos.unwrap_or(positional.len());
        let rest_param = rest_pos.map(|ri| positional[ri]);
        let kwrest = sig.params.iter().find(|p| p.kind == ParamKind::DoubleRest);

        // Judge duck alias / interface params structurally against raw RBS, since collapsing them to nominal would cause false positives.
        let rbs_method_type: Option<rbs_ir::MethodType> = {
            let types = self.registry.lookup_rbs_method_types_with_hint(
                &class_name,
                &site.method_name,
                prefer_singleton,
            );
            (types.len() == 1).then(|| types[0].clone())
        };
        let rbs_function_type = rbs_method_type
            .as_ref()
            .map(|method_type| &method_type.function_type);
        // A parameter typed by a bounded type variable accepts only arguments within the bound.
        let class_bounds = self
            .registry
            .get_class_type_param_bounds(&class_name)
            .to_vec();
        let declared_bound = |rbs_ty: Option<&rbs_ir::RbsType>| -> Option<rbs_ir::RbsType> {
            let rbs_ir::RbsType::Variable(name) = rbs_ty? else {
                return None;
            };
            rbs_method_type
                .as_ref()
                .and_then(|method_type| {
                    method_type
                        .type_param_bounds
                        .iter()
                        .find(|(param, _)| param == name)
                        .map(|(_, bound)| bound.clone())
                })
                .or_else(|| {
                    class_bounds
                        .iter()
                        .find(|(param, _)| param == name.as_str())
                        .map(|(_, bound)| bound.clone())
                })
        };

        let mut pos_i = 0usize;
        for arg in &site.args {
            // Structural slots are evaluated against raw RBS via `rbs_param_compat` (an already-collapsed nominal type would miss them).
            let mut structural_rbs: Option<&rbs_ir::RbsType> = None;
            let bound_rbs: Option<rbs_ir::RbsType>;
            let param = match &arg.keyword {
                None => {
                    let idx = arg.positional_index.unwrap_or(pos_i);
                    pos_i = pos_i.max(idx.saturating_add(1));
                    if positional_ambiguous {
                        continue;
                    }
                    let rbs_ty =
                        rbs_function_type.and_then(|ft| Self::rbs_positional_param_type(ft, idx));
                    bound_rbs = declared_bound(rbs_ty);
                    if rbs_ty.is_some_and(Self::rbs_type_is_structural_liberal) {
                        structural_rbs = rbs_ty;
                    }
                    if idx < fixed_count {
                        positional[idx]
                    } else if let Some(rest) = rest_param {
                        rest
                    } else {
                        // Arity overflow — not a type error.
                        continue;
                    }
                }
                Some(name) => {
                    let rbs_ty =
                        rbs_function_type.and_then(|ft| Self::rbs_keyword_param_type(ft, name));
                    bound_rbs = declared_bound(rbs_ty);
                    if rbs_ty.is_some_and(Self::rbs_type_is_structural_liberal) {
                        structural_rbs = rbs_ty;
                    }
                    if let Some(p) = sig.params.iter().find(|p| {
                        matches!(
                            p.kind,
                            ParamKind::KeywordRequired | ParamKind::KeywordOptional
                        ) && p.name == *name
                    }) {
                        p
                    } else if let Some(kr) = kwrest {
                        kr
                    } else {
                        continue;
                    }
                }
            };

            // A nominal bound compares like a declared class; an interface or alias bound structurally.
            let bound_type = bound_rbs.as_ref().and_then(|bound| {
                if Self::rbs_type_is_structural_liberal(bound) {
                    structural_rbs = Some(bound);
                    None
                } else {
                    Some(crate::rbs::import::convert_imported_rbs_type(
                        bound,
                        self.registry.type_aliases(),
                        Some(&class_name),
                    ))
                }
            });
            // A param whose type is only a literal/`nil` derived from its default value is not treated as a constraint (avoids false positives).
            if structural_rbs.is_none()
                && bound_type.is_none()
                && matches!(
                    param.param_type,
                    Type::Nil
                        | Type::LiteralSymbol(_)
                        | Type::LiteralString(_)
                        | Type::LiteralInteger(_)
                        | Type::LiteralFloat(_)
                )
            {
                continue;
            }
            let actual = self.resolve_type_for_hover_with_context(
                &arg.ty,
                &site.class_context,
                site.method_context.as_deref(),
                false,
                site.method_context_singleton_dispatch,
            );
            if let Some(bound) = &bound_type {
                let mut classes = BTreeSet::new();
                Self::collect_diagnostic_type_classes(bound, &mut classes);
                Self::collect_diagnostic_type_classes(&actual, &mut classes);
                for class in classes {
                    if Self::is_core_rbs_class(&class) {
                        self.ensure_stdlib_class(&class);
                    }
                }
            }
            let compat = match (structural_rbs, &bound_type) {
                (Some(rbs_ty), _) => self.rbs_param_compat(&actual, rbs_ty),
                (None, Some(bound)) => self.arg_compat(&actual, bound),
                (None, None) => self.arg_compat(&actual, &param.param_type),
            };
            if compat != ArgCompat::No {
                continue;
            }
            let receiver_key = receiver_type.map(str::to_string);
            if arg.start >= arg.end || !seen.insert((arg.start, arg.end, receiver_key.clone())) {
                continue;
            }
            let expected = match (structural_rbs, &bound_type) {
                (Some(rbs_ty), _) => Self::rbs_param_type_display(rbs_ty),
                (None, Some(bound)) => bound.to_string(),
                (None, None) => param.param_type.to_string(),
            };
            out.push(ArgumentTypeMismatch {
                start: arg.start,
                end: arg.end,
                method_name: site.method_name.clone(),
                param_name: param.name.clone(),
                expected,
                actual: actual.to_string(),
                receiver_type: receiver_key,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn overloaded_arg_mismatches_for_site(
        &mut self,
        site: &ArgCheckSite,
        class_name: &str,
        prefer_singleton: bool,
        sig: &MethodSig,
        receiver_type: Option<&str>,
        seen: &mut BTreeSet<(usize, usize, Option<String>)>,
        out: &mut Vec<ArgumentTypeMismatch>,
    ) {
        // Resolve actual argument types just once, since they're reused across all overloads.
        let actuals: Vec<Type> = site
            .args
            .iter()
            .map(|arg| {
                self.resolve_type_for_hover_with_context(
                    &arg.ty,
                    &site.class_context,
                    site.method_context.as_deref(),
                    false,
                    site.method_context_singleton_dispatch,
                )
            })
            .collect();
        // Raw RBS only aligns by index when its element count matches `[base]+overloads` (Sorbet sig overloads aren't aligned).
        let rbs_types = self
            .registry
            .lookup_rbs_method_types_with_hint(class_name, &site.method_name, prefer_singleton)
            .to_vec();
        let candidate_count = 1 + sig.overloads.len();
        let aligned = rbs_types.len() == candidate_count;

        let mut any_arity_ok = false;
        let mut any_could_match = false;
        let mut best: Option<Vec<ArgumentTypeMismatch>> = None;
        let candidates = std::iter::once(sig.params.as_slice())
            .chain(sig.overloads.iter().map(|o| o.params.as_slice()));
        for (ci, params) in candidates.enumerate() {
            let rbs_ft = if aligned {
                Some(&rbs_types[ci].function_type)
            } else {
                None
            };
            let Some(findings) =
                self.overload_candidate_arg_findings(site, &actuals, params, rbs_ft)
            else {
                continue;
            };
            any_arity_ok = true;
            if findings.is_empty() {
                any_could_match = true;
                break;
            }
            match &best {
                Some(b) if b.len() <= findings.len() => {}
                _ => best = Some(findings),
            }
        }

        // Leave arity mismatches to experimental; stay silent if even one candidate could match.
        if !any_arity_ok || any_could_match {
            return;
        }
        if let Some(findings) = best {
            let receiver_key = receiver_type.map(str::to_string);
            for mut finding in findings {
                if finding.start >= finding.end
                    || !seen.insert((finding.start, finding.end, receiver_key.clone()))
                {
                    continue;
                }
                finding.receiver_type = receiver_key.clone();
                out.push(finding);
            }
        }
    }

    fn overload_candidate_arg_findings(
        &mut self,
        site: &ArgCheckSite,
        actuals: &[Type],
        params: &[Param],
        rbs_ft: Option<&rbs_ir::FunctionType>,
    ) -> Option<Vec<ArgumentTypeMismatch>> {
        let positional: Vec<&Param> = params
            .iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        let rest_pos = positional.iter().position(|p| p.kind == ParamKind::Rest);
        let positional_ambiguous = matches!(rest_pos, Some(ri) if ri != positional.len() - 1);
        let fixed_count = rest_pos.unwrap_or(positional.len());
        let rest_param = rest_pos.map(|ri| positional[ri]);
        let kwrest = params.iter().find(|p| p.kind == ParamKind::DoubleRest);
        let has_rest = rest_pos.is_some();
        let required = positional
            .iter()
            .filter(|p| p.kind == ParamKind::Required)
            .count();
        let max_positional = positional
            .iter()
            .filter(|p| p.kind != ParamKind::Rest)
            .count();
        let method_has_keywords = params.iter().any(|p| {
            matches!(
                p.kind,
                ParamKind::KeywordRequired | ParamKind::KeywordOptional | ParamKind::DoubleRest
            )
        });

        // Withhold the arity judgment when keyword-vs-trailing-Hash is ambiguous (same criterion as experimental).
        let positional_unambiguous = site.keyword_names.is_empty() || method_has_keywords;
        if positional_unambiguous && !site.has_pos_splat {
            let n = site.positional_count;
            if n < required || (!has_rest && n > max_positional) {
                return None;
            }
        }
        if positional_unambiguous && !site.has_kwsplat {
            let missing_required_kw = params.iter().any(|p| {
                p.kind == ParamKind::KeywordRequired
                    && !site.keyword_names.iter().any(|k| k == &p.name)
            });
            if missing_required_kw {
                return None;
            }
            if kwrest.is_none() {
                let has_unaccepted_kw = site.keyword_names.iter().any(|k| {
                    !params.iter().any(|p| {
                        matches!(
                            p.kind,
                            ParamKind::KeywordRequired | ParamKind::KeywordOptional
                        ) && &p.name == k
                    })
                });
                if has_unaccepted_kw {
                    return None;
                }
            }
        }

        let mut findings = Vec::new();
        let mut pos_i = 0usize;
        for (ai, arg) in site.args.iter().enumerate() {
            let mut structural_rbs: Option<&rbs_ir::RbsType> = None;
            let param = match &arg.keyword {
                None => {
                    let idx = arg.positional_index.unwrap_or(pos_i);
                    pos_i = pos_i.max(idx.saturating_add(1));
                    if positional_ambiguous {
                        continue;
                    }
                    let rbs_ty = rbs_ft.and_then(|ft| Self::rbs_positional_param_type(ft, idx));
                    if rbs_ty.is_some_and(Self::rbs_type_is_structural_liberal) {
                        structural_rbs = rbs_ty;
                    }
                    if idx < fixed_count {
                        positional[idx]
                    } else if let Some(rest) = rest_param {
                        rest
                    } else {
                        // Arity overflow — not a type error.
                        continue;
                    }
                }
                Some(name) => {
                    let rbs_ty = rbs_ft.and_then(|ft| Self::rbs_keyword_param_type(ft, name));
                    if rbs_ty.is_some_and(Self::rbs_type_is_structural_liberal) {
                        structural_rbs = rbs_ty;
                    }
                    if let Some(p) = params.iter().find(|p| {
                        matches!(
                            p.kind,
                            ParamKind::KeywordRequired | ParamKind::KeywordOptional
                        ) && p.name == *name
                    }) {
                        p
                    } else if let Some(kr) = kwrest {
                        kr
                    } else {
                        // Unknown keyword — not a type error here.
                        continue;
                    }
                }
            };

            // The overload path only handles scalar nominal params — containers / duck aliases clash with approximate inference and cause false positives.
            if structural_rbs.is_some() || !Self::is_scalar_nominal_constraint(&param.param_type) {
                continue;
            }
            let actual = &actuals[ai];
            if self.arg_compat(actual, &param.param_type) != ArgCompat::No {
                continue;
            }
            if arg.start >= arg.end {
                continue;
            }
            findings.push(ArgumentTypeMismatch {
                start: arg.start,
                end: arg.end,
                method_name: site.method_name.clone(),
                param_name: param.name.clone(),
                expected: param.param_type.to_string(),
                actual: actual.to_string(),
                receiver_type: None,
            });
        }
        Some(findings)
    }

    fn is_scalar_nominal_constraint(ty: &Type) -> bool {
        match ty {
            Type::Integer
            | Type::Float
            | Type::String
            | Type::Symbol
            | Type::Bool
            | Type::True
            | Type::False
            | Type::Class(_) => true,
            Type::Union(members) => members
                .iter()
                .all(|m| matches!(m, Type::Nil) || Self::is_scalar_nominal_constraint(m)),
            _ => false,
        }
    }

    fn collect_diagnostic_type_classes(ty: &Type, out: &mut BTreeSet<String>) {
        if let Some(class_name) = TypeRegistry::type_to_class_name_pub(ty) {
            out.insert(class_name);
        }
        match ty {
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                for part in parts {
                    Self::collect_diagnostic_type_classes(part, out);
                }
            }
            Type::Array(Some(element)) => Self::collect_diagnostic_type_classes(element, out),
            Type::Hash(key, value) => {
                if let Some(key) = key {
                    Self::collect_diagnostic_type_classes(key, out);
                }
                if let Some(value) = value {
                    Self::collect_diagnostic_type_classes(value, out);
                }
            }
            Type::Record(fields) => {
                for field in fields {
                    Self::collect_diagnostic_type_classes(&field.value, out);
                }
            }
            Type::Generic { args, .. } => {
                for arg in args.iter() {
                    Self::collect_diagnostic_type_classes(arg, out);
                }
            }
            Type::Proc(proc_type) => {
                Self::collect_diagnostic_type_classes(&proc_type.return_type, out)
            }
            _ => {}
        }
    }

    pub(super) fn experimental_checks_for_sites(&mut self) -> Vec<ExperimentalDiagnostic> {
        let mut out = Vec::new();
        self.arity_mismatches_for_sites(&mut out);
        out
    }

    pub(super) fn static_site_diagnostics_for_sites(
        &mut self,
        call_sites: &[ArgCheckSite],
    ) -> Vec<StaticSiteDiagnostic> {
        let mut record_key_candidates = std::collections::BTreeMap::new();
        for site in &self.missing_record_key_sites {
            record_key_candidates
                .entry((site.start, site.end, site.record_key.clone()))
                .or_insert_with(Vec::new)
                .push(site);
        }
        let mut out: Vec<StaticSiteDiagnostic> = record_key_candidates
            .into_iter()
            .filter_map(|((start, end, key), candidates)| {
                candidates
                    .iter()
                    .all(|site| {
                        site.receiver_type
                            .as_ref()
                            .is_some_and(|ty| Self::record_type_definitely_lacks_key(ty, &key))
                    })
                    .then(|| StaticSiteDiagnostic {
                        start,
                        end,
                        code: "missing_record_key",
                        severity: "warning",
                        message: format!("Record has no key {}", candidates[0].key),
                        method_name: "[]".to_string(),
                    })
            })
            .collect();
        self.source_constructor_arity_mismatches_for_sites(call_sites, &mut out);
        self.union_member_arity_mismatches_for_sites(call_sites, &mut out);
        out.sort_by(|left, right| {
            (left.start, left.end, left.code, &left.message).cmp(&(
                right.start,
                right.end,
                right.code,
                &right.message,
            ))
        });
        out.dedup_by(|left, right| {
            left.start == right.start
                && left.end == right.end
                && left.code == right.code
                && left.message == right.message
        });
        out
    }

    fn record_type_definitely_lacks_key(ty: &Type, key: &RecordKey) -> bool {
        match ty {
            Type::Record(fields) => {
                !fields.is_empty() && fields.iter().all(|field| field.key != *key)
            }
            Type::Union(types) => {
                !types.is_empty()
                    && types
                        .iter()
                        .all(|member| Self::record_type_definitely_lacks_key(member, key))
            }
            _ => false,
        }
    }

    fn source_constructor_arity_mismatches_for_sites(
        &mut self,
        sites: &[ArgCheckSite],
        out: &mut Vec<StaticSiteDiagnostic>,
    ) {
        let mut seen: BTreeSet<(usize, usize, String)> = BTreeSet::new();
        for site in sites {
            if site.method_name != "new" || site.has_pos_splat {
                continue;
            }
            let receiver = self.resolve_type_for_hover_with_context(
                &site.receiver_type,
                &site.class_context,
                site.method_context.as_deref(),
                false,
                site.method_context_singleton_dispatch,
            );
            let Type::Singleton(class_name) = receiver else {
                continue;
            };
            self.ensure_class_available_with_ancestors(&class_name, 0);
            self.ensure_class_available_with_ancestors("Class", 0);
            let struct_constructor_allows_missing_members = self
                .registry
                .class_data_for(&class_name)
                .is_some_and(|data| data.cold().struct_constructor_allows_missing_members);
            let data_constructor = self
                .registry
                .class_data_for(&class_name)
                .and_then(|data| data.cold().data_constructor.clone());
            if self
                .registry
                .resolve_method_call_owners(&class_name, "new", true)
                .first()
                != Some(&("Class".to_string(), false))
            {
                continue;
            }
            if let Some(data_constructor) = data_constructor {
                let members = match data_constructor {
                    crate::registry::DataConstructor::Known(members) => members,
                    crate::registry::DataConstructor::Unknown => continue,
                };
                let given = site.positional_count;
                let mut messages = Vec::new();
                if given > members.len() {
                    messages.push(format!(
                        "wrong number of arguments (given {given}, expected {})",
                        members.len()
                    ));
                } else if site.keyword_names.is_empty() && !site.has_kwsplat {
                    if given < members.len() {
                        messages.push(format!(
                            "wrong number of arguments (given {given}, expected {})",
                            members.len()
                        ));
                    }
                } else if given == 0 {
                    let missing: Vec<String> = members
                        .iter()
                        .filter(|member| !site.keyword_names.iter().any(|name| name == *member))
                        .cloned()
                        .collect();
                    if !site.has_kwsplat && !missing.is_empty() {
                        let plural = if missing.len() > 1 { "s" } else { "" };
                        let names = missing
                            .iter()
                            .map(|name| format!(":{name}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        messages.push(format!("missing keyword{plural}: {names}"));
                    }
                    let unknown: Vec<String> = site
                        .keyword_names
                        .iter()
                        .filter(|name| !members.contains(name))
                        .map(|name| format!(":{name}"))
                        .collect();
                    if !unknown.is_empty() {
                        let plural = if unknown.len() > 1 { "s" } else { "" };
                        messages.push(format!("unknown keyword{plural}: {}", unknown.join(", ")));
                    }
                }

                if site.call_start < site.call_end && !messages.is_empty() {
                    let message = messages.join("; ");
                    if seen.insert((site.call_start, site.call_end, message.clone())) {
                        out.push(StaticSiteDiagnostic {
                            start: site.call_start,
                            end: site.call_end,
                            code: "arity_mismatch",
                            severity: "error",
                            message,
                            method_name: "new".to_string(),
                        });
                    }
                }
                continue;
            }

            let Some(initialize) = self.registry.lookup_method_sig_for_receiver_with_hint(
                &class_name,
                "initialize",
                false,
            ) else {
                continue;
            };
            if initialize.loc.is_none()
                || initialize.origin.is_rbs_file_source()
                || initialize.origin.is_synthetic_dsl()
                || !initialize.overloads.is_empty()
            {
                continue;
            }

            let positional: Vec<&Param> = initialize
                .params
                .iter()
                .filter(|param| {
                    matches!(
                        param.kind,
                        ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                    )
                })
                .collect();
            let has_rest = positional.iter().any(|param| param.kind == ParamKind::Rest);
            let required = if struct_constructor_allows_missing_members {
                0
            } else {
                positional
                    .iter()
                    .filter(|param| param.kind == ParamKind::Required)
                    .count()
            };
            let max_positional = positional
                .iter()
                .filter(|param| param.kind != ParamKind::Rest)
                .count();
            let method_has_keywords = initialize.params.iter().any(|param| {
                matches!(
                    param.kind,
                    ParamKind::KeywordRequired | ParamKind::KeywordOptional | ParamKind::DoubleRest
                )
            });

            let mut messages = Vec::new();
            if site.keyword_names.is_empty() || method_has_keywords {
                let given = site.positional_count;
                if given < required || (!has_rest && given > max_positional) {
                    let expected = if has_rest {
                        format!("{required}+")
                    } else if required == max_positional {
                        required.to_string()
                    } else {
                        format!("{required}..{max_positional}")
                    };
                    messages.push(format!(
                        "wrong number of arguments (given {given}, expected {expected})"
                    ));
                }
            }
            if !site.has_kwsplat && !struct_constructor_allows_missing_members {
                let missing: Vec<String> = initialize
                    .params
                    .iter()
                    .filter(|param| param.kind == ParamKind::KeywordRequired)
                    .filter(|param| !site.keyword_names.iter().any(|name| name == &param.name))
                    .map(|param| param.name.clone())
                    .collect();
                if !missing.is_empty() {
                    let plural = if missing.len() > 1 { "s" } else { "" };
                    let names = missing
                        .iter()
                        .map(|name| format!(":{name}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    messages.push(format!("missing keyword{plural}: {names}"));
                }
            }

            if site.call_start >= site.call_end || messages.is_empty() {
                continue;
            }
            let message = messages.join("; ");
            if !seen.insert((site.call_start, site.call_end, message.clone())) {
                continue;
            }
            out.push(StaticSiteDiagnostic {
                start: site.call_start,
                end: site.call_end,
                code: "arity_mismatch",
                severity: "error",
                message,
                method_name: "new".to_string(),
            });
        }
    }

    fn union_member_missing_method_calls_for_snapshot(
        &mut self,
        snap: &HoverSnapshot,
        surface_cache: &mut HashMap<(String, bool), bool>,
    ) -> Option<Vec<UnresolvedMethodCall>> {
        let HoverTarget::MethodCall {
            receiver_type,
            safe_navigation,
            singleton_dispatch,
            respond_to_guards,
            ..
        } = &snap.target
        else {
            return None;
        };
        if matches!(snap.name.as_str(), "try" | "try!") && self.rails_feature_enabled() {
            return None;
        }
        if Self::is_universal_object_method_for_diagnostics(&snap.name)
            || !Self::receiver_may_resolve_to_union(receiver_type)
        {
            return None;
        }
        let receiver = self.resolve_type_for_snapshot(receiver_type, snap, *singleton_dispatch);
        let receiver = self.narrow_receiver_by_respond_to_guards(receiver, respond_to_guards);
        let Type::Union(parts) = &receiver else {
            return None;
        };
        // A partially unknown receiver keeps the existing Unknown behavior.
        for member in parts {
            if *safe_navigation && matches!(member, Type::Nil) {
                continue;
            }
            self.type_to_class_name(member)?;
        }

        let mut calls = Vec::new();
        for member in parts {
            if *safe_navigation && matches!(member, Type::Nil) {
                continue;
            }
            let class = self.type_to_class_name(member)?;
            let resolved = self.resolve_method_on_type(member, &snap.name);
            let member_lacks_method = matches!(
                &resolved,
                Type::ReceiverMethodRef(receiver, method)
                    if receiver.as_ref() == member && method.as_str() == snap.name
            );
            if !member_lacks_method {
                continue;
            }
            let prefer_singleton = matches!(member, Type::Singleton(_));
            let method_is_registered = self
                .registry
                .lookup_method_return_type_with_hint(&class, &snap.name, prefer_singleton)
                .is_some()
                || (self.rails_feature_enabled()
                    && !prefer_singleton
                    && class == "String"
                    && crate::rails::RAILS_STRING_RETURNING_METHODS.contains(&snap.name.as_str()))
                || self.external_rbs.is_some_and(|registry| {
                    registry
                        .lookup_method_return_type_via_including_classes(&class, &snap.name)
                        .is_some()
                })
                || self.constructor_base_declares_method(member, &snap.name);
            if method_is_registered {
                continue;
            }
            let unresolved_method = format!("{class}#{}", snap.name);
            if Self::is_known_class_body_dsl_unresolved_call(snap, &unresolved_method)
                || self.module_call_resolvable_via_includers(&unresolved_method, &snap.name)
                || self.dsl_plugin_method_return(member, &snap.name).is_some()
                || !self.member_surface_provably_complete_cached(
                    &class,
                    prefer_singleton,
                    surface_cache,
                )
                || self
                    .registry
                    .method_may_be_runtime_attribute(&class, &snap.name)
                || (!prefer_singleton
                    && class == snap.class_context
                    && self.any_subclass_defines_method(&class, &snap.name))
            {
                continue;
            }
            calls.push(UnresolvedMethodCall {
                start: snap.start,
                end: snap.end,
                method_name: snap.name.clone(),
                unresolved_method,
            });
        }
        (!calls.is_empty()).then_some(calls)
    }

    fn narrow_receiver_by_respond_to_guards(
        &mut self,
        mut receiver: Type,
        guards: &[Vec<String>],
    ) -> Type {
        for methods in guards {
            if let Some(narrowed) = self.narrow_type_by_respond_to_methods(&receiver, methods) {
                receiver = narrowed;
            }
        }
        receiver
    }

    pub(super) fn member_surface_provably_complete(
        &mut self,
        class: &str,
        singleton: bool,
    ) -> bool {
        let owner = class.trim_scope_prefix();
        // These broad built-in types can stand in for dynamically extended receivers.
        if matches!(owner, "Object" | "Class" | "Module") {
            return false;
        }
        // There's no way to know the surface of something from an undefined class (e.g. a phantom singleton).
        if !self.diagnostic_owner_is_known(owner) {
            return false;
        }
        // Framework / gem namespaces (which Tyda has no type info for) are unknowable.
        if !self.registry.is_user_defined_class(owner)
            && self
                .external_rbs
                .is_some_and(|registry| registry.is_known_constant_namespace(owner))
        {
            return false;
        }
        // A receiver with method_missing responds to any message.
        if self.receiver_defines_method_missing(owner) {
            return false;
        }
        // The surface is only considered complete once the ancestor chain resolves to a real definition after lazy loading.
        self.ensure_class_available_with_ancestors(owner, 0);
        let generated = self.lazy_rbi_loader.is_some();
        if singleton {
            self.registry
                .singleton_method_surface_knowledge_complete(owner, generated)
        } else {
            self.registry
                .method_surface_knowledge_complete(owner, generated)
        }
    }

    fn member_surface_provably_complete_cached(
        &mut self,
        class: &str,
        singleton: bool,
        cache: &mut HashMap<(String, bool), bool>,
    ) -> bool {
        let key = (class.to_string(), singleton);
        if let Some(complete) = cache.get(&key) {
            return *complete;
        }
        let complete = self.member_surface_provably_complete(class, singleton);
        cache.insert(key, complete);
        complete
    }

    fn arity_mismatches_for_sites(&mut self, out: &mut Vec<ExperimentalDiagnostic>) {
        let sites = self.arg_check_sites.clone();
        let mut seen: BTreeSet<(usize, usize, String)> = BTreeSet::new();
        for site in sites {
            if site.has_pos_splat {
                continue;
            }
            let receiver = self.resolve_type_for_hover_with_context(
                &site.receiver_type,
                &site.class_context,
                site.method_context.as_deref(),
                false,
                site.method_context_singleton_dispatch,
            );
            let lookup_receiver = if Self::contains_nil(&receiver) {
                Self::remove_nil(&receiver)
            } else {
                receiver
            };
            if matches!(lookup_receiver, Type::Union(_)) {
                continue;
            }
            for message in self.arity_mismatch_messages_for_receiver(&site, &lookup_receiver, false)
            {
                if site.call_start >= site.call_end
                    || !seen.insert((site.call_start, site.call_end, message.clone()))
                {
                    continue;
                }
                out.push(ExperimentalDiagnostic {
                    start: site.call_start,
                    end: site.call_end,
                    code: "arity_mismatch",
                    severity: "warning",
                    message,
                    method_name: site.method_name.clone(),
                });
            }
        }
    }

    fn union_member_arity_mismatches_for_sites(
        &mut self,
        sites: &[ArgCheckSite],
        out: &mut Vec<StaticSiteDiagnostic>,
    ) {
        let mut seen: BTreeSet<(usize, usize, String, String)> = BTreeSet::new();
        for site in sites {
            if site.has_pos_splat
                || site.method_name == "new"
                || !Self::receiver_may_resolve_to_union(&site.receiver_type)
            {
                continue;
            }
            let receiver = self.resolve_type_for_hover_with_context(
                &site.receiver_type,
                &site.class_context,
                site.method_context.as_deref(),
                false,
                site.method_context_singleton_dispatch,
            );
            let lookup_receiver = if Self::contains_nil(&receiver) {
                Self::remove_nil(&receiver)
            } else {
                receiver
            };
            let Type::Union(parts) = &lookup_receiver else {
                continue;
            };
            if parts
                .iter()
                .any(|member| self.type_to_class_name(member).is_none())
            {
                continue;
            }
            for member in parts {
                if site.safe_navigation && matches!(member, Type::Nil) {
                    continue;
                }
                let member_display = member.to_string();
                for message in self.arity_mismatch_messages_for_receiver(site, member, true) {
                    let message = format!("For union member `{member_display}`: {message}");
                    if site.call_start >= site.call_end
                        || !seen.insert((
                            site.call_start,
                            site.call_end,
                            member_display.clone(),
                            message.clone(),
                        ))
                    {
                        continue;
                    }
                    out.push(StaticSiteDiagnostic {
                        start: site.call_start,
                        end: site.call_end,
                        code: "arity_mismatch",
                        severity: "error",
                        message,
                        method_name: site.method_name.clone(),
                    });
                }
            }
        }
    }

    fn arity_mismatch_messages_for_receiver(
        &mut self,
        site: &ArgCheckSite,
        receiver: &Type,
        require_explicit_signature: bool,
    ) -> Vec<String> {
        let Some(class_name) = self.type_to_class_name(receiver) else {
            return Vec::new();
        };
        self.ensure_external_class(&class_name);
        let prefer_singleton = site.is_singleton || matches!(receiver, Type::Singleton(_));
        let Some(sig) = self.registry.lookup_method_sig_for_receiver_with_hint(
            &class_name,
            &site.method_name,
            prefer_singleton,
        ) else {
            return Vec::new();
        };
        // Inferred or incomplete signatures cannot prove a union member's call arity.
        if require_explicit_signature {
            if !(sig.rbs_annotated || sig.origin.is_rbs_inline() || sig.origin.is_sig()) {
                return Vec::new();
            }
        } else if !(sig.rbs_annotated
            || sig.origin.is_rbs_inline()
            || sig.origin.is_sig()
            || sig.origin.is_rbs_file_source())
        {
            return Vec::new();
        }
        // Skip overloads since the resolution target isn't unique (same policy as type checking).
        if !sig.overloads.is_empty() {
            return Vec::new();
        }

        let positional: Vec<&Param> = sig
            .params
            .iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        let has_rest = positional.iter().any(|p| p.kind == ParamKind::Rest);
        let required = positional
            .iter()
            .filter(|p| p.kind == ParamKind::Required)
            .count();
        let max_positional = positional
            .iter()
            .filter(|p| p.kind != ParamKind::Rest)
            .count();
        let method_has_keywords = sig.params.iter().any(|p| {
            matches!(
                p.kind,
                ParamKind::KeywordRequired | ParamKind::KeywordOptional | ParamKind::DoubleRest
            )
        });

        let mut messages = Vec::new();
        // Keywords without a keyword signature can be a positional Hash.
        let positional_unambiguous = site.keyword_names.is_empty() || method_has_keywords;
        if positional_unambiguous {
            let given = site.positional_count;
            if given < required || (!has_rest && given > max_positional) {
                let expected = if has_rest {
                    format!("{required}+")
                } else if required == max_positional {
                    required.to_string()
                } else {
                    format!("{required}..{max_positional}")
                };
                messages.push(format!(
                    "wrong number of arguments (given {given}, expected {expected})"
                ));
            }
        }

        if !site.has_kwsplat {
            let missing: Vec<String> = sig
                .params
                .iter()
                .filter(|p| p.kind == ParamKind::KeywordRequired)
                .filter(|p| !site.keyword_names.iter().any(|name| name == &p.name))
                .map(|p| p.name.clone())
                .collect();
            if !missing.is_empty() {
                let plural = if missing.len() > 1 { "s" } else { "" };
                let names = missing
                    .iter()
                    .map(|name| format!(":{name}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                messages.push(format!("missing keyword{plural}: {names}"));
            }
        }
        messages
    }

    pub(super) fn method_return_type_mismatches_for_sites(
        &mut self,
    ) -> Vec<MethodReturnTypeMismatch> {
        let sites = std::mem::take(&mut self.method_return_sites);
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();

        for site in sites {
            // A method of the class's own overriding a universal root is not bound by that root's
            // signature: `def test` is unrelated to `Kernel#test`.
            let overrides_universal_root = self.external_rbs.is_some_and(|registry| {
                registry
                    .first_method_call_owner_cached(
                        &site.class_name,
                        &site.method_name,
                        site.is_singleton,
                    )
                    .is_some_and(|(owner, _)| TypeRegistry::is_universal_ancestor_root(&owner))
            });
            let signature = self
                .external_rbs
                .filter(|_| !overrides_universal_root)
                .and_then(|registry| {
                    registry.lookup_method_sig_with_hint(
                        &site.class_name,
                        &site.method_name,
                        site.is_singleton,
                    )
                })
                .filter(|sig| sig.is_external_rbs_source())
                .or_else(|| {
                    self.ensure_external_class(&site.class_name);
                    self.ensure_stdlib_class(&site.class_name);
                    self.registry
                        .lookup_method_sig_exact(
                            &site.class_name,
                            &site.method_name,
                            site.is_singleton,
                        )
                        .filter(|sig| {
                            sig.has_explicit_signature() && !sig.origin.is_synthetic_dsl()
                        })
                });

            let declared = site.declared.clone().or_else(|| {
                signature.as_ref().map(|sig| {
                    let mut returns = Vec::with_capacity(sig.overloads.len() + 1);
                    returns.push(sig.return_type.clone());
                    returns.extend(
                        sig.overloads
                            .iter()
                            .map(|overload| overload.return_type.clone()),
                    );
                    returns
                })
            });
            let Some(declared) = declared.filter(|types| !types.is_empty()) else {
                continue;
            };
            if declared.iter().any(Self::type_is_unconstrained_for_check) {
                continue;
            }

            let receiver = if site.is_singleton {
                Type::Singleton(Sym::new(&site.class_name))
            } else {
                Type::Class(Sym::new(&site.class_name))
            };
            let declared: Vec<Type> = declared
                .into_iter()
                .map(|ty| ty.replace_self_type(&receiver))
                .collect();
            let declared_union = Type::from_type_vec(declared);
            let actual = signature
                .as_ref()
                .map(|sig| Self::substitute_method_return_params(&site.actual, sig))
                .unwrap_or_else(|| site.actual.clone());
            let actual = actual.replace_self_type(&receiver);
            let actual = self.resolve_type_for_hover_with_context(
                &actual,
                &site.class_name,
                Some(&site.method_name),
                false,
                Some(site.is_singleton),
            );

            if Self::type_is_unconstrained_for_check(&actual)
                || self.return_type_compat(&actual, &declared_union) != ArgCompat::No
            {
                continue;
            }

            let expected = declared_union.to_string();
            let actual = actual.to_string();
            if !seen.insert((site.start, site.end, expected.clone(), actual.clone())) {
                continue;
            }
            out.push(MethodReturnTypeMismatch {
                start: site.start,
                end: site.end,
                method_name: site.method_name,
                expected,
                actual,
            });
        }

        out
    }

    fn substitute_method_return_params(actual: &Type, sig: &MethodSig) -> Type {
        let positional: Vec<Type> = sig
            .params
            .iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .map(|param| param.param_type.clone())
            .collect();
        let keywords: HashMap<String, Type> = sig
            .params
            .iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::KeywordRequired | ParamKind::KeywordOptional
                )
            })
            .map(|param| (param.name.clone(), param.param_type.clone()))
            .collect();
        Self::substitute_param_refs_with_keywords(actual, &positional, &keywords)
    }

    fn return_type_compat(&mut self, actual: &Type, declared: &Type) -> ArgCompat {
        if matches!(actual, Type::Bot) {
            return ArgCompat::Yes;
        }
        if matches!(declared, Type::Bot) {
            return if Self::type_is_unconstrained_for_check(actual) {
                ArgCompat::Unknown
            } else {
                ArgCompat::No
            };
        }
        if let Type::Union(parts) = actual {
            let mut any_unknown = false;
            let mut any_no = false;
            for part in parts {
                match self.return_type_compat(part, declared) {
                    ArgCompat::No => any_no = true,
                    ArgCompat::Unknown => any_unknown = true,
                    ArgCompat::Yes => {}
                }
            }
            return if any_unknown {
                ArgCompat::Unknown
            } else if any_no {
                ArgCompat::No
            } else {
                ArgCompat::Yes
            };
        }
        self.arg_compat(actual, declared)
    }

    fn rbs_positional_param_type(
        ft: &rbs_ir::FunctionType,
        idx: usize,
    ) -> Option<&rbs_ir::RbsType> {
        let req = ft.required_positionals.len();
        let opt = ft.optional_positionals.len();
        if idx < req {
            Some(&ft.required_positionals[idx].type_)
        } else if idx < req + opt {
            Some(&ft.optional_positionals[idx - req].type_)
        } else {
            ft.rest_positionals.as_ref().map(|p| &p.type_)
        }
    }

    fn rbs_keyword_param_type<'r>(
        ft: &'r rbs_ir::FunctionType,
        name: &str,
    ) -> Option<&'r rbs_ir::RbsType> {
        ft.required_keywords
            .iter()
            .chain(ft.optional_keywords.iter())
            .find(|(k, _)| k.as_str() == name)
            .map(|(_, p)| &p.type_)
            .or_else(|| ft.rest_keywords.as_ref().map(|p| &p.type_))
    }

    fn rbs_type_is_structural_liberal(ty: &rbs_ir::RbsType) -> bool {
        match ty {
            rbs_ir::RbsType::Class(name, args) => {
                name.as_str().trim_scope_prefix().starts_with('_')
                    || args.iter().any(Self::rbs_type_is_structural_liberal)
            }
            rbs_ir::RbsType::Alias(name, args) => {
                matches!(
                    name.as_str().trim_scope_prefix(),
                    "string" | "path" | "int" | "io" | "interned" | "encoding"
                ) || args.iter().any(Self::rbs_type_is_structural_liberal)
            }
            rbs_ir::RbsType::Union(types)
            | rbs_ir::RbsType::Intersection(types)
            | rbs_ir::RbsType::Tuple(types) => {
                types.iter().any(Self::rbs_type_is_structural_liberal)
            }
            rbs_ir::RbsType::Optional(inner) => Self::rbs_type_is_structural_liberal(inner),
            _ => false,
        }
    }

    fn rbs_name_is_interface(name: &str) -> bool {
        name.trim_scope_prefix()
            .rsplit("::")
            .next()
            .is_some_and(|short| short.starts_with('_'))
    }

    fn rbs_param_type_display(rbs_type: &rbs_ir::RbsType) -> String {
        match rbs_type {
            rbs_ir::RbsType::Class(name, _) | rbs_ir::RbsType::Alias(name, _) => {
                name.as_str().trim_scope_prefix().to_string()
            }
            rbs_ir::RbsType::Union(members) => members
                .iter()
                .map(Self::rbs_param_type_display)
                .collect::<Vec<_>>()
                .join(" | "),
            rbs_ir::RbsType::Optional(inner) => {
                format!("{}?", Self::rbs_param_type_display(inner))
            }
            rbs_ir::RbsType::String => "String".to_string(),
            rbs_ir::RbsType::Integer => "Integer".to_string(),
            rbs_ir::RbsType::Symbol => "Symbol".to_string(),
            _ => crate::rbs::convert::convert_rbs_type(rbs_type).to_string(),
        }
    }

    fn builtin_duck_alias_members(alias: &str) -> Option<Vec<rbs_ir::RbsType>> {
        use rbs_ir::RbsType;
        let named = |name: &str| RbsType::Class(Sym::new(name), Box::new([]));
        let members = match alias.trim_scope_prefix() {
            "int" => vec![RbsType::Integer, named("_ToInt")],
            "string" => vec![RbsType::String, named("_ToStr")],
            "path" => vec![RbsType::String, named("_ToStr"), named("_ToPath")],
            "io" => vec![named("IO"), named("_ToIO")],
            "interned" => vec![RbsType::Symbol, RbsType::String, named("_ToStr")],
            "encoding" => vec![named("Encoding"), RbsType::String, named("_ToStr")],
            _ => return None,
        };
        Some(members)
    }

    fn builtin_interface_required_methods(interface: &str) -> Option<&'static [&'static str]> {
        let short = interface
            .trim_scope_prefix()
            .rsplit("::")
            .next()
            .unwrap_or(interface);
        Some(match short {
            "_ToC" => &["to_c"],
            "_ToR" => &["to_r"],
            "_ToF" => &["to_f"],
            "_ToI" => &["to_i"],
            "_ToInt" => &["to_int"],
            "_ToS" => &["to_s"],
            "_ToStr" => &["to_str"],
            "_ToSym" => &["to_sym"],
            "_ToH" => &["to_h"],
            "_ToHash" => &["to_hash"],
            "_ToA" => &["to_a"],
            "_ToAry" => &["to_ary"],
            "_ToProc" => &["to_proc"],
            "_ToPath" => &["to_path"],
            "_ToIO" => &["to_io"],
            "_Inspect" => &["inspect"],
            "_Each" => &["each"],
            "_EachEntry" => &["each_entry"],
            "_Reader" => &["read"],
            "_ReaderPartial" => &["readpartial"],
            "_Writer" => &["write"],
            "_Rewindable" => &["rewind"],
            "_Range" => &["begin", "end", "exclude_end?"],
            "_Exception" => &["exception"],
            _ => return None,
        })
    }

    fn interface_required_method_names(&self, interface: &str) -> Vec<String> {
        let bare = interface.trim_scope_prefix();
        let declared =
            self.declared_interface_required_methods(bare, &std::collections::HashMap::new());
        if !declared.is_empty() {
            return declared
                .into_iter()
                .map(|method| method.name.to_string())
                .collect();
        }
        Self::builtin_interface_required_methods(bare)
            .map(|methods| methods.iter().map(|name| name.to_string()).collect())
            .unwrap_or_default()
    }

    fn class_responds_to_method(&mut self, class_name: &str, method_name: &str) -> bool {
        Self::is_universal_object_method_for_diagnostics(method_name)
            || self
                .resolve_hover_method_return_opt(class_name, method_name, false)
                .is_some()
    }

    fn rbs_interface_compat(&mut self, interface: &str, actual: &Type) -> ArgCompat {
        let Some(actual_class) = self.type_to_class_name(actual) else {
            return ArgCompat::Unknown;
        };
        let required = self.interface_required_method_names(interface);
        if required.is_empty() {
            // An unknown interface whose required methods can't be looked up is unjudgeable.
            return ArgCompat::Unknown;
        }
        if !self
            .member_surface_provably_complete(&actual_class, matches!(actual, Type::Singleton(_)))
        {
            return ArgCompat::Unknown;
        }
        if required
            .iter()
            .all(|method| self.class_responds_to_method(&actual_class, method))
        {
            ArgCompat::Yes
        } else {
            ArgCompat::No
        }
    }

    fn rbs_param_compat_union(&mut self, actual: &Type, members: &[rbs_ir::RbsType]) -> ArgCompat {
        let mut any_unknown = false;
        for member in members {
            match self.rbs_param_compat(actual, member) {
                ArgCompat::Yes => return ArgCompat::Yes,
                ArgCompat::Unknown => any_unknown = true,
                ArgCompat::No => {}
            }
        }
        if any_unknown {
            ArgCompat::Unknown
        } else {
            ArgCompat::No
        }
    }

    fn rbs_param_compat(&mut self, actual: &Type, rbs_type: &rbs_ir::RbsType) -> ArgCompat {
        // interface: judged structurally by which method names it responds to.
        if let rbs_ir::RbsType::Class(name, _) = rbs_type
            && Self::rbs_name_is_interface(name)
        {
            return self.rbs_interface_compat(name, actual);
        }
        if let rbs_ir::RbsType::Union(members) = rbs_type {
            return self.rbs_param_compat_union(actual, members);
        }
        if let rbs_ir::RbsType::Alias(name, args) = rbs_type
            && args.is_empty()
            && let Some(members) = Self::builtin_duck_alias_members(name)
        {
            return self.rbs_param_compat_union(actual, &members);
        }
        // Otherwise, collapse to a concrete type and delegate to the existing arg_compat. If the
        // collapsed result is unresolved (unknown nominal / type variable, etc.), stay silent as unjudgeable.
        let converted = crate::rbs::convert::convert_rbs_type(rbs_type);
        if Self::type_is_unconstrained_for_check(&converted) {
            ArgCompat::Unknown
        } else {
            self.arg_compat(actual, &converted)
        }
    }

    fn actual_is_unresolved_type_variable(&self, actual: &Type) -> bool {
        let Type::Class(name) = actual else {
            return false;
        };
        let name = name.as_str();
        if name.contains("::") || name.contains('[') {
            return false;
        }
        if self.registry.is_user_defined_class(name) || Self::is_core_builtin_class(name) {
            return false;
        }
        match self.registry.class_data_for(name) {
            Some(data) => !data.has_type_substance() && !data.is_module,
            // A name found in no registry is also treated as an unresolvable type variable
            // (the nominal path is already Unknown, but this makes it explicit to guarantee silence).
            None => true,
        }
    }

    pub(super) fn arg_compat(&mut self, actual: &Type, declared: &Type) -> ArgCompat {
        if Self::type_is_unconstrained_for_check(declared) {
            return ArgCompat::Unknown;
        }
        // Unknown / unresolved actual type → we can't judge.
        match actual {
            Type::Bot => return ArgCompat::Yes,
            _ if Self::type_is_unconstrained_for_check(actual) => return ArgCompat::Unknown,
            _ if self.actual_is_unresolved_type_variable(actual) => return ArgCompat::Unknown,
            _ => {}
        }

        if let Type::Union(parts) = declared {
            let mut any_unknown = false;
            for p in parts {
                match self.arg_compat(actual, p) {
                    ArgCompat::Yes => return ArgCompat::Yes,
                    ArgCompat::Unknown => any_unknown = true,
                    ArgCompat::No => {}
                }
            }
            return if any_unknown {
                ArgCompat::Unknown
            } else {
                ArgCompat::No
            };
        }
        if let Type::Intersection(parts) = declared {
            let mut any_unknown = false;
            for p in parts {
                match self.arg_compat(actual, p) {
                    ArgCompat::No => return ArgCompat::No,
                    ArgCompat::Unknown => any_unknown = true,
                    ArgCompat::Yes => {}
                }
            }
            return if any_unknown {
                ArgCompat::Unknown
            } else {
                ArgCompat::Yes
            };
        }
        if let Type::Union(parts) = actual {
            let mut all_no = true;
            let mut all_yes = true;
            for p in parts {
                match self.arg_compat(p, declared) {
                    ArgCompat::No => all_yes = false,
                    ArgCompat::Yes => all_no = false,
                    ArgCompat::Unknown => {
                        all_no = false;
                        all_yes = false;
                    }
                }
            }
            return if all_no {
                ArgCompat::No
            } else if all_yes {
                ArgCompat::Yes
            } else {
                ArgCompat::Unknown
            };
        }

        self.arg_compat_scalar(actual, declared)
    }

    fn arg_compat_scalar(&mut self, actual: &Type, declared: &Type) -> ArgCompat {
        // `bool` is not a real class; match the boolean family explicitly.
        if matches!(declared, Type::Bool) {
            return if matches!(actual, Type::Bool | Type::True | Type::False) {
                ArgCompat::Yes
            } else if Self::actual_is_concrete_non_bool(actual) {
                ArgCompat::No
            } else {
                ArgCompat::Unknown
            };
        }

        // Literal declared types require an exact literal (or stay Unknown when
        // the actual is the broadened class).
        match declared {
            Type::LiteralInteger(n) => {
                return match actual {
                    Type::LiteralInteger(m) if m == n => ArgCompat::Yes,
                    Type::LiteralInteger(_) => ArgCompat::No,
                    Type::Integer => ArgCompat::Unknown,
                    _ => self.arg_compat_nominal(actual, "Integer"),
                };
            }
            Type::LiteralString(s) => {
                return match actual {
                    Type::LiteralString(o) if o == s => ArgCompat::Yes,
                    Type::LiteralString(_) => ArgCompat::No,
                    Type::String => ArgCompat::Unknown,
                    _ => self.arg_compat_nominal(actual, "String"),
                };
            }
            Type::LiteralSymbol(s) => {
                return match actual {
                    Type::LiteralSymbol(o) if o == s => ArgCompat::Yes,
                    Type::LiteralSymbol(_) => ArgCompat::No,
                    Type::Symbol => ArgCompat::Unknown,
                    _ => self.arg_compat_nominal(actual, "Symbol"),
                };
            }
            Type::LiteralFloat(s) => {
                return match actual {
                    Type::LiteralFloat(o) if o == s => ArgCompat::Yes,
                    Type::LiteralFloat(_) => ArgCompat::No,
                    Type::Float => ArgCompat::Unknown,
                    _ => self.arg_compat_nominal(actual, "Float"),
                };
            }
            // A literal `true` / `false` declared type is almost always a `= true` / `= false` default (or a `T::Boolean` param whose default narrowed it), not a real "must be exactly true" contract.
            // Accept the whole boolean family so passing the other boolean — `with_transaction: false` against a `= true` default — isn't flagged;
            Type::True | Type::False => {
                return match actual {
                    Type::True | Type::False | Type::Bool => ArgCompat::Unknown,
                    _ => self.arg_compat_nominal(
                        actual,
                        if matches!(declared, Type::True) {
                            "TrueClass"
                        } else {
                            "FalseClass"
                        },
                    ),
                };
            }
            _ => {}
        }

        match declared {
            Type::Array(inner) => return self.arg_compat_array(actual, inner.as_deref()),
            Type::Hash(key, value) => {
                return self.arg_compat_hash(actual, key.as_deref(), value.as_deref());
            }
            Type::Tuple(_) => {
                return match actual {
                    Type::Tuple(_) | Type::Array(_) => ArgCompat::Unknown,
                    _ if self.actual_is_array_like(actual) => ArgCompat::Unknown,
                    _ if Self::actual_is_concrete_non_collection(actual) => ArgCompat::No,
                    _ => ArgCompat::Unknown,
                };
            }
            Type::Record(_) => {
                return match actual {
                    Type::Record(_) | Type::Hash(_, _) => ArgCompat::Unknown,
                    _ if Self::actual_is_concrete_non_collection(actual) => ArgCompat::No,
                    _ => ArgCompat::Unknown,
                };
            }
            Type::Proc { .. } => {
                return match actual {
                    Type::Proc { .. } => ArgCompat::Yes,
                    _ => ArgCompat::Unknown,
                };
            }
            _ => {}
        }

        // Nominal (class / instance) comparison.
        let Some(declared_class) = self.type_to_class_name(declared) else {
            return ArgCompat::Unknown;
        };
        self.arg_compat_nominal(actual, &declared_class)
    }

    fn arg_compat_array(&mut self, actual: &Type, declared_elem: Option<&Type>) -> ArgCompat {
        match actual {
            Type::Array(None) => ArgCompat::Unknown,
            Type::Array(Some(elem)) => match declared_elem {
                None => ArgCompat::Yes,
                Some(decl) => self.arg_compat(elem, decl),
            },
            Type::Tuple(elems) => match declared_elem {
                None => ArgCompat::Yes,
                Some(decl) => {
                    let mut any_unknown = false;
                    for e in elems {
                        match self.arg_compat(e, decl) {
                            ArgCompat::No => return ArgCompat::No,
                            ArgCompat::Unknown => any_unknown = true,
                            ArgCompat::Yes => {}
                        }
                    }
                    if any_unknown {
                        ArgCompat::Unknown
                    } else {
                        ArgCompat::Yes
                    }
                }
            },
            _ if Self::actual_is_concrete_non_collection(actual) => ArgCompat::No,
            _ => ArgCompat::Unknown,
        }
    }

    fn arg_compat_hash(
        &mut self,
        actual: &Type,
        declared_key: Option<&Type>,
        declared_value: Option<&Type>,
    ) -> ArgCompat {
        match actual {
            Type::Hash(_, _) | Type::Record(_) => {
                let _ = (declared_key, declared_value);
                ArgCompat::Unknown
            }
            _ if Self::actual_is_concrete_non_collection(actual) => ArgCompat::No,
            _ => ArgCompat::Unknown,
        }
    }

    fn arg_compat_nominal(&mut self, actual: &Type, declared_class: &str) -> ArgCompat {
        let declared_class = declared_class.trim_scope_prefix();
        if matches!(declared_class, "Class" | "Module")
            && let Type::Singleton(actual_class) = actual
        {
            let actual_class = actual_class.trim_scope_prefix();
            self.ensure_external_class(actual_class);
            if !self.class_is_known(actual_class) {
                return ArgCompat::Unknown;
            }
            return if declared_class == "Module" || !self.class_is_module(actual_class) {
                ArgCompat::Yes
            } else {
                ArgCompat::No
            };
        }
        let Some(actual_class) = self.type_to_class_name(actual) else {
            return ArgCompat::Unknown;
        };
        // Normalize absolute references (leading `::`) before comparing nominal names. Registry class names are registered without `::`, so if only one side is absolute (`::Billing::Invoice`) the same class would otherwise fail to match.
        let actual_class = actual_class.trim_scope_prefix().to_string();
        if actual_class == declared_class {
            return ArgCompat::Yes;
        }
        // Core numeric tower: the stdlib RBS ancestry (`Integer < Numeric`, `Float < Numeric`, all `Comparable`) is often not merged in the lazy arg-check context, so recognize it explicitly to avoid flagging e.g.
        // `timeout(5)` against a `Numeric` parameter.
        if matches!(declared_class, "Numeric" | "Comparable")
            && matches!(
                actual_class.as_str(),
                "Integer" | "Float" | "Rational" | "Complex"
            )
        {
            return ArgCompat::Yes;
        }
        // TimeWithZone -> Time is Rails duck compatible (they're siblings in ancestry); the reverse direction is Unknown via the method_missing gate.
        if self.rails_feature_enabled()
            && actual_class == "ActiveSupport::TimeWithZone"
            && declared_class == "Time"
        {
            return ArgCompat::Yes;
        }
        // tapioca-generated relation aliases make the nominal name path-dependent in the ancestry-merge context, so treat them as duck compatible (Yes).
        if self.rails_feature_enabled()
            && let (Some(actual_model), Some(declared_model)) = (
                Self::relation_like_model(actual, &actual_class),
                Self::relation_like_model_from_name(declared_class),
            )
        {
            let models_compatible = match (actual_model.as_deref(), declared_model.as_deref()) {
                (Some(a), Some(d)) => a == d,
                _ => true,
            };
            if models_compatible {
                return ArgCompat::Yes;
            }
        }
        self.ensure_external_class(&actual_class);
        self.ensure_external_class(declared_class);
        if self.class_matches_kind_of_target(&actual_class, declared_class) {
            return ArgCompat::Yes;
        }
        if self.class_matches_kind_of_target(declared_class, &actual_class) {
            return ArgCompat::Unknown;
        }
        if self.class_is_module(declared_class) || self.class_is_module(&actual_class) {
            return ArgCompat::Unknown;
        }
        if !self.class_is_known(&actual_class) || !self.class_is_known(declared_class) {
            return ArgCompat::Unknown;
        }
        // A method_missing on the declared side is Unknown, symmetric with the receiver gate (its surface can't be judged statically).
        if self.receiver_defines_method_missing(declared_class) {
            return ArgCompat::Unknown;
        }
        ArgCompat::No
    }

    fn tapioca_relation_owner(name: &str) -> Option<&str> {
        let (owner, last) = name.rsplit_once("::")?;
        let is_alias = matches!(
            last,
            "PrivateRelation"
                | "PrivateRelationWhereChain"
                | "PrivateAssociationRelation"
                | "PrivateAssociationRelationWhereChain"
                | "PrivateCollectionProxy"
        ) || last.starts_with("ActiveRecord_");
        (is_alias && !owner.is_empty()).then_some(owner)
    }

    fn relation_like_model_from_name(name: &str) -> Option<Option<String>> {
        let name = name.trim_scope_prefix();
        if TypeRegistry::is_active_record_relation_base(name) {
            return Some(None);
        }
        Self::tapioca_relation_owner(name).map(|owner| Some(owner.trim_scope_prefix().to_string()))
    }

    fn relation_like_model(actual: &Type, actual_class: &str) -> Option<Option<String>> {
        if let Type::Generic { base, args } = actual
            && TypeRegistry::is_active_record_relation_base(base.as_str())
        {
            let model = match args.first() {
                Some(Type::Class(m)) => Some(m.trim_scope_prefix().to_string()),
                _ => None,
            };
            return Some(model);
        }
        Self::relation_like_model_from_name(actual_class)
    }

    fn class_is_module(&self, class_name: &str) -> bool {
        self.registry
            .class_data_for(class_name)
            .is_some_and(|data| data.is_module)
    }

    fn class_is_known(&self, class_name: &str) -> bool {
        Self::is_core_builtin_class(class_name)
            || self.registry.class_data_for(class_name).is_some()
    }

    fn is_core_builtin_class(class_name: &str) -> bool {
        matches!(
            class_name,
            "Integer"
                | "Float"
                | "String"
                | "Symbol"
                | "NilClass"
                | "TrueClass"
                | "FalseClass"
                | "Array"
                | "Hash"
                | "Range"
                | "Regexp"
                | "Proc"
        )
    }

    fn is_core_rbs_class(class_name: &str) -> bool {
        Self::is_core_builtin_class(class_name)
            || matches!(
                class_name,
                "Numeric" | "Rational" | "Complex" | "Comparable"
            )
    }

    fn type_is_unconstrained_for_check(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Untyped
                | Type::Todo
                | Type::Top
                | Type::Void
                | Type::SelfType
                | Type::InstanceType
                | Type::ParamRef(_)
                | Type::KeywordParamRef(_)
                | Type::IvarRef(_)
                | Type::MethodReturnRef(_, _)
                | Type::BlockYieldRef(..)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(_, _)
                | Type::DeferredSafeNavigation(_, _)
                | Type::BlockReturnRef
                | Type::PatternIndexRef(_, _)
                | Type::PatternRestRef(_)
                | Type::PatternKeyRef(_, _)
                | Type::PatternKeyRestRef(_, _)
                | Type::SplatRef(_)
        )
    }

    fn actual_is_concrete_non_bool(actual: &Type) -> bool {
        matches!(
            actual,
            Type::Integer
                | Type::Float
                | Type::String
                | Type::Symbol
                | Type::Nil
                | Type::LiteralInteger(_)
                | Type::LiteralFloat(_)
                | Type::LiteralString(_)
                | Type::LiteralSymbol(_)
                | Type::Array(_)
                | Type::Tuple(_)
                | Type::Hash(_, _)
                | Type::Record(_)
                | Type::Class(_)
                | Type::Generic { .. }
                | Type::Singleton(_)
        )
    }

    fn actual_is_concrete_non_collection(actual: &Type) -> bool {
        matches!(
            actual,
            Type::Integer
                | Type::Float
                | Type::String
                | Type::Symbol
                | Type::Bool
                | Type::True
                | Type::False
                | Type::Nil
                | Type::LiteralInteger(_)
                | Type::LiteralFloat(_)
                | Type::LiteralString(_)
                | Type::LiteralSymbol(_)
        )
    }

    fn actual_is_array_like(&self, actual: &Type) -> bool {
        matches!(actual, Type::Array(_) | Type::Tuple(_))
    }

    pub fn method_definition_sig_at(
        &mut self,
        byte_offset: usize,
    ) -> Option<crate::types::MethodSig> {
        let snap = self.find_best_snapshot(byte_offset)?.clone();
        let HoverTarget::MethodDefinition {
            ref owner_type,
            is_singleton,
        } = snap.target
        else {
            return None;
        };
        let resolved_owner = self.resolve_type_for_hover(
            owner_type,
            &snap.class_context,
            snap.method_context.as_deref(),
        );
        let current =
            self.resolve_hover_definition_method_sig(&snap.name, &resolved_owner, is_singleton);
        self.maybe_improve_method_definition_sig_from_external(
            &snap,
            &snap.name,
            is_singleton,
            current,
        )
    }

    pub(crate) fn definition_lookup_target_at(
        &mut self,
        byte_offset: usize,
    ) -> Option<DefinitionLookupTarget> {
        if let Some(snap) = self.find_best_definition_snapshot_for_lookup(byte_offset) {
            return Some(snap.target.clone());
        }

        let snap = self
            .find_best_snapshot_for_definition_lookup(byte_offset)?
            .clone();
        match snap.target.clone() {
            HoverTarget::Value(ty) => {
                let resolved = self.resolve_type_for_snapshot(&ty, &snap, false);
                if matches!(resolved, Type::Singleton(_))
                    && Self::definition_looks_like_constant_reference(&snap.name)
                {
                    Some(DefinitionLookupTarget::TypeDefinition(resolved))
                } else {
                    None
                }
            }
            HoverTarget::MethodCall {
                receiver_type,
                singleton_dispatch,
                ..
            } => {
                let resolved_receiver =
                    self.resolve_type_for_snapshot(&receiver_type, &snap, singleton_dispatch);
                Some(DefinitionLookupTarget::MethodCall {
                    receiver_type: resolved_receiver,
                    method_name: snap.name,
                })
            }
            HoverTarget::MethodDefinition {
                owner_type,
                is_singleton,
            } => {
                let resolved_owner = self.resolve_type_for_hover(
                    &owner_type,
                    &snap.class_context,
                    snap.method_context.as_deref(),
                );
                Some(DefinitionLookupTarget::MethodDefinition {
                    owner_type: resolved_owner,
                    method_name: snap.name,
                    is_singleton,
                })
            }
        }
    }

    fn definition_looks_like_constant_reference(name: &str) -> bool {
        name.rsplit("::")
            .next()
            .and_then(|segment| segment.chars().next())
            .is_some_and(|ch| ch == '_' || ch.is_ascii_uppercase())
    }

    /// Receiver type of the explicit-receiver call whose name is at `byte_offset`.
    pub(crate) fn find_call_receiver_type_at(&mut self, byte_offset: usize) -> Option<Type> {
        let snap = self.find_best_snapshot(byte_offset)?.clone();
        let HoverTarget::MethodCall {
            receiver_type,
            safe_navigation,
            singleton_dispatch,
            ..
        } = &snap.target
        else {
            return None;
        };
        let resolved = self.resolve_type_for_snapshot(receiver_type, &snap, *singleton_dispatch);
        Some(if *safe_navigation {
            Self::remove_nil(&resolved)
        } else {
            resolved
        })
    }

    pub fn find_hover_at(
        &mut self,
        source: &str,
        byte_offset: usize,
    ) -> Option<crate::parser::HoverResult> {
        let snap = match self.find_best_snapshot(byte_offset) {
            Some(snap) => snap.clone(),
            None => {
                return self
                    .resolve_block_param_hover_from_source(source, byte_offset)
                    .or_else(|| self.resolve_token_hover_from_source(source, byte_offset));
            }
        };
        let name = snap.name.clone();
        let target = snap.target.clone();
        let class_context = snap.class_context.clone();
        let method_context = snap.method_context.clone();
        let can_enrich_from_workspace = match &target {
            HoverTarget::Value(ty) => Self::hover_value_may_gain_from_workspace(ty),
            HoverTarget::MethodDefinition { .. } => true,
            _ => false,
        };
        let (resolved, display_rbs, type_params, unresolved_method) = match target {
            HoverTarget::Value(ref ty) => {
                let unresolved = Self::describe_unresolved_ref(ty);
                let resolved = self.resolve_type_for_snapshot(ty, &snap, false);
                let type_params = self.resolve_hover_type_params(&resolved);
                let unresolved = if matches!(resolved, Type::Untyped | Type::Todo) {
                    if self.method_call_is_discoverable(ty, false) {
                        None
                    } else {
                        unresolved
                    }
                } else {
                    None
                };
                (resolved, None, type_params, unresolved)
            }
            HoverTarget::MethodCall {
                receiver_type,
                ref result_type,
                has_block,
                singleton_dispatch,
                ..
            } => {
                let unresolved = Self::describe_unresolved_ref(result_type);
                let resolved_receiver =
                    self.resolve_type_for_snapshot(&receiver_type, &snap, singleton_dispatch);
                let resolved_result =
                    self.resolve_type_for_snapshot(result_type, &snap, singleton_dispatch);
                let call_arguments = self.hover_call_arguments(snap.start, snap.end, &name);
                let display_rbs =
                    if name == "ancestors" && matches!(&resolved_result, Type::Tuple(_)) {
                        None
                    } else {
                        self.resolve_hover_method_signature(
                            &name,
                            &resolved_receiver,
                            &resolved_result,
                            has_block,
                            call_arguments.as_ref(),
                        )
                    };
                let type_params = self.resolve_hover_type_params(&resolved_receiver);
                let unresolved = if matches!(resolved_result, Type::Untyped | Type::Todo) {
                    if self.method_call_is_discoverable(result_type, singleton_dispatch) {
                        None
                    } else {
                        unresolved
                    }
                } else {
                    None
                };
                (resolved_result, display_rbs, type_params, unresolved)
            }
            HoverTarget::MethodDefinition {
                owner_type,
                is_singleton,
            } => {
                let resolved_owner = self.resolve_type_for_hover(
                    &owner_type,
                    &class_context,
                    method_context.as_deref(),
                );
                let method_sig =
                    self.resolve_hover_definition_method_sig(&name, &resolved_owner, is_singleton);
                let resolved_result = method_sig
                    .as_ref()
                    .map(|sig| sig.return_type.clone())
                    .unwrap_or(Type::Untyped);
                let display_rbs = method_sig.as_ref().map(format_hover_callable_type);
                let type_params = self.resolve_hover_type_params(&resolved_owner);
                (resolved_result, display_rbs, type_params, None)
            }
        };
        let display_rbs =
            self.maybe_improve_hover_signature_from_external(&snap, &name, display_rbs);
        Some(crate::parser::HoverResult {
            name,
            ty: resolved,
            display_rbs,
            type_params,
            can_enrich_from_workspace,
            unresolved_method,
        })
    }

    pub(crate) fn explain_type_at(
        &mut self,
        source: &str,
        byte_offset: usize,
        max_depth: usize,
        max_steps: usize,
    ) -> Option<TypeExplanation> {
        let root_snapshot = self.find_best_snapshot(byte_offset).cloned();
        let hover = self.find_hover_at(source, byte_offset)?;
        let Some(root_snapshot) = root_snapshot else {
            return Some(TypeExplanation {
                hover,
                steps: Vec::new(),
                truncated: false,
            });
        };

        let mut traversal = TypeExplanationTraversal {
            source,
            max_depth,
            max_steps,
            steps: Vec::new(),
            visited: HashSet::new(),
            truncated: false,
        };
        match root_snapshot.target.clone() {
            HoverTarget::MethodCall { .. } => {
                let root_site = self
                    .arg_check_sites
                    .iter()
                    .rev()
                    .find(|site| {
                        site.call_start == root_snapshot.start
                            && site.call_end == root_snapshot.end
                            && site.method_name == root_snapshot.name
                    })
                    .cloned();
                if let Some(site) = root_site {
                    let root_step = self.append_call_explanation(
                        &mut traversal,
                        &site,
                        TypeExplanationLink {
                            depth: 0,
                            parent: None,
                            relation: "queried_call",
                        },
                    );
                    if let Some(parent) = root_step {
                        let nested_calls = self.nested_call_sites(&site.args);
                        for nested in nested_calls {
                            self.append_call_explanation(
                                &mut traversal,
                                &nested,
                                TypeExplanationLink {
                                    depth: 1,
                                    parent: Some(parent),
                                    relation: "argument_call",
                                },
                            );
                        }
                    }
                } else if let HoverTarget::MethodCall { receiver_type, .. } =
                    root_snapshot.target.clone()
                {
                    let singleton_dispatch = match &root_snapshot.target {
                        HoverTarget::MethodCall {
                            singleton_dispatch, ..
                        } => *singleton_dispatch,
                        _ => false,
                    };
                    let resolved_receiver = self.resolve_type_for_snapshot(
                        &receiver_type,
                        &root_snapshot,
                        singleton_dispatch,
                    );
                    let prefer_singleton = matches!(&resolved_receiver, Type::Singleton(_));
                    let resolved = self.method_explanation_from_receiver(
                        &root_snapshot.name,
                        &resolved_receiver,
                        prefer_singleton,
                        hover.display_rbs.clone(),
                    );
                    let call_site = TypeExplanationCallSite {
                        start: root_snapshot.start,
                        end: root_snapshot.end,
                        method_name: root_snapshot.name.clone(),
                        receiver_type: resolved_receiver,
                        inferred_type: Some(hover.ty.clone()),
                        arguments: Vec::new(),
                    };
                    if let Some(resolved) = resolved {
                        self.append_resolved_method_explanation(
                            &mut traversal,
                            resolved,
                            Some(call_site),
                            TypeExplanationLink {
                                depth: 0,
                                parent: None,
                                relation: "queried_call",
                            },
                        );
                    }
                }
            }
            HoverTarget::MethodDefinition {
                owner_type,
                is_singleton,
            } => {
                if let Some(resolved) = self.method_explanation_from_definition(
                    &root_snapshot.name,
                    &owner_type,
                    is_singleton,
                    hover.display_rbs.clone(),
                    &root_snapshot.class_context,
                    root_snapshot.method_context.as_deref(),
                ) {
                    self.append_resolved_method_explanation(
                        &mut traversal,
                        resolved,
                        None,
                        TypeExplanationLink {
                            depth: 0,
                            parent: None,
                            relation: "queried_method_definition",
                        },
                    );
                }
            }
            HoverTarget::Value(_) => {}
        }

        Some(TypeExplanation {
            hover,
            steps: traversal.steps,
            truncated: traversal.truncated,
        })
    }

    fn append_call_explanation(
        &mut self,
        traversal: &mut TypeExplanationTraversal<'_>,
        site: &ArgCheckSite,
        link: TypeExplanationLink,
    ) -> Option<usize> {
        let hover = self.find_hover_at(traversal.source, site.call_start);
        let call_site = self.explanation_call_site(site, hover.as_ref());
        let resolved = self.method_explanation_from_call(
            site,
            hover.as_ref().and_then(|result| result.display_rbs.clone()),
        );
        let Some(resolved) = resolved else {
            if traversal.steps.len() >= traversal.max_steps {
                traversal.truncated = true;
                return None;
            }
            let index = traversal.steps.len();
            traversal.steps.push(TypeExplanationStep {
                depth: link.depth,
                parent: link.parent,
                relation: link.relation.to_string(),
                method: None,
                call_site: Some(call_site),
                callers: Vec::new(),
                callers_truncated: false,
                body_returns: Vec::new(),
                body_returns_truncated: false,
            });
            return Some(index);
        };

        self.append_resolved_method_explanation(traversal, resolved, Some(call_site), link)
    }

    fn append_resolved_method_explanation(
        &mut self,
        traversal: &mut TypeExplanationTraversal<'_>,
        resolved: ResolvedTypeExplanationMethod,
        call_site: Option<TypeExplanationCallSite>,
        link: TypeExplanationLink,
    ) -> Option<usize> {
        if traversal.steps.len() >= traversal.max_steps {
            traversal.truncated = true;
            return None;
        }

        let (callers, callers_truncated) = self.explanation_callers(traversal.source, &resolved);
        let (body_returns, body_returns_truncated) =
            self.explanation_body_returns(&resolved.evidence);
        traversal.truncated |= body_returns_truncated;
        let step_index = traversal.steps.len();
        traversal.steps.push(TypeExplanationStep {
            depth: link.depth,
            parent: link.parent,
            relation: link.relation.to_string(),
            method: Some(resolved.evidence.clone()),
            call_site,
            callers,
            callers_truncated,
            body_returns: body_returns.clone(),
            body_returns_truncated,
        });

        let body_calls = self.body_call_sites(&body_returns);
        if link.depth >= traversal.max_depth {
            if !body_calls.is_empty() {
                traversal.truncated = true;
            }
            return Some(step_index);
        }
        if !traversal.visited.insert(resolved.key) {
            return Some(step_index);
        }

        for child in body_calls {
            self.append_call_explanation(
                traversal,
                &child,
                TypeExplanationLink {
                    depth: link.depth.saturating_add(1),
                    parent: Some(step_index),
                    relation: "method_body_call",
                },
            );
            if traversal.steps.len() >= traversal.max_steps {
                traversal.truncated = true;
                break;
            }
        }
        Some(step_index)
    }

    fn method_explanation_from_call(
        &mut self,
        site: &ArgCheckSite,
        signature: Option<String>,
    ) -> Option<ResolvedTypeExplanationMethod> {
        let receiver_type = self.resolve_type_for_hover_with_context(
            &site.receiver_type,
            &site.class_context,
            site.method_context.as_deref(),
            false,
            site.method_context_singleton_dispatch,
        );
        self.method_explanation_from_receiver(
            &site.method_name,
            &receiver_type,
            site.is_singleton,
            signature,
        )
    }

    fn method_explanation_from_receiver(
        &mut self,
        method_name: &str,
        receiver_type: &Type,
        prefer_singleton: bool,
        signature: Option<String>,
    ) -> Option<ResolvedTypeExplanationMethod> {
        let receiver_type = Self::normalize_receiver_type_for_signature(receiver_type);
        let receiver_class = TypeRegistry::type_to_class_name_pub(&receiver_type)?;
        self.preload_hover_lookup_hierarchy(&receiver_class);

        let mut definition_name = method_name.to_string();
        let mut prefer_singleton = prefer_singleton;
        let mut resolved = self.registry.resolve_method_call_owners(
            &receiver_class,
            &definition_name,
            prefer_singleton,
        );
        if resolved.is_empty() && method_name == "new" {
            definition_name = "initialize".to_string();
            prefer_singleton = false;
            resolved = self.registry.resolve_method_call_owners(
                &receiver_class,
                &definition_name,
                prefer_singleton,
            );
        }

        let (owner, is_singleton) = resolved
            .into_iter()
            .next()
            .unwrap_or((receiver_class, prefer_singleton));
        let method_sig = self
            .registry
            .lookup_method_sig_exact(&owner, &definition_name, is_singleton)
            .or_else(|| {
                self.external_rbs.and_then(|registry| {
                    registry.lookup_method_sig_exact(&owner, &definition_name, is_singleton)
                })
            });
        let declaration = self
            .registry
            .lookup_method_definition_location_exact(&owner, &definition_name, is_singleton)
            .or_else(|| {
                self.external_rbs.and_then(|registry| {
                    registry.lookup_method_definition_location_exact(
                        &owner,
                        &definition_name,
                        is_singleton,
                    )
                })
            });
        Some(Self::resolved_method_explanation(
            owner,
            method_name.to_string(),
            definition_name,
            is_singleton,
            method_sig,
            declaration,
            signature,
        ))
    }

    fn method_explanation_from_definition(
        &mut self,
        method_name: &str,
        owner_type: &Type,
        is_singleton: bool,
        signature: Option<String>,
        class_context: &str,
        method_context: Option<&str>,
    ) -> Option<ResolvedTypeExplanationMethod> {
        let owner_type = self.resolve_type_for_hover(owner_type, class_context, method_context);
        let owner = TypeRegistry::type_to_class_name_pub(&owner_type)?;
        self.preload_hover_lookup_hierarchy(&owner);
        let method_sig = self
            .registry
            .lookup_method_sig_exact(&owner, method_name, is_singleton)
            .or_else(|| {
                self.external_rbs.and_then(|registry| {
                    registry.lookup_method_sig_exact(&owner, method_name, is_singleton)
                })
            });
        let declaration = self
            .registry
            .lookup_method_definition_location_exact(&owner, method_name, is_singleton)
            .or_else(|| {
                self.external_rbs.and_then(|registry| {
                    registry.lookup_method_definition_location_exact(
                        &owner,
                        method_name,
                        is_singleton,
                    )
                })
            });
        Some(Self::resolved_method_explanation(
            owner,
            method_name.to_string(),
            method_name.to_string(),
            is_singleton,
            method_sig,
            declaration,
            signature,
        ))
    }

    fn resolved_method_explanation(
        owner: String,
        name: String,
        definition_name: String,
        is_singleton: bool,
        method_sig: Option<crate::types::MethodSig>,
        declaration: Option<(String, SourceLocation)>,
        signature: Option<String>,
    ) -> ResolvedTypeExplanationMethod {
        let declaration_path = declaration.as_ref().map(|(path, _)| path.clone());
        let declaration_location = declaration
            .as_ref()
            .map(|(_, location)| *location)
            .or_else(|| method_sig.as_ref().and_then(|sig| sig.loc));
        let mut origins = Vec::new();
        if let Some(sig) = method_sig.as_ref() {
            if sig.origin.is_rbs_file_source() {
                origins.push("rbs_file".to_string());
            }
            if sig.origin.is_rbs_inline() {
                origins.push("rbs_comment".to_string());
            }
            if sig.origin.is_sig() {
                origins.push("sorbet_sig".to_string());
            }
            if sig.origin.is_synthetic_dsl() {
                origins.push("synthetic_dsl".to_string());
            }
            if sig.rbs_annotated && origins.is_empty() {
                origins.push("rbs_annotation".to_string());
            }
            if origins.is_empty() {
                origins.push("ruby_inference".to_string());
            }
        } else {
            origins.push("unresolved".to_string());
        }
        let signature = signature.or_else(|| {
            method_sig
                .as_ref()
                .map(|sig| format_hover_inferred_method_sig(&name, sig))
        });
        let key = TypeExplanationMethodKey {
            owner: owner.clone(),
            dispatch_name: name.clone(),
            definition_name: definition_name.clone(),
            is_singleton,
            declaration_path: declaration_path.clone(),
            declaration_location,
        };
        ResolvedTypeExplanationMethod {
            evidence: TypeExplanationMethod {
                owner,
                name,
                definition_name,
                is_singleton,
                signature,
                origins,
                declaration_path,
                declaration_location,
            },
            key,
        }
    }

    fn explanation_call_site(
        &mut self,
        site: &ArgCheckSite,
        hover: Option<&crate::parser::HoverResult>,
    ) -> TypeExplanationCallSite {
        let receiver_type = self.resolve_type_for_hover_with_context(
            &site.receiver_type,
            &site.class_context,
            site.method_context.as_deref(),
            false,
            site.method_context_singleton_dispatch,
        );
        let arguments = site
            .args
            .iter()
            .map(|arg| TypeExplanationArgument {
                start: arg.start,
                end: arg.end,
                keyword: arg.keyword.clone(),
                positional_index: arg.positional_index,
                inferred_type: self.resolve_type_for_hover_with_context(
                    &arg.ty,
                    &site.class_context,
                    site.method_context.as_deref(),
                    false,
                    site.method_context_singleton_dispatch,
                ),
            })
            .collect();
        let inferred_type = hover.map(|result| result.ty.clone());
        TypeExplanationCallSite {
            start: site.call_start,
            end: site.call_end,
            method_name: site.method_name.clone(),
            receiver_type,
            inferred_type,
            arguments,
        }
    }

    fn explanation_callers(
        &mut self,
        source: &str,
        target: &ResolvedTypeExplanationMethod,
    ) -> (Vec<TypeExplanationCallSite>, bool) {
        let mut seen = HashSet::new();
        let mut candidates: Vec<_> = self
            .arg_check_sites
            .iter()
            .rev()
            .filter(|site| {
                site.method_name == target.key.dispatch_name
                    && seen.insert((site.call_start, site.call_end, site.method_name.clone()))
            })
            .cloned()
            .collect();
        candidates.sort_by_key(|site| (site.call_start, site.call_end));
        let mut callers = Vec::new();
        let mut truncated = false;
        for site in candidates {
            let resolved = self.method_explanation_from_call(&site, None);
            if resolved
                .as_ref()
                .is_none_or(|resolved| resolved.key != target.key)
            {
                continue;
            }
            if callers.len() >= MAX_EXPLANATION_CALLERS {
                truncated = true;
                break;
            }
            let hover = self.find_hover_at(source, site.call_start);
            callers.push(self.explanation_call_site(&site, hover.as_ref()));
        }
        (callers, truncated)
    }

    fn explanation_body_returns(
        &self,
        method: &TypeExplanationMethod,
    ) -> (Vec<TypeExplanationBodyReturn>, bool) {
        let mut seen = HashSet::new();
        let mut returns: Vec<_> = self
            .method_return_sites
            .iter()
            .rev()
            .filter(|site| {
                site.class_name == method.owner
                    && site.method_name == method.definition_name
                    && site.is_singleton == method.is_singleton
                    && seen.insert((site.start, site.end))
            })
            .map(|site| TypeExplanationBodyReturn {
                owner: site.class_name.clone(),
                method_name: site.method_name.clone(),
                start: site.start,
                end: site.end,
                inferred_type: site.actual.clone(),
                declared_types: site.declared.clone(),
            })
            .collect();
        returns.sort_by_key(|site| (site.start, site.end));
        let truncated = returns.len() > MAX_EXPLANATION_BODY_RETURNS;
        (
            returns
                .into_iter()
                .take(MAX_EXPLANATION_BODY_RETURNS)
                .collect(),
            truncated,
        )
    }

    fn body_call_sites(&self, body_returns: &[TypeExplanationBodyReturn]) -> Vec<ArgCheckSite> {
        let mut call_sites = Vec::new();
        let mut seen = HashSet::new();
        for body in body_returns {
            for site in self.arg_check_sites.iter().rev() {
                if site.call_start >= body.start
                    && site.call_end <= body.end
                    && seen.insert((site.call_start, site.call_end, site.method_name.clone()))
                {
                    call_sites.push(site.clone());
                }
            }
        }
        call_sites.sort_by_key(|site| (site.call_start, site.call_end));
        call_sites
    }

    fn nested_call_sites(&self, arguments: &[ArgCheckArg]) -> Vec<ArgCheckSite> {
        let mut call_sites = Vec::new();
        let mut seen = HashSet::new();
        for arg in arguments {
            for site in self.arg_check_sites.iter().rev() {
                if site.call_start >= arg.start
                    && site.call_end <= arg.end
                    && seen.insert((site.call_start, site.call_end, site.method_name.clone()))
                {
                    call_sites.push(site.clone());
                }
            }
        }
        call_sites.sort_by_key(|site| (site.call_start, site.call_end));
        call_sites
    }

    fn find_best_snapshot(&self, byte_offset: usize) -> Option<&HoverSnapshot> {
        let mut best: Option<&HoverSnapshot> = None;
        for snap in &self.var_snapshots {
            if byte_offset >= snap.start
                && byte_offset < snap.end
                && best.as_ref().is_none_or(|b| {
                    let (span, best_span) = (snap.end - snap.start, b.end - b.start);
                    span < best_span
                        || (span == best_span
                            && snap.start == b.start
                            && Self::hover_snapshot_upgrades(b, snap))
                })
            {
                best = Some(snap);
            }
        }
        best
    }

    fn find_best_snapshot_for_definition_lookup(
        &self,
        byte_offset: usize,
    ) -> Option<&HoverSnapshot> {
        self.find_best_snapshot(byte_offset).or_else(|| {
            byte_offset
                .checked_sub(1)
                .and_then(|offset| self.find_best_snapshot(offset))
        })
    }

    fn find_best_definition_snapshot(&self, byte_offset: usize) -> Option<&DefinitionSnapshot> {
        let mut best: Option<&DefinitionSnapshot> = None;
        for snap in &self.definition_snapshots {
            if byte_offset >= snap.start
                && byte_offset < snap.end
                && best
                    .as_ref()
                    .is_none_or(|b| (snap.end - snap.start) < (b.end - b.start))
            {
                best = Some(snap);
            }
        }
        best
    }

    fn find_best_definition_snapshot_for_lookup(
        &self,
        byte_offset: usize,
    ) -> Option<&DefinitionSnapshot> {
        self.find_best_definition_snapshot(byte_offset).or_else(|| {
            byte_offset
                .checked_sub(1)
                .and_then(|offset| self.find_best_definition_snapshot(offset))
        })
    }

    fn describe_unresolved_ref(ty: &Type) -> Option<String> {
        match ty {
            Type::MethodReturnRef(class, method) => Some(format!("{class}#{method}")),
            Type::BlockCallRef(call, _) => Self::describe_unresolved_ref(call),
            Type::ReceiverMethodRef(receiver, method) => {
                let owner = match receiver.as_ref() {
                    Type::Class(name) | Type::Singleton(name) => name.as_str(),
                    Type::Nil => "NilClass",
                    _ => return None,
                };
                Some(format!("{owner}#{method}"))
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                Self::describe_unresolved_ref(&result.with_safe_navigation_receiver(receiver))
            }
            _ => None,
        }
    }

    fn diagnostic_owner_is_known(&mut self, owner: &str) -> bool {
        let owner = owner.trim_scope_prefix();
        if self.registry.is_user_defined_class(owner) {
            return true;
        }
        // Pull stdlib / lazy `.rbi` / external `.rbs` for the owner, then accept it only if it carries real declarations.
        // A speculative `Foo.new` for an undefined constant leaves an *empty* class stub with no source location, methods, superclass or mixins;
        self.ensure_external_class(owner);
        self.ensure_stdlib_class(owner);
        self.registry
            .class_data_for(owner)
            .is_some_and(crate::registry::ClassData::has_type_substance)
    }

    fn receiver_defines_method_missing(&mut self, class_name: &str) -> bool {
        self.ensure_class_available(class_name);
        let mut stack = vec![class_name.trim_scope_prefix().to_string()];
        let mut seen = BTreeSet::new();
        while let Some(current) = stack.pop() {
            if seen.len() > 64 || !seen.insert(current.clone()) {
                continue;
            }
            if matches!(current.as_str(), "Object" | "BasicObject" | "Kernel") {
                continue;
            }
            if self.registry.has_method_named(&current, "method_missing") {
                return true;
            }
            if let Some(data) = self.registry.class_data_for(&current) {
                for mixin in &data.mixins {
                    stack.push(mixin.module_name.trim_scope_prefix().to_string());
                }
            }
            if let Some(superclass) = self.registry.get_superclass(&current) {
                stack.push(superclass.to_string());
            }
        }
        false
    }

    fn unresolved_method_matches_snapshot_name(
        unresolved_method: &str,
        snapshot_name: &str,
    ) -> bool {
        unresolved_method
            .rsplit_once('#')
            .is_some_and(|(_, method)| method == snapshot_name)
    }

    fn module_call_resolvable_via_includers(
        &mut self,
        unresolved_method: &str,
        method_name: &str,
    ) -> bool {
        let Some((owner, _)) = unresolved_method.rsplit_once('#') else {
            return false;
        };
        let owner = owner.trim_scope_prefix();

        let owner_is_module = self
            .registry
            .class_data_for(owner)
            .is_some_and(|data| data.is_module)
            || self
                .external_rbs
                .is_some_and(|w| w.class_data_for(owner).is_some_and(|data| data.is_module));
        if !owner_is_module {
            return false;
        }

        let mut includers: Vec<(String, bool)> = Vec::new();
        self.collect_module_includers(owner, false, &mut includers);
        if Self::registry_module_is_concern(&self.registry, owner)
            || self
                .external_rbs
                .is_some_and(|registry| Self::registry_module_is_concern(registry, owner))
        {
            self.collect_module_includers(owner, true, &mut includers);
        }
        if let Some(enclosing) = owner.strip_suffix("::ClassMethods") {
            self.collect_module_includers(enclosing, true, &mut includers);
        }

        // A module with no static mixin edges has an unknown runtime host, so don't declare it missing.
        if includers.is_empty() {
            crate::diagnostics::record_gating_suppression(
                crate::diagnostics::GatingReason::RuntimeMixinHost,
            );
            return true;
        }

        for (includer, prefer_singleton) in includers.iter().take(32) {
            if includer.as_str() == owner {
                continue;
            }
            if let Some(workspace) = self.external_rbs
                && workspace
                    .lookup_method_return_type_with_hint(includer, method_name, *prefer_singleton)
                    .is_some()
            {
                return true;
            }
            // Pull in the includer's inheritance info (e.g. Grape API detection) via lazy merge
            // before querying the local registry / plugins.
            self.ensure_class_available(includer);
            if self
                .registry
                .lookup_method_return_type_with_hint(includer, method_name, *prefer_singleton)
                .is_some()
            {
                return true;
            }
            let receiver = if *prefer_singleton {
                Type::Singleton(Sym::new(includer.as_str()))
            } else {
                Type::Class(Sym::new(includer.as_str()))
            };
            if self
                .dsl_plugin_method_return(&receiver, method_name)
                .is_some()
            {
                return true;
            }
            // A bare call on a module is evaluated against the includer's surface; if that surface is unknowable, don't declare it missing.
            self.ensure_class_available_with_ancestors(includer, 0);
            let generated = self.lazy_rbi_loader.is_some();
            let complete = if *prefer_singleton {
                self.registry
                    .singleton_method_surface_knowledge_complete(includer, generated)
            } else {
                self.registry
                    .method_surface_knowledge_complete(includer, generated)
            };
            if !complete {
                crate::diagnostics::record_gating_suppression(
                    crate::diagnostics::GatingReason::IncompleteAncestors,
                );
                return true;
            }
            if self.includer_has_opaque_mixin_hook(includer) {
                crate::diagnostics::record_gating_suppression(
                    crate::diagnostics::GatingReason::IncompleteAncestors,
                );
                return true;
            }
        }
        false
    }

    fn registry_module_is_concern(registry: &TypeRegistry, module_name: &str) -> bool {
        registry.class_data_for(module_name).is_some_and(|data| {
            data.mixins.iter().any(|mixin| {
                mixin.kind == MixinKind::Extend
                    && mixin.module_name.trim_scope_prefix() == "ActiveSupport::Concern"
            })
        })
    }

    fn includer_has_opaque_mixin_hook(&mut self, includer: &str) -> bool {
        let Some(data) = self.registry.class_data_for(includer) else {
            return false;
        };
        let mixin_names: Vec<String> = data
            .mixins
            .iter()
            .map(|m| m.module_name.as_ref().to_string())
            .collect();
        for name in mixin_names {
            let fqn = self.registry.resolve_scoped_class_ref(includer, &name);
            self.ensure_class_available(&fqn);
            if self.registry.is_user_defined_class(&fqn) {
                continue;
            }
            if ["included", "extended", "prepended"]
                .iter()
                .any(|hook| self.registry.has_method_variant(&fqn, hook, true))
            {
                return true;
            }
        }
        false
    }

    fn collect_module_includers(
        &self,
        module_name: &str,
        prefer_singleton: bool,
        out: &mut Vec<(String, bool)>,
    ) {
        if self
            .registry
            .class_data_for(module_name)
            .is_some_and(|data| data.is_module)
        {
            out.extend(
                self.registry
                    .includers_of(module_name)
                    .iter()
                    .map(|name| (name.to_string(), prefer_singleton)),
            );
        }
        if let Some(workspace) = self.external_rbs
            && workspace
                .class_data_for(module_name)
                .is_some_and(|data| data.is_module)
        {
            out.extend(
                workspace
                    .includers_of(module_name)
                    .iter()
                    .map(|name| (name.to_string(), prefer_singleton)),
            );
        }
    }

    fn is_known_class_body_dsl_unresolved_call(
        snapshot: &HoverSnapshot,
        unresolved_method: &str,
    ) -> bool {
        known_class_body_dsl_method(&snapshot.name)
            && Self::is_class_body_self_call(snapshot, unresolved_method)
    }

    fn is_class_body_self_call(snapshot: &HoverSnapshot, unresolved_method: &str) -> bool {
        if snapshot.method_context.is_some() {
            return false;
        }
        unresolved_method
            .rsplit_once('#')
            .is_some_and(|(owner, _)| {
                owner.trim_scope_prefix() == snapshot.class_context.trim_scope_prefix()
            })
    }

    fn resolve_type_for_hover(
        &mut self,
        ty: &Type,
        class_context: &str,
        method_context: Option<&str>,
    ) -> Type {
        self.resolve_type_for_hover_with_context(ty, class_context, method_context, false, None)
    }

    #[cfg(test)]
    fn resolve_type_for_hover_with_dispatch(
        &mut self,
        ty: &Type,
        class_context: &str,
        method_context: Option<&str>,
        singleton_dispatch: bool,
    ) -> Type {
        self.resolve_type_for_hover_with_context(
            ty,
            class_context,
            method_context,
            singleton_dispatch,
            Some(false),
        )
    }

    fn resolve_type_for_snapshot(
        &mut self,
        ty: &Type,
        snapshot: &HoverSnapshot,
        singleton_dispatch: bool,
    ) -> Type {
        self.resolve_type_for_hover_with_context(
            ty,
            &snapshot.class_context,
            snapshot.method_context.as_deref(),
            singleton_dispatch,
            snapshot.method_context_singleton_dispatch,
        )
    }

    fn resolve_type_for_hover_with_context(
        &mut self,
        ty: &Type,
        class_context: &str,
        method_context: Option<&str>,
        singleton_dispatch: bool,
        method_context_singleton_dispatch: Option<bool>,
    ) -> Type {
        match ty {
            Type::ParamRef(idx) => self.resolve_param_ref_for_hover(
                class_context,
                method_context,
                *idx,
                method_context_singleton_dispatch,
            ),
            Type::KeywordParamRef(name) => self.resolve_keyword_param_ref_for_hover(
                class_context,
                method_context,
                name,
                method_context_singleton_dispatch,
            ),
            Type::IvarRef(ivar_name) => self.registry.resolve_deferred_refs_for_context(
                class_context,
                singleton_dispatch,
                &Type::IvarRef(*ivar_name),
            ),
            Type::GlobalVariableRef(name) => self.registry.resolve_deferred_refs_for_context(
                class_context,
                false,
                &Type::GlobalVariableRef(*name),
            ),
            Type::MethodReturnRef(ref_class, method_name) => {
                self.resolve_hover_method_return(ref_class, method_name, singleton_dispatch)
            }
            Type::BlockCallRef(call, _) if !self.registry.call_reads_own_block(call) => self
                .resolve_type_for_hover_with_context(
                    call,
                    class_context,
                    method_context,
                    singleton_dispatch,
                    method_context_singleton_dispatch,
                ),
            Type::BlockCallRef(..) => self.registry.resolve_deferred_refs_for_context(
                class_context,
                singleton_dispatch,
                ty,
            ),
            Type::ReceiverMethodRef(..) if ty.module_self_class_owner().is_some() => self
                .registry
                .resolve_deferred_refs_for_context(class_context, false, ty),
            Type::ReceiverMethodRef(receiver_type, method_name) => {
                let resolved_receiver = self.resolve_type_for_hover_with_context(
                    receiver_type,
                    class_context,
                    method_context,
                    singleton_dispatch,
                    method_context_singleton_dispatch,
                );
                if method_name == "each" {
                    return resolved_receiver;
                }
                let lookup_receiver = if Self::contains_nil(&resolved_receiver) {
                    Self::remove_nil(&resolved_receiver)
                } else {
                    resolved_receiver.clone()
                };
                let class_name = TypeRegistry::type_to_class_name_pub(&lookup_receiver);
                if let Some(cls) = class_name {
                    let prefer_singleton = matches!(lookup_receiver, Type::Singleton(_));
                    // A reference does not keep the call's arguments, so it cannot pick among
                    // overloads that each need one.
                    if self.registry.return_needs_unknown_arguments(
                        &cls,
                        method_name,
                        prefer_singleton,
                    ) {
                        return Type::Untyped;
                    }
                    self.resolve_hover_method_return(&cls, method_name, prefer_singleton)
                } else {
                    Type::Untyped
                }
            }
            Type::DeferredSafeNavigation(receiver_type, result_type) => {
                Type::resolve_safe_navigation(receiver_type, result_type, |part| {
                    self.resolve_type_for_hover_with_context(
                        part,
                        class_context,
                        method_context,
                        singleton_dispatch,
                        method_context_singleton_dispatch,
                    )
                })
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| {
                        self.resolve_type_for_hover_with_context(
                            t,
                            class_context,
                            method_context,
                            singleton_dispatch,
                            method_context_singleton_dispatch,
                        )
                    })
                    .collect();
                Type::from_type_vec_preserve_untyped(resolved)
            }
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(self.resolve_type_for_hover_with_context(
                    inner,
                    class_context,
                    method_context,
                    singleton_dispatch,
                    method_context_singleton_dispatch,
                ))))
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => {
                let resolved_inner = self.resolve_type_for_hover_with_context(
                    inner,
                    class_context,
                    method_context,
                    singleton_dispatch,
                    method_context_singleton_dispatch,
                );
                let projected = match ty {
                    Type::TruthyProjection(_) => Type::project_truthy(&resolved_inner),
                    Type::FalsyProjection(_) => Type::project_falsy(&resolved_inner),
                    Type::NonNilProjection(_) => Some(Type::project_non_nil(&resolved_inner)),
                    Type::OrWriteReader(_) => Type::settle_or_write_reader(&resolved_inner),
                    _ => unreachable!(),
                };
                // An ivar resolves to its stored value, which can itself be a reference; the
                // projection of that reference resolves one step further.
                match projected {
                    Some(projected)
                        if projected != *ty && Self::type_contains_hover_ref(&projected) =>
                    {
                        self.registry.resolve_deferred_refs_for_context(
                            class_context,
                            singleton_dispatch,
                            &projected,
                        )
                    }
                    projected => projected.unwrap_or(Type::Bot),
                }
            }
            Type::Tuple(_)
            | Type::Intersection(_)
            | Type::Generic { .. }
            | Type::Hash(..)
            | Type::Record(_)
                if Self::type_contains_hover_ref(ty) =>
            {
                ty.map_children(|child| {
                    self.resolve_type_for_hover_with_context(
                        child,
                        class_context,
                        method_context,
                        singleton_dispatch,
                        method_context_singleton_dispatch,
                    )
                })
            }
            _ => ty.clone(),
        }
    }

    fn resolve_param_ref_for_hover(
        &mut self,
        class_name: &str,
        method_name: Option<&str>,
        idx: usize,
        method_context_singleton_dispatch: Option<bool>,
    ) -> Type {
        self.ensure_class_available(class_name);
        let Some(method_name) = method_name else {
            return Type::Todo;
        };
        let Some(is_singleton) = method_context_singleton_dispatch else {
            return Type::Todo;
        };
        let current = self
            .registry
            .lookup_method_sig_for_dispatch(class_name, method_name, is_singleton)
            .and_then(|sig| sig.params.get(idx).map(|param| param.param_type.widen()))
            .unwrap_or(Type::Todo);
        let Some(external) = self.external_rbs else {
            return current;
        };
        let candidate = external
            .lookup_method_sig_for_dispatch(class_name, method_name, is_singleton)
            .and_then(|sig| sig.params.get(idx).map(|param| param.param_type.widen()))
            .unwrap_or(Type::Todo);
        Self::choose_richer_hover_type(current, candidate)
    }

    fn resolve_keyword_param_ref_for_hover(
        &mut self,
        class_name: &str,
        method_name: Option<&str>,
        kw_name: &str,
        method_context_singleton_dispatch: Option<bool>,
    ) -> Type {
        self.ensure_class_available(class_name);
        let Some(method_name) = method_name else {
            return Type::Todo;
        };
        let Some(is_singleton) = method_context_singleton_dispatch else {
            return Type::Todo;
        };
        let current = self
            .registry
            .lookup_method_sig_for_dispatch(class_name, method_name, is_singleton)
            .and_then(|sig| {
                sig.params
                    .iter()
                    .find(|param| param.name == kw_name)
                    .map(|param| param.param_type.widen())
            })
            .unwrap_or(Type::Todo);
        let Some(external) = self.external_rbs else {
            return current;
        };
        let candidate = external
            .lookup_method_sig_for_dispatch(class_name, method_name, is_singleton)
            .and_then(|sig| {
                sig.params
                    .iter()
                    .find(|param| param.name == kw_name)
                    .map(|param| param.param_type.widen())
            })
            .unwrap_or(Type::Todo);
        Self::choose_richer_hover_type(current, candidate)
    }

    fn resolve_hover_method_return(
        &mut self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Type {
        self.resolve_hover_method_return_opt(class_name, method_name, prefer_singleton)
            .unwrap_or(Type::Untyped)
    }

    fn resolve_hover_method_return_opt(
        &mut self,
        class_name: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Option<Type> {
        let class_name = class_name.trim_scope_prefix();
        self.preload_hover_lookup_hierarchy(class_name);
        let lookup_receiver_type = if prefer_singleton {
            Type::Singleton(Sym::new(class_name))
        } else {
            Type::Class(Sym::new(class_name))
        };
        if let Some(ty) = self.synthetic_i18n_method_return(&lookup_receiver_type, method_name) {
            return Some(ty);
        }
        if let Some(ty) =
            self.synthetic_rails_singleton_method_return(&lookup_receiver_type, method_name)
        {
            return Some(ty);
        }
        if let Some(ty) =
            self.synthetic_rails_configuration_method_return(&lookup_receiver_type, method_name)
        {
            return Some(ty);
        }
        if let Some(ty) = self
            .synthetic_active_support_cache_store_method_return(&lookup_receiver_type, method_name)
        {
            return Some(ty);
        }
        if let Some(ty) = self
            .synthetic_action_controller_helper_method_return(&lookup_receiver_type, method_name)
        {
            return Some(ty);
        }
        if let Some(ty) =
            self.synthetic_action_dispatch_request_method_return(&lookup_receiver_type, method_name)
        {
            return Some(ty);
        }
        if !prefer_singleton {
            if let Some(ty) =
                self.synthetic_action_controller_method_return(&lookup_receiver_type, method_name)
            {
                return Some(ty);
            }
            if let Some(ty) =
                self.synthetic_active_support_hash_method_return(&lookup_receiver_type, method_name)
            {
                return Some(ty);
            }
            if let Some(ty) = self
                .synthetic_active_support_duration_method_return(&lookup_receiver_type, method_name)
            {
                return Some(ty);
            }
        }
        if let Some(ty) = self.registry.lookup_method_return_type_with_hint(
            class_name,
            method_name,
            prefer_singleton,
        ) {
            if ty == Type::Untyped
                && let Some(reader_ty) = self.resolve_attr_reader_with_external(
                    class_name,
                    method_name,
                    prefer_singleton,
                )
            {
                return Some(reader_ty);
            }
            return Some(ty);
        }
        if let Some(external) = self.external_rbs
            && let Some(ty) =
                external.lookup_method_return_type_via_including_classes(class_name, method_name)
        {
            return Some(ty);
        }
        if !prefer_singleton
            && self.rails_feature_enabled()
            && class_name == "String"
            && crate::rails::RAILS_STRING_RETURNING_METHODS.contains(&method_name)
        {
            return Some(Type::String);
        }
        None
    }

    fn method_call_is_discoverable(&mut self, ty: &Type, singleton_dispatch: bool) -> bool {
        match ty {
            Type::BlockCallRef(call, _) => {
                self.method_call_is_discoverable(call, singleton_dispatch)
            }
            Type::MethodReturnRef(class, method) => {
                Self::is_universal_object_method_for_diagnostics(method)
                    || self
                        .resolve_hover_method_return_opt(class, method, singleton_dispatch)
                        .is_some()
            }
            Type::ReceiverMethodRef(receiver, method) => {
                if Self::is_universal_object_method_for_diagnostics(method) {
                    return true;
                }
                let receiver_class = match receiver.as_ref() {
                    Type::Class(name) | Type::Singleton(name) => *name,
                    _ => return false,
                };
                let prefer_singleton = matches!(receiver.as_ref(), Type::Singleton(_));
                self.resolve_hover_method_return_opt(&receiver_class, method, prefer_singleton)
                    .is_some()
            }
            Type::DeferredSafeNavigation(receiver, result) => self.method_call_is_discoverable(
                &result.with_safe_navigation_receiver(receiver),
                singleton_dispatch,
            ),
            _ => false,
        }
    }

    fn constructor_base_declares_method(&mut self, receiver: &Type, method_name: &str) -> bool {
        let Type::Class(class_name) = receiver else {
            return false;
        };
        self.registry
            .constructor_base_class(class_name)
            .is_some_and(|base| self.class_declares_method(base, method_name))
    }

    fn any_subclass_defines_method(&self, class_name: &str, method_name: &str) -> bool {
        self.registry
            .subclass_defines_method(class_name, method_name)
            || self
                .external_rbs
                .is_some_and(|registry| registry.subclass_defines_method(class_name, method_name))
    }

    fn class_declares_method(&mut self, class_name: &str, method_name: &str) -> bool {
        self.ensure_class_available_with_ancestors(class_name, 0);
        self.registry
            .first_method_call_owner_cached(class_name, method_name, false)
            .is_some()
    }

    fn method_lookup_receiver_type(&self, receiver: &Type) -> Type {
        match receiver {
            // Inference represents string instances as String/LiteralString. A resolved
            // deferred receiver may instead be Class("String"), so use the same shape
            // when consulting inference's synthetic method tables.
            Type::Class(name) if name.as_str() == "String" => Type::String,
            _ => receiver.clone(),
        }
    }

    fn is_universal_object_method_for_diagnostics(method_name: &str) -> bool {
        matches!(
            method_name,
            "__id__"
                | "class"
                | "equal?"
                | "eql?"
                | "frozen?"
                | "hash"
                | "inspect"
                | "instance_of?"
                | "is_a?"
                | "itself"
                | "kind_of?"
                | "method"
                | "methods"
                | "nil?"
                | "object_id"
                | "private_methods"
                | "protected_methods"
                | "public_method"
                | "public_methods"
                | "respond_to?"
                | "tap"
                | "then"
                | "to_s"
                | "yield_self"
        )
    }

    fn resolve_block_param_hover_from_source(
        &mut self,
        source: &str,
        byte_offset: usize,
    ) -> Option<crate::parser::HoverResult> {
        let bytes = source.as_bytes();
        let line_start = bytes[..byte_offset]
            .iter()
            .rposition(|b| *b == b'\n')
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let line_end = bytes[byte_offset..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|idx| byte_offset + idx)
            .unwrap_or(bytes.len());
        let line = &source[line_start..line_end];

        let rel_offset = byte_offset.checked_sub(line_start)?;
        let open_rel = line[..rel_offset].rfind('|')?;
        let close_rel = line[open_rel + 1..].find('|')? + open_rel + 1;
        if !(open_rel < rel_offset && rel_offset < close_rel) {
            return None;
        }

        let inner = &line[open_rel + 1..close_rel];
        let mut search_from = 0usize;
        let mut selected: Option<(usize, String)> = None;
        for (index, raw_part) in inner.split(',').enumerate() {
            let trimmed = raw_part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let rel = inner[search_from..].find(trimmed)?;
            let start = line_start + open_rel + 1 + search_from + rel;
            let end = start + trimmed.len();
            if byte_offset >= start && byte_offset < end {
                selected = Some((index, trimmed.to_string()));
                break;
            }
            search_from += rel + trimmed.len();
        }
        let (param_index, name) = selected?;

        let prefix = line[..open_rel].trim_end();
        let call_prefix = prefix.strip_suffix("do").unwrap_or(prefix).trim_end();
        let method_dot = call_prefix.rfind('.')?;
        let method_name = call_prefix[method_dot + 1..].trim();
        let receiver_prefix = &call_prefix[..method_dot];
        let receiver_end = receiver_prefix.len();
        let receiver_start = receiver_prefix[..receiver_end]
            .char_indices()
            .rev()
            .find(|(_, ch)| !(*ch == '_' || ch.is_ascii_alphanumeric()))
            .map(|(idx, ch)| idx + ch.len_utf8())
            .unwrap_or(0);
        let receiver_offset = line_start + receiver_start;

        let receiver_snap = self.find_best_snapshot(receiver_offset)?.clone();
        let receiver_target = receiver_snap.target.clone();
        let receiver_ty = match receiver_target {
            HoverTarget::Value(ty) => self.resolve_type_for_snapshot(&ty, &receiver_snap, false),
            HoverTarget::MethodCall {
                receiver_type,
                result_type,
                singleton_dispatch,
                ..
            } => {
                let _ = receiver_type;
                self.resolve_type_for_snapshot(&result_type, &receiver_snap, singleton_dispatch)
            }
            HoverTarget::MethodDefinition { .. } => return None,
        };

        let ty = match (method_name, param_index) {
            ("each" | "map" | "select" | "filter" | "reject" | "filter_map", 0) => {
                Self::extract_element_type(&receiver_ty)
            }
            ("each_with_index", 0) => Self::extract_element_type(&receiver_ty),
            ("each_with_index", 1) => Type::Integer,
            ("tap" | "then" | "yield_self", 0) => receiver_ty,
            _ => return None,
        };

        Some(crate::parser::HoverResult {
            name,
            ty,
            display_rbs: None,
            type_params: Vec::new(),
            can_enrich_from_workspace: false,
            unresolved_method: None,
        })
    }

    fn resolve_token_hover_from_source(
        &mut self,
        source: &str,
        byte_offset: usize,
    ) -> Option<crate::parser::HoverResult> {
        let bytes = source.as_bytes();
        if Self::is_double_colon_delimiter_at(bytes, byte_offset) {
            return None;
        }
        let (start, end) = Self::token_range_at(bytes, byte_offset)?;
        let raw = source.get(start..end)?;
        let name = raw.trim_end_matches(':').to_string();
        if name.is_empty() {
            return None;
        }

        if let Some(result) = self.resolve_named_snapshot_hover(&name, byte_offset) {
            return Some(result);
        }

        let ty = Self::infer_token_hover_type(&name);
        Some(crate::parser::HoverResult {
            name: name.clone(),
            ty,
            display_rbs: None,
            type_params: Vec::new(),
            can_enrich_from_workspace: false,
            unresolved_method: None,
        })
    }

    fn resolve_named_snapshot_hover(
        &mut self,
        name: &str,
        byte_offset: usize,
    ) -> Option<crate::parser::HoverResult> {
        let snap = self
            .var_snapshots
            .iter()
            .filter(|snap| snap.name == name && matches!(snap.target, HoverTarget::Value(_)))
            .min_by_key(|snap| {
                let distance = if byte_offset < snap.start {
                    snap.start - byte_offset
                } else if byte_offset >= snap.end {
                    byte_offset.saturating_sub(snap.end)
                } else {
                    0
                };
                (distance, byte_offset.abs_diff(snap.start))
            })?
            .clone();
        let raw_target = match &snap.target {
            HoverTarget::Value(ty) => ty.clone(),
            _ => return None,
        };
        let can_enrich_from_workspace = Self::hover_value_may_gain_from_workspace(&raw_target);
        let resolved = self.resolve_type_for_snapshot(&raw_target, &snap, false);
        let type_params = self.resolve_hover_type_params(&resolved);
        let unresolved = if matches!(resolved, Type::Untyped | Type::Todo) {
            Self::describe_unresolved_ref(&raw_target)
        } else {
            None
        };
        Some(crate::parser::HoverResult {
            name: snap.name,
            ty: resolved,
            display_rbs: None,
            type_params,
            can_enrich_from_workspace,
            unresolved_method: unresolved,
        })
    }

    fn is_double_colon_delimiter_at(bytes: &[u8], byte_offset: usize) -> bool {
        bytes.get(byte_offset).is_some_and(|byte| {
            *byte == b':'
                && (bytes.get(byte_offset + 1) == Some(&b':')
                    || byte_offset
                        .checked_sub(1)
                        .is_some_and(|offset| bytes.get(offset) == Some(&b':')))
        })
    }

    fn token_range_at(bytes: &[u8], byte_offset: usize) -> Option<(usize, usize)> {
        if bytes.is_empty() {
            return None;
        }

        let mut idx = byte_offset.min(bytes.len().saturating_sub(1));
        if !Self::is_hover_token_byte(bytes[idx]) {
            if idx > 0 && Self::is_hover_token_byte(bytes[idx - 1]) {
                idx -= 1;
            } else {
                return None;
            }
        }

        let mut start = idx;
        while start > 0 && Self::is_hover_token_byte(bytes[start - 1]) {
            start -= 1;
        }

        let mut end = idx + 1;
        while end < bytes.len() && Self::is_hover_token_byte(bytes[end]) {
            end += 1;
        }

        Some((start, end))
    }

    fn is_hover_token_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'?' | b'!' | b'@' | b'$' | b':')
    }

    fn infer_token_hover_type(token: &str) -> Type {
        match token {
            "true" => Type::True,
            "false" => Type::False,
            "nil" => Type::Nil,
            "self" => Type::SelfType,
            _ if token.starts_with(':') && token.len() > 1 => {
                Type::LiteralSymbol(Sym::new(&token[1..]))
            }
            _ if token.chars().all(|ch| ch.is_ascii_digit()) => token
                .parse::<i64>()
                .map(Type::LiteralInteger)
                .unwrap_or(Type::Todo),
            _ => Type::Todo,
        }
    }

    fn resolve_hover_type_params(&mut self, ty: &Type) -> Vec<(String, Type)> {
        let Some(class_name) = Self::hover_type_param_class_name(ty) else {
            return Vec::new();
        };
        self.ensure_class_available(&class_name);
        let type_args = Self::extract_type_args(ty);
        self.class_type_param_pairs_from_args(&class_name, &type_args)
    }

    fn hover_type_param_class_name(ty: &Type) -> Option<String> {
        let class_name = TypeRegistry::type_to_class_name_pub(ty)?;
        Some(
            class_name
                .split_once('[')
                .map(|(bare, _)| bare)
                .unwrap_or(class_name.as_str())
                .to_string(),
        )
    }

    /// Whether a composite holds a part that `resolve_type_for_hover_with_context` resolves.
    fn type_contains_hover_ref(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_) => true,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_contains_hover_ref)
            }
            Type::Generic { args, .. } => args.iter().any(Self::type_contains_hover_ref),
            Type::Array(Some(inner)) => Self::type_contains_hover_ref(inner),
            Type::Hash(key, value) => key
                .iter()
                .chain(value.iter())
                .any(|part| Self::type_contains_hover_ref(part)),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_hover_ref(&field.value)),
            _ => false,
        }
    }

    fn hover_value_may_gain_from_workspace(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_) | Type::KeywordParamRef(_) => true,
            Type::Array(Some(inner)) => Self::hover_value_may_gain_from_workspace(inner),
            Type::Union(parts) => parts.iter().any(Self::hover_value_may_gain_from_workspace),
            _ => false,
        }
    }

    fn resolve_hover_method_signature(
        &mut self,
        method_name: &str,
        receiver_type: &Type,
        result_type: &Type,
        has_block: bool,
        call_arguments: Option<&HoverCallArguments>,
    ) -> Option<String> {
        let normalized_receiver_type = Self::normalize_receiver_type_for_signature(receiver_type);
        if method_name == "new"
            && let Some(method_sig) = self.resolve_hover_constructor_sig(&normalized_receiver_type)
        {
            return Some(format_hover_inferred_method_sig(method_name, &method_sig));
        }
        if let Some(method_sig) =
            self.synthetic_active_record_method_sig(&normalized_receiver_type, method_name)
        {
            return Some(format_hover_inferred_method_sig(method_name, &method_sig));
        }
        if let Some(overloads) = self.resolve_hover_method_overloads(
            method_name,
            receiver_type,
            result_type,
            has_block,
            call_arguments,
        ) {
            return Some(format_hover_method_sig(method_name, &overloads));
        }

        let method_sig = self.resolve_hover_method_sig(method_name, &normalized_receiver_type)?;
        Some(format_hover_inferred_method_sig(method_name, &method_sig))
    }

    fn resolve_hover_constructor_sig(
        &mut self,
        receiver_type: &Type,
    ) -> Option<crate::types::MethodSig> {
        let receiver_class = TypeRegistry::type_to_class_name_pub(receiver_type)?;
        self.preload_hover_lookup_hierarchy(&receiver_class);
        let mut method_sig = self
            .registry
            .lookup_method_sig(&receiver_class, "initialize")?;
        method_sig.return_type = InferenceEngine::class_name_to_type(&receiver_class);
        Some(method_sig)
    }

    fn resolve_hover_method_sig(
        &mut self,
        method_name: &str,
        receiver_type: &Type,
    ) -> Option<crate::types::MethodSig> {
        if let Some(method_sig) =
            self.synthetic_active_record_method_sig(receiver_type, method_name)
        {
            return Some(method_sig);
        }
        let receiver_class = TypeRegistry::type_to_class_name_pub(receiver_type)?;
        self.preload_hover_lookup_hierarchy(&receiver_class);
        let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
        self.registry
            .lookup_method_sig_with_hint(&receiver_class, method_name, prefer_singleton)
    }

    fn resolve_hover_definition_method_sig(
        &mut self,
        method_name: &str,
        owner_type: &Type,
        is_singleton: bool,
    ) -> Option<crate::types::MethodSig> {
        let owner_class = TypeRegistry::type_to_class_name_pub(owner_type)?;
        self.preload_hover_lookup_hierarchy(&owner_class);
        self.registry
            .lookup_method_sig_exact(&owner_class, method_name, is_singleton)
    }

    fn resolve_hover_method_overloads(
        &mut self,
        method_name: &str,
        receiver_type: &Type,
        result_type: &Type,
        has_block: bool,
        call_arguments: Option<&HoverCallArguments>,
    ) -> Option<Vec<HoverOverloadSig>> {
        let receiver_type = &Self::normalize_union_receiver(receiver_type);
        let receiver_class = TypeRegistry::type_to_class_name_pub(receiver_type)?;
        self.preload_hover_lookup_hierarchy(&receiver_class);
        let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
        let mut overloads =
            self.collect_owned_rbs_overloads(&receiver_class, method_name, prefer_singleton, false);
        if overloads.is_empty() {
            overloads = self.collect_owned_rbs_overloads(
                &receiver_class,
                method_name,
                prefer_singleton,
                true,
            );
        }
        if overloads.is_empty() {
            return None;
        }

        let matching: Vec<_> = overloads
            .iter()
            .filter(|overload| {
                Self::hover_overload_accepts_block_shape(
                    &overload.method_type,
                    has_block,
                    call_arguments.and_then(|arguments| arguments.block_shape.as_ref()),
                )
            })
            .cloned()
            .collect();
        let overloads = if matching.is_empty() {
            overloads
        } else {
            matching
        };

        let overloads = if let Some(arguments) = call_arguments {
            let mut relation_cache = HashMap::new();
            let matching: Vec<_> = overloads
                .iter()
                .filter(|overload| {
                    self.hover_overload_accepts_call(
                        &overload.method_type,
                        arguments,
                        receiver_type,
                        &mut relation_cache,
                    )
                })
                .cloned()
                .collect();
            if matching.is_empty() {
                overloads
            } else {
                matching
            }
        } else {
            overloads
        };

        let mut seen = HashSet::new();
        let mut concretized = Vec::with_capacity(overloads.len());
        for overload in &overloads {
            let receiver_type_args = Self::extract_type_args(receiver_type);
            let mut base_type_vars =
                self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
            Self::seed_enumerable_elem_type_var(
                &receiver_class,
                &receiver_type_args,
                &mut base_type_vars,
            );
            let mut type_vars = self.class_type_vars_for_method_owner(
                &receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in &base_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            if !overload.method_type.type_params.is_empty()
                && let Some(arguments) = call_arguments
                && !arguments.has_pos_splat
                && !arguments.has_kwsplat
            {
                self.resolve_method_type_params_from_arg_types(
                    &overload.method_type,
                    &arguments.positional,
                    &arguments.keywords,
                    receiver_type,
                    &mut type_vars,
                );
            }
            if let Some(arguments) = call_arguments
                && let Some(block_return_type) = arguments.block_return_type.as_ref()
                && let Some(block) = overload.method_type.block.as_deref()
            {
                self.resolve_method_type_params_from_block_return(
                    &overload.method_type,
                    &block.function_type.return_type,
                    block_return_type,
                    receiver_type,
                    &mut type_vars,
                );
            }
            self.resolve_hover_type_vars_from_result(
                &overload.method_type,
                result_type,
                receiver_type,
                &mut type_vars,
            );
            let overload =
                self.concretize_hover_overload(&overload.method_type, receiver_type, &type_vars);
            if seen.insert(overload.clone()) {
                concretized.push(overload);
            }
        }
        // The call's inferred result is what CLI / CodeLens print, and can be more precise
        // than the declaration (`[1, "a"].first` is `1`, not `1 | "a"`).
        if let [overload] = concretized.as_mut_slice()
            && Self::is_resolved_hover_type(result_type)
        {
            overload.return_type = result_type.clone();
        }
        Some(concretized)
    }

    fn hover_call_arguments(
        &mut self,
        call_start: usize,
        call_end: usize,
        method_name: &str,
    ) -> Option<HoverCallArguments> {
        let site = self
            .arg_check_sites
            .iter()
            .rev()
            .find(|site| {
                site.call_start == call_start
                    && site.call_end == call_end
                    && site.method_name == method_name
            })?
            .clone();
        let mut positional_slots = vec![None; site.positional_count];
        for arg in site.args.iter().filter(|arg| arg.keyword.is_none()) {
            let Some(index) = arg.positional_index else {
                continue;
            };
            if let Some(slot) = positional_slots.get_mut(index) {
                *slot = Some(self.resolve_type_for_hover_with_context(
                    &arg.ty,
                    &site.class_context,
                    site.method_context.as_deref(),
                    false,
                    site.method_context_singleton_dispatch,
                ));
            }
        }
        let positional: Vec<Type> = if site.has_pos_splat {
            Vec::new()
        } else {
            if positional_slots.iter().any(Option::is_none) {
                return None;
            }
            positional_slots.iter().filter_map(Clone::clone).collect()
        };

        let keywords: HashMap<String, Type> = site
            .args
            .iter()
            .filter_map(|arg| {
                arg.keyword.as_ref().map(|name| {
                    (
                        name.clone(),
                        self.resolve_type_for_hover_with_context(
                            &arg.ty,
                            &site.class_context,
                            site.method_context.as_deref(),
                            false,
                            site.method_context_singleton_dispatch,
                        ),
                    )
                })
            })
            .collect();
        if !site.has_kwsplat && keywords.len() != site.keyword_names.len() {
            return None;
        }

        Some(HoverCallArguments {
            positional,
            positional_slots,
            keywords,
            has_pos_splat: site.has_pos_splat,
            has_kwsplat: site.has_kwsplat,
            block_shape: site.block_shape,
            block_return_type: site.block_return_type,
        })
    }

    pub(super) fn hover_overload_accepts_block_shape(
        method_type: &rbs_ir::MethodType,
        has_block: bool,
        shape: Option<&HoverBlockShape>,
    ) -> bool {
        let accepts_presence = match (has_block, method_type.block.as_deref()) {
            (true, Some(_)) | (false, None) => true,
            (false, Some(block)) => !block.required,
            (true, None) => false,
        };
        if !accepts_presence {
            return false;
        }
        let Some(shape) = shape else {
            return true;
        };
        let Some(block) = method_type.block.as_deref() else {
            return true;
        };

        let source_minimum = shape
            .required_positionals
            .saturating_add(shape.trailing_positionals);
        let candidate_maximum = (!shape.rest_positionals
            && block.function_type.rest_positionals.is_none())
        .then(|| {
            block
                .function_type
                .required_positionals
                .len()
                .saturating_add(block.function_type.optional_positionals.len())
                .saturating_add(block.function_type.trailing_positionals.len())
        });
        let can_destructure_single_tuple = source_minimum >= 2
            && candidate_maximum == Some(1)
            && block.function_type.required_positionals.len() == 1
            && Self::rbs_type_may_destructure_as_block_parameters(
                &block.function_type.required_positionals[0].type_,
            );
        if candidate_maximum
            .is_some_and(|maximum| source_minimum > maximum && !can_destructure_single_tuple)
        {
            return false;
        }

        // A block's required keyword names are part of the call shape: a yield
        // signature without that keyword cannot invoke the source block.
        if shape.required_keywords.iter().any(|name| {
            !block
                .function_type
                .required_keywords
                .iter()
                .chain(block.function_type.optional_keywords.iter())
                .any(|(candidate, _)| candidate.as_str() == name)
                && block.function_type.rest_keywords.is_none()
        }) {
            return false;
        }

        // A source block without `**kwargs` cannot consume a required keyword
        // that it did not declare. This keeps overload selection symmetric for
        // keyword-shaped blocks while still allowing optional yielded keywords
        // to be ignored by the source block.
        if !shape.rest_keywords {
            let declared_keywords: HashSet<&str> = shape
                .required_keywords
                .iter()
                .chain(shape.optional_keywords.iter())
                .map(String::as_str)
                .collect();
            if block
                .function_type
                .required_keywords
                .iter()
                .any(|(name, _)| !declared_keywords.contains(name.as_str()))
            {
                return false;
            }
        }
        true
    }

    fn rbs_type_may_destructure_as_block_parameters(ty: &rbs_ir::RbsType) -> bool {
        match ty {
            // A generic enumerable element may be a tuple at the call site.
            rbs_ir::RbsType::Variable(_) => true,
            rbs_ir::RbsType::Tuple(parts) => parts.len() >= 2,
            rbs_ir::RbsType::Class(name, args) => {
                name.as_str().trim_scope_prefix() == "Array" && !args.is_empty()
            }
            rbs_ir::RbsType::Alias(name, args) => {
                matches!(name.as_str().trim_scope_prefix(), "Array" | "array") && !args.is_empty()
            }
            rbs_ir::RbsType::Union(parts) => parts
                .iter()
                .all(Self::rbs_type_may_destructure_as_block_parameters),
            rbs_ir::RbsType::Optional(inner) => {
                Self::rbs_type_may_destructure_as_block_parameters(inner)
            }
            _ => false,
        }
    }

    fn hover_overload_accepts_call(
        &self,
        method_type: &rbs_ir::MethodType,
        arguments: &HoverCallArguments,
        receiver_type: &Type,
        relation_cache: &mut RbsRelationCache,
    ) -> bool {
        if !arguments.has_pos_splat && !arguments.has_kwsplat {
            return self.rbs_method_type_accepts_call(
                method_type,
                &arguments.positional,
                &arguments.keywords,
                receiver_type,
                relation_cache,
            );
        }

        let ft = &method_type.function_type;
        if arguments.has_pos_splat {
            if !self.hover_partial_positional_call_matches(
                ft,
                &arguments.positional_slots,
                receiver_type,
                relation_cache,
            ) {
                return false;
            }
        } else if !self.rbs_method_type_accepts_positional_call(
            method_type,
            &arguments.positional,
            receiver_type,
            relation_cache,
        ) {
            return false;
        }

        for (keyword, arg_type) in &arguments.keywords {
            let Some(expected) = Self::rbs_keyword_param_type(ft, keyword) else {
                return false;
            };
            if !Self::is_unresolved_call_arg_type(arg_type)
                && !self.rbs_param_type_structurally_matches_with_registry_cached(
                    expected,
                    arg_type,
                    receiver_type,
                    relation_cache,
                )
            {
                return false;
            }
        }
        if !arguments.has_kwsplat
            && ft
                .required_keywords
                .iter()
                .any(|(name, _)| !arguments.keywords.contains_key(name.as_str()))
        {
            return false;
        }
        true
    }

    fn hover_partial_positional_call_matches(
        &self,
        ft: &rbs_ir::FunctionType,
        slots: &[Option<Type>],
        receiver_type: &Type,
        relation_cache: &mut RbsRelationCache,
    ) -> bool {
        let known_indices: Vec<usize> = slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.as_ref().map(|_| index))
            .collect();
        let minimum_count = ft.required_positionals.len() + ft.trailing_positionals.len();
        let maximum_count = if ft.rest_positionals.is_some() {
            None
        } else {
            Some(
                ft.required_positionals.len()
                    + ft.optional_positionals.len()
                    + ft.trailing_positionals.len(),
            )
        };
        let lower_bound = known_indices
            .last()
            .copied()
            .map_or(minimum_count, |index| {
                minimum_count.max(index.saturating_add(1))
            });
        if maximum_count.is_some_and(|maximum| lower_bound > maximum) {
            return false;
        }

        // When a splat appears, trailing RBS parameters depend on the total
        // expanded arity. Check every possible finite arity; with a rest
        // parameter, the prefix plus the known trailing window is sufficient.
        let upper_bound = maximum_count.unwrap_or_else(|| {
            lower_bound
                .max(ft.required_positionals.len())
                .saturating_add(ft.trailing_positionals.len())
                .saturating_add(1)
        });
        let counts = lower_bound..=upper_bound;
        for count in counts {
            if known_indices.iter().all(|index| {
                let Some(expected) = Self::rbs_positional_param_type_for_arg(ft, count, *index)
                else {
                    return false;
                };
                let Some(actual) = slots[*index].as_ref() else {
                    return true;
                };
                Self::is_unresolved_call_arg_type(actual)
                    || self.rbs_param_type_structurally_matches_with_registry_cached(
                        expected,
                        actual,
                        receiver_type,
                        relation_cache,
                    )
            }) {
                return true;
            }
        }
        false
    }

    fn resolve_hover_type_vars_from_result(
        &self,
        method_type: &rbs_ir::MethodType,
        result_type: &Type,
        receiver_type: &Type,
        type_vars: &mut HashMap<String, Type>,
    ) {
        if !Self::is_resolved_hover_type(result_type) {
            return;
        }
        // Vars bound by the receiver or arguments stay as they are; the result only
        // fills the rest (`1.clamp(0, 3)` keeps `A = 0` instead of the whole result).
        let mut from_result = HashMap::new();
        self.resolve_type_variable(
            &method_type.function_type.return_type,
            result_type,
            &mut from_result,
        );
        for (name, ty) in from_result {
            type_vars.entry(name).or_insert(ty);
        }
        self.fill_unresolved_method_type_vars_from_upper_bounds(
            method_type,
            receiver_type,
            type_vars,
        );
        self.retain_method_type_vars_satisfying_bounds(method_type, receiver_type, type_vars);
    }

    fn is_resolved_hover_type(ty: &Type) -> bool {
        if !Self::is_concrete(ty) || Self::type_needs_backward_propagation(ty) {
            return false;
        }
        match ty {
            Type::Untyped | Type::Todo | Type::Top | Type::BlockReturnRef => false,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().all(Self::is_resolved_hover_type)
            }
            Type::Array(Some(inner)) => Self::is_resolved_hover_type(inner),
            Type::Hash(Some(key), Some(value)) => {
                Self::is_resolved_hover_type(key) && Self::is_resolved_hover_type(value)
            }
            Type::Hash(Some(key), None) => Self::is_resolved_hover_type(key),
            Type::Hash(None, Some(value)) => Self::is_resolved_hover_type(value),
            Type::Tuple(parts) => parts.iter().all(Self::is_resolved_hover_type),
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::is_resolved_hover_type(&field.value)),
            Type::Proc(proc_type) => Self::is_resolved_hover_type(&proc_type.return_type),
            Type::Generic { args, .. } => args.iter().all(Self::is_resolved_hover_type),
            Type::PatternIndexRef(..)
            | Type::PatternRestRef(..)
            | Type::PatternTrailingRef(..)
            | Type::BlockYieldRef(..)
            | Type::PatternKeyRef(..)
            | Type::PatternKeyRestRef(..)
            | Type::SplatRef(..) => false,
            _ => true,
        }
    }

    fn concretize_hover_overload(
        &self,
        overload: &rbs_ir::MethodType,
        receiver_type: &Type,
        type_vars: &HashMap<String, Type>,
    ) -> HoverOverloadSig {
        HoverOverloadSig {
            params: self.concretize_hover_function_params(
                &overload.function_type,
                receiver_type,
                type_vars,
            ),
            return_type: self.concretize_hover_type(
                &overload.function_type.return_type,
                receiver_type,
                type_vars,
            ),
            block: overload.block.as_ref().map(|block| HoverBlockSig {
                params: self.concretize_hover_function_params(
                    &block.function_type,
                    receiver_type,
                    type_vars,
                ),
                return_type: self.concretize_hover_type(
                    &block.function_type.return_type,
                    receiver_type,
                    type_vars,
                ),
                required: block.required,
            }),
        }
    }

    fn concretize_hover_function_params(
        &self,
        function_type: &rbs_ir::FunctionType,
        receiver_type: &Type,
        type_vars: &HashMap<String, Type>,
    ) -> Vec<Param> {
        let mut params = Vec::new();
        let mut positional_index = 0usize;

        for param in &function_type.required_positionals {
            params.push(Self::build_hover_param(
                param.name,
                positional_index,
                ParamKind::Required,
                &param.type_,
                receiver_type,
                type_vars,
            ));
            positional_index += 1;
        }
        for param in &function_type.optional_positionals {
            params.push(Self::build_hover_param(
                param.name,
                positional_index,
                ParamKind::Optional,
                &param.type_,
                receiver_type,
                type_vars,
            ));
            positional_index += 1;
        }
        if let Some(param) = &function_type.rest_positionals {
            params.push(Self::build_hover_param(
                param.name,
                positional_index,
                ParamKind::Rest,
                &param.type_,
                receiver_type,
                type_vars,
            ));
            positional_index += 1;
        }
        for param in &function_type.trailing_positionals {
            params.push(Self::build_hover_param(
                param.name,
                positional_index,
                ParamKind::Required,
                &param.type_,
                receiver_type,
                type_vars,
            ));
            positional_index += 1;
        }
        for (name, param) in &function_type.required_keywords {
            params.push(Param {
                name: name.to_string(),
                param_type: self.concretize_hover_type(&param.type_, receiver_type, type_vars),
                kind: ParamKind::KeywordRequired,
            });
        }
        for (name, param) in &function_type.optional_keywords {
            params.push(Param {
                name: name.to_string(),
                param_type: self.concretize_hover_type(&param.type_, receiver_type, type_vars),
                kind: ParamKind::KeywordOptional,
            });
        }
        if let Some(param) = &function_type.rest_keywords {
            params.push(Self::build_hover_param(
                param.name,
                positional_index,
                ParamKind::DoubleRest,
                &param.type_,
                receiver_type,
                type_vars,
            ));
        }

        params
    }

    fn build_hover_param(
        name: Option<Sym>,
        positional_index: usize,
        kind: ParamKind,
        rbs_type: &rbs_ir::RbsType,
        receiver_type: &Type,
        type_vars: &HashMap<String, Type>,
    ) -> Param {
        Param {
            name: name
                .map(String::from)
                .unwrap_or_else(|| format!("arg{positional_index}")),
            param_type: Self::concretize_hover_type_static(rbs_type, receiver_type, type_vars),
            kind,
        }
    }

    fn concretize_hover_type(
        &self,
        rbs_type: &rbs_ir::RbsType,
        receiver_type: &Type,
        type_vars: &HashMap<String, Type>,
    ) -> Type {
        Self::concretize_hover_type_static(rbs_type, receiver_type, type_vars)
    }

    fn concretize_hover_type_static(
        rbs_type: &rbs_ir::RbsType,
        receiver_type: &Type,
        type_vars: &HashMap<String, Type>,
    ) -> Type {
        if let rbs_ir::RbsType::Class(name, args) = rbs_type {
            let bare = name.strip_prefix("::").unwrap_or(name);
            return match bare {
                "Integer" if args.is_empty() => Type::Integer,
                "Float" if args.is_empty() => Type::Float,
                "String" if args.is_empty() => Type::String,
                "Symbol" if args.is_empty() => Type::Symbol,
                "Array" if args.is_empty() => Type::Array(None),
                "Array" if args.len() == 1 => Type::Array(Some(Box::new(
                    Self::concretize_hover_type_static(&args[0], receiver_type, type_vars),
                ))),
                "Hash" if args.is_empty() => Type::Hash(None, None),
                "Hash" if args.len() == 2 => Type::Hash(
                    Some(Box::new(Self::concretize_hover_type_static(
                        &args[0],
                        receiver_type,
                        type_vars,
                    ))),
                    Some(Box::new(Self::concretize_hover_type_static(
                        &args[1],
                        receiver_type,
                        type_vars,
                    ))),
                ),
                _ if !args.is_empty() => Type::Generic {
                    base: Sym::new(bare),
                    args: args
                        .iter()
                        .map(|arg| {
                            Self::concretize_hover_type_static(arg, receiver_type, type_vars)
                        })
                        .collect(),
                },
                _ => convert_rbs_type(rbs_type),
            };
        }
        let ty = Self::substitute_rbs_type_vars(rbs_type, type_vars);
        Self::resolve_self_type_static(&ty, receiver_type)
    }

    fn resolve_self_type_static(ty: &Type, receiver_type: &Type) -> Type {
        match ty {
            Type::SelfType => receiver_type.clone(),
            Type::InstanceType => Self::rbs_instance_type_for_receiver(receiver_type),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|part| Self::resolve_self_type_static(part, receiver_type))
                    .collect();
                Type::from_type_vec(resolved)
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|part| Self::resolve_self_type_static(part, receiver_type))
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                Self::resolve_self_type_static(inner, receiver_type),
            ))),
            Type::Hash(Some(key), Some(value)) => Type::Hash(
                Some(Box::new(Self::resolve_self_type_static(key, receiver_type))),
                Some(Box::new(Self::resolve_self_type_static(
                    value,
                    receiver_type,
                ))),
            ),
            Type::Hash(Some(key), None) => Type::Hash(
                Some(Box::new(Self::resolve_self_type_static(key, receiver_type))),
                None,
            ),
            Type::Hash(None, Some(value)) => Type::Hash(
                None,
                Some(Box::new(Self::resolve_self_type_static(
                    value,
                    receiver_type,
                ))),
            ),
            Type::Tuple(parts) => Type::Tuple(
                parts
                    .iter()
                    .map(|part| Self::resolve_self_type_static(part, receiver_type))
                    .collect(),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: Self::resolve_self_type_static(&field.value, receiver_type),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    fn normalize_receiver_type_for_signature(receiver_type: &Type) -> Type {
        let normalized = Self::normalize_union_receiver(receiver_type);
        match normalized {
            Type::Tuple(parts) => Type::Array(Some(Box::new(Type::from_type_vec(
                parts.into_iter().map(|part| part.widen()).collect(),
            )))),
            Type::Record(fields) => Type::Hash(
                Some(Box::new(Type::Symbol)),
                Some(Box::new(Type::from_type_vec(
                    fields
                        .into_iter()
                        .map(|field| field.value.widen())
                        .collect(),
                ))),
            ),
            other => other.widen(),
        }
    }

    fn maybe_improve_hover_signature_from_external(
        &self,
        snap: &HoverSnapshot,
        name: &str,
        current: Option<String>,
    ) -> Option<String> {
        let Some(external) = self.external_rbs else {
            return current;
        };
        let candidate = match snap.target {
            HoverTarget::MethodCall {
                ref receiver_type, ..
            } => {
                let receiver_class = TypeRegistry::type_to_class_name_pub(receiver_type)
                    .unwrap_or_else(|| snap.class_context.clone());
                let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
                let Some(sig) = external
                    .lookup_method_sig_for_receiver_with_hint(
                        &receiver_class,
                        name,
                        prefer_singleton,
                    )
                    .or_else(|| external.lookup_method_sig(&snap.class_context, name))
                else {
                    return current;
                };
                format_hover_inferred_method_sig(name, &sig)
            }
            HoverTarget::MethodDefinition { is_singleton, .. } => {
                let Some(sig) =
                    external.lookup_method_sig_exact(&snap.class_context, name, is_singleton)
                else {
                    return current;
                };
                format_hover_callable_type(&sig)
            }
            HoverTarget::Value(_) => return current,
        };
        match current {
            Some(current_display) => {
                if Self::hover_signature_untyped_slots(&candidate)
                    < Self::hover_signature_untyped_slots(&current_display)
                {
                    Some(candidate)
                } else {
                    Some(current_display)
                }
            }
            None => Some(candidate),
        }
    }

    fn maybe_improve_method_definition_sig_from_external(
        &self,
        snap: &HoverSnapshot,
        name: &str,
        is_singleton: bool,
        current: Option<crate::types::MethodSig>,
    ) -> Option<crate::types::MethodSig> {
        let Some(external) = self.external_rbs else {
            return current;
        };
        let candidate = external.lookup_method_sig_exact(&snap.class_context, name, is_singleton);
        match (current, candidate) {
            (Some(current_sig), Some(candidate_sig)) => {
                let candidate_display = format_hover_callable_type(&candidate_sig);
                let current_display = format_hover_callable_type(&current_sig);
                if Self::hover_signature_untyped_slots(&candidate_display)
                    < Self::hover_signature_untyped_slots(&current_display)
                {
                    Some(candidate_sig)
                } else {
                    Some(current_sig)
                }
            }
            (None, Some(candidate_sig)) => Some(candidate_sig),
            (Some(current_sig), None) => Some(current_sig),
            (None, None) => None,
        }
    }

    fn hover_signature_untyped_slots(display: &str) -> usize {
        display
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| {
                let mut count = 0;
                if let Some(arrow_idx) = line.rfind("->") {
                    let (params_part, return_part) = line.split_at(arrow_idx);
                    let return_part = return_part.trim_start_matches("->").trim();
                    if return_part.contains("untyped") {
                        count += 1;
                    }
                    if let (Some(open_idx), Some(close_idx)) =
                        (params_part.find('('), params_part.rfind(')'))
                    {
                        let params = &params_part[open_idx + 1..close_idx];
                        for segment in params.split(',') {
                            let segment = segment.trim();
                            if !segment.is_empty() && segment.contains("untyped") {
                                count += 1;
                            }
                        }
                    } else if params_part.contains("untyped") {
                        count += 1;
                    }
                } else if line.contains("untyped") {
                    count += 1;
                }
                count
            })
            .sum()
    }

    fn choose_richer_hover_type(current: Type, candidate: Type) -> Type {
        if current == candidate {
            return current;
        }
        match (&current, &candidate) {
            (Type::Untyped | Type::Todo, ty) if !matches!(ty, Type::Untyped | Type::Todo) => {
                return candidate;
            }
            (ty, Type::Untyped | Type::Todo) if !matches!(ty, Type::Untyped | Type::Todo) => {
                return current;
            }
            _ => {}
        }

        let current_parts = Self::hover_type_parts(&current);
        let candidate_parts = Self::hover_type_parts(&candidate);
        if candidate_parts != current_parts {
            if candidate_parts.is_superset(&current_parts)
                && candidate_parts.len() > current_parts.len()
            {
                return candidate;
            }
            if current_parts.is_superset(&candidate_parts)
                && current_parts.len() > candidate_parts.len()
            {
                return current;
            }
        }

        if Self::hover_literal_specificity(&candidate) > Self::hover_literal_specificity(&current) {
            candidate
        } else {
            current
        }
    }

    fn hover_type_parts(ty: &Type) -> BTreeSet<String> {
        let mut parts = BTreeSet::new();
        Self::collect_hover_type_parts(ty, &mut parts);
        parts
    }

    fn collect_hover_type_parts(ty: &Type, parts: &mut BTreeSet<String>) {
        match ty {
            Type::Union(inner) => {
                for part in inner {
                    Self::collect_hover_type_parts(part, parts);
                }
            }
            _ => {
                parts.insert(ty.widen().to_string());
            }
        }
    }

    fn hover_literal_specificity(ty: &Type) -> usize {
        match ty {
            Type::LiteralInteger(_)
            | Type::LiteralFloat(_)
            | Type::LiteralString(_)
            | Type::LiteralSymbol(_)
            | Type::True
            | Type::False => 1,
            Type::Union(parts) => parts.iter().map(Self::hover_literal_specificity).sum(),
            _ => 0,
        }
    }

    fn preload_hover_lookup_hierarchy(&mut self, class_name: &str) {
        let mut seen = HashSet::new();
        self.preload_hover_lookup_hierarchy_inner(class_name, &mut seen);
        self.preload_universal_tail();
    }

    pub(crate) fn preload_universal_tail(&mut self) {
        if self.universal_singleton_tail_preloaded {
            return;
        }
        self.universal_singleton_tail_preloaded = true;
        for universal in ["Object", "Kernel", "BasicObject", "Class", "Module"] {
            self.ensure_class_available(universal);
        }
    }

    fn preload_hover_lookup_hierarchy_inner(
        &mut self,
        class_name: &str,
        seen: &mut HashSet<String>,
    ) {
        if !seen.insert(class_name.to_string()) {
            return;
        }
        self.ensure_class_available(class_name);
        let Some(data) = self.registry.class_data_for(class_name).cloned() else {
            return;
        };
        if let Some(superclass) = self.registry.get_superclass(class_name).map(str::to_string) {
            self.preload_hover_lookup_hierarchy_inner(&superclass, seen);
        }
        for mixin in data.mixins {
            let resolved =
                self.resolve_scoped_name_with_external(class_name, mixin.module_name.as_ref());
            self.preload_hover_lookup_hierarchy_inner(&resolved, seen);
        }
    }

    fn resolve_scoped_name_with_external(&self, scope_class: &str, raw_name: &str) -> String {
        // Walk the scope chain looking for a scoped match in either registry before accepting a bare top-level hit.
        // Skip matches that equal `scope_class` itself (a class cannot be its own superclass / mixin).
        let mut scope: &str = scope_class;
        loop {
            if !scope.is_empty() {
                let candidate = crate::sym::join_scope(scope, raw_name);
                if candidate != scope_class {
                    if self.registry.has_class(&candidate) {
                        return candidate;
                    }
                    if let Some(external) = self.external_rbs
                        && external.has_class(&candidate)
                    {
                        return candidate;
                    }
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
        if raw_name != scope_class {
            if self.registry.has_class(raw_name) {
                return raw_name.to_string();
            }
            if let Some(external) = self.external_rbs
                && external.has_class(raw_name)
            {
                return raw_name.to_string();
            }
        }
        raw_name.to_string()
    }
}

#[cfg(test)]
mod arg_compat_tests {
    use super::*;
    use crate::types::MethodOrigin;

    fn engine() -> InferenceEngine<'static> {
        InferenceEngine::new()
    }

    #[test]
    fn hover_ivar_refs_follow_singleton_dispatch_context() {
        let mut e = engine();
        e.registry
            .add_ivar_type("SingletonIvarContext", "@value", Type::Nil);
        e.registry
            .add_singleton_ivar_type("SingletonIvarContext", "@value", Type::String);
        let receiver = Type::IvarRef(Sym::new("@value"));

        assert_eq!(
            e.resolve_type_for_hover_with_dispatch(
                &receiver,
                "SingletonIvarContext",
                Some("read"),
                false,
            ),
            Type::Nil
        );
        assert_eq!(
            e.resolve_type_for_hover_with_dispatch(
                &receiver,
                "SingletonIvarContext",
                Some("read"),
                true,
            ),
            Type::String
        );
    }

    #[test]
    fn registered_alias_is_not_reported_missing_on_union_receiver() {
        let mut e = engine();
        let receiver = Type::Class(Sym::new("FollowRequest"));
        e.registry.mark_user_defined("FollowRequest");
        e.registry.add_method_def(
            "FollowRequest",
            crate::registry::MethodDef {
                name: Sym::new("reject!"),
                param_infos: Vec::new(),
                raw_return_type: Type::MethodReturnRef(
                    Sym::new("FollowRequest"),
                    Sym::new("destroy!"),
                ),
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
        e.registry.record_method_alias(
            "FollowRequest",
            "reject!".to_string(),
            "destroy!".to_string(),
            false,
            None,
        );
        let maybe_receiver = Type::Union(vec![receiver.clone(), Type::Nil]);
        for (start, name) in [(0, "reject!"), (20, "unknown!")] {
            e.var_snapshots.push(HoverSnapshot {
                start,
                end: start + name.len(),
                name: name.to_string(),
                target: HoverTarget::MethodCall {
                    receiver_type: maybe_receiver.clone(),
                    result_type: Type::ReceiverMethodRef(
                        Box::new(maybe_receiver.clone()),
                        Sym::new(name),
                    ),
                    has_block: false,
                    safe_navigation: true,
                    singleton_dispatch: false,
                    respond_to_guards: Vec::new(),
                },
                class_context: "FollowRequest".to_string(),
                method_context: Some("process".to_string()),
                method_context_singleton_dispatch: None,
            });
        }

        let calls = e.unresolved_method_calls_for_snapshots();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.unresolved_method.as_str())
                .collect::<Vec<_>>(),
            ["FollowRequest#unknown!"]
        );
    }

    #[test]
    fn rails_string_extension_is_present_but_unknown_string_method_is_reported() {
        let mut e = engine();
        e.set_rails_mode(true);
        e.registry.mark_user_defined("String");
        e.registry.add_method_def("String", method_def("upcase"));
        e.registry.mark_user_defined("StringSource");
        let mut string_value = method_def("string_value");
        string_value.raw_return_type = Type::Class(Sym::new("String"));
        e.registry.add_method_def("StringSource", string_value);

        let receiver = Type::MethodReturnRef(Sym::new("StringSource"), Sym::new("string_value"));
        for (start, name) in [(0, "underscore"), (20, "not_a_method")] {
            e.var_snapshots.push(HoverSnapshot {
                start,
                end: start + name.len(),
                name: name.to_string(),
                target: HoverTarget::MethodCall {
                    receiver_type: receiver.clone(),
                    result_type: Type::ReceiverMethodRef(
                        Box::new(receiver.clone()),
                        Sym::new(name),
                    ),
                    has_block: false,
                    safe_navigation: false,
                    singleton_dispatch: false,
                    respond_to_guards: Vec::new(),
                },
                class_context: "StringSource".to_string(),
                method_context: Some("call".to_string()),
                method_context_singleton_dispatch: None,
            });
        }

        let calls = e.unresolved_method_calls_for_snapshots();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.unresolved_method.as_str())
                .collect::<Vec<_>>(),
            ["String#not_a_method"]
        );
    }

    #[test]
    fn rails_string_extension_is_not_reported_missing_on_union_member() {
        for (rails_enabled, expected) in [(true, Vec::new()), (false, vec!["String#underscore"])] {
            let mut e = engine();
            e.set_rails_mode(rails_enabled);
            e.registry.mark_user_defined("String");
            e.registry.add_method_def("String", method_def("upcase"));
            e.registry.mark_user_defined("UnderscoreProvider");
            e.registry
                .add_method_def("UnderscoreProvider", method_def("underscore"));

            let receiver = Type::Union(vec![
                Type::Class(Sym::new("String")),
                Type::Class(Sym::new("UnderscoreProvider")),
            ]);
            e.var_snapshots.push(HoverSnapshot {
                start: 0,
                end: "underscore".len(),
                name: "underscore".to_string(),
                target: HoverTarget::MethodCall {
                    receiver_type: receiver.clone(),
                    result_type: Type::ReceiverMethodRef(
                        Box::new(receiver),
                        Sym::new("underscore"),
                    ),
                    has_block: false,
                    safe_navigation: false,
                    singleton_dispatch: false,
                    respond_to_guards: Vec::new(),
                },
                class_context: "UnderscoreProvider".to_string(),
                method_context: Some("call".to_string()),
                method_context_singleton_dispatch: None,
            });

            let calls = e.unresolved_method_calls_for_snapshots();
            assert_eq!(
                calls
                    .iter()
                    .map(|call| call.unresolved_method.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    fn opt(t: Type) -> Type {
        Type::from_type_vec_preserve_untyped(vec![t, Type::Nil])
    }

    #[test]
    fn literal_integer_against_string_is_incompatible() {
        let mut e = engine();
        assert_eq!(
            e.arg_compat(&Type::LiteralInteger(1), &Type::String),
            ArgCompat::No
        );
    }

    #[test]
    fn literal_string_against_string_is_compatible() {
        let mut e = engine();
        assert_eq!(
            e.arg_compat(&Type::LiteralString("x".into()), &Type::String),
            ArgCompat::Yes
        );
    }

    #[test]
    fn optional_accepts_nil_and_inner_but_rejects_other() {
        let mut e = engine();
        assert_eq!(e.arg_compat(&Type::Nil, &opt(Type::String)), ArgCompat::Yes);
        assert_eq!(
            e.arg_compat(&Type::String, &opt(Type::String)),
            ArgCompat::Yes
        );
        assert_eq!(
            e.arg_compat(&Type::Integer, &opt(Type::String)),
            ArgCompat::No
        );
    }

    #[test]
    fn untyped_and_unresolved_stay_unknown() {
        let mut e = engine();
        assert_eq!(
            e.arg_compat(&Type::Untyped, &Type::String),
            ArgCompat::Unknown
        );
        assert_eq!(
            e.arg_compat(&Type::Integer, &Type::Untyped),
            ArgCompat::Unknown
        );
        assert_eq!(
            e.arg_compat(&Type::ParamRef(0), &Type::String),
            ArgCompat::Unknown
        );
    }

    #[test]
    fn actual_union_only_flagged_when_every_member_incompatible() {
        let mut e = engine();
        let mixed = Type::from_type_vec(vec![Type::Integer, Type::String]);
        assert_eq!(e.arg_compat(&mixed, &Type::String), ArgCompat::Unknown);
        let all_bad = Type::from_type_vec(vec![Type::Integer, Type::Float]);
        assert_eq!(e.arg_compat(&all_bad, &Type::String), ArgCompat::No);
        let all_good = Type::from_type_vec(vec![Type::String, Type::LiteralString("x".into())]);
        assert_eq!(e.arg_compat(&all_good, &Type::String), ArgCompat::Yes);
    }

    #[test]
    fn return_union_with_untyped_member_stays_unknown() {
        let mut e = engine();
        let actual = Type::from_type_vec_preserve_untyped(vec![Type::String, Type::Untyped]);

        assert_eq!(
            e.return_type_compat(&actual, &Type::Array(Some(Box::new(Type::Untyped)))),
            ArgCompat::Unknown
        );
    }

    #[test]
    fn return_union_reports_when_a_known_branch_violates_the_contract() {
        let mut e = engine();
        let actual = Type::from_type_vec(vec![Type::String, Type::Integer]);

        assert_eq!(e.return_type_compat(&actual, &Type::String), ArgCompat::No);
    }

    #[test]
    fn exact_literal_param_requires_exact_value() {
        let mut e = engine();
        assert_eq!(
            e.arg_compat(&Type::LiteralInteger(1), &Type::LiteralInteger(1)),
            ArgCompat::Yes
        );
        assert_eq!(
            e.arg_compat(&Type::LiteralInteger(2), &Type::LiteralInteger(1)),
            ArgCompat::No
        );
        // Broadened actual stays unknown (might be the exact value at runtime).
        assert_eq!(
            e.arg_compat(&Type::Integer, &Type::LiteralInteger(1)),
            ArgCompat::Unknown
        );
    }

    #[test]
    fn array_element_mismatch_is_incompatible() {
        let mut e = engine();
        let declared = Type::Array(Some(Box::new(Type::Integer)));
        let bad = Type::Tuple(vec![Type::LiteralString("x".into())]);
        assert_eq!(e.arg_compat(&bad, &declared), ArgCompat::No);
        let good = Type::Tuple(vec![Type::LiteralInteger(1), Type::LiteralInteger(2)]);
        assert_eq!(e.arg_compat(&good, &declared), ArgCompat::Yes);
        // Element-untyped array stays unknown.
        assert_eq!(
            e.arg_compat(&Type::Array(None), &declared),
            ArgCompat::Unknown
        );
    }

    #[test]
    fn literal_bool_param_does_not_reject_other_boolean() {
        let mut e = engine();
        // A `= true` default narrows the param type to literal `true`, but
        // passing `false` / `bool` must not be flagged (it's a boolean param).
        assert_ne!(e.arg_compat(&Type::False, &Type::True), ArgCompat::No);
        assert_ne!(e.arg_compat(&Type::Bool, &Type::True), ArgCompat::No);
        assert_ne!(e.arg_compat(&Type::True, &Type::False), ArgCompat::No);
        assert_eq!(
            e.arg_compat(&Type::LiteralString("x".into()), &Type::True),
            ArgCompat::No
        );
    }

    #[test]
    fn numeric_param_accepts_integer_and_float() {
        let mut e = engine();
        let numeric = Type::Class(crate::types::Sym::new("Numeric"));
        assert_eq!(e.arg_compat(&Type::Integer, &numeric), ArgCompat::Yes);
        assert_eq!(e.arg_compat(&Type::Float, &numeric), ArgCompat::Yes);
        assert_ne!(e.arg_compat(&Type::Integer, &opt(numeric)), ArgCompat::No);
    }

    #[test]
    fn absolute_path_class_name_matches_relative() {
        let mut e = engine();
        let absolute = Type::Class(crate::types::Sym::new("::Foo::Bar"));
        let relative = Type::Class(crate::types::Sym::new("Foo::Bar"));
        assert_eq!(e.arg_compat(&absolute, &relative), ArgCompat::Yes);
        assert_eq!(e.arg_compat(&relative, &absolute), ArgCompat::Yes);
    }

    #[test]
    fn class_objects_match_class_and_module_params() {
        let mut e = engine();
        e.registry.set_is_module("Date", false);
        e.registry.set_is_module("Helpers", true);
        let date = Type::Singleton(crate::types::Sym::new("Date"));
        let helpers = Type::Singleton(crate::types::Sym::new("Helpers"));

        assert_eq!(
            e.arg_compat(&date, &Type::Class(crate::types::Sym::new("Class"))),
            ArgCompat::Yes
        );
        assert_eq!(
            e.arg_compat(&date, &Type::Class(crate::types::Sym::new("Module"))),
            ArgCompat::Yes
        );
        assert_eq!(
            e.arg_compat(&helpers, &Type::Class(crate::types::Sym::new("Module"))),
            ArgCompat::Yes
        );
        assert_eq!(
            e.arg_compat(&helpers, &Type::Class(crate::types::Sym::new("Class"))),
            ArgCompat::No
        );
    }

    fn method_def(name: &str) -> crate::registry::MethodDef {
        crate::registry::MethodDef {
            name: crate::types::Sym::new(name),
            param_infos: Vec::new(),
            raw_return_type: Type::Untyped,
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

    #[test]
    fn declared_class_with_method_missing_is_unknown() {
        // If the declared param type's class has method_missing, we can't statically judge
        // whether actual satisfies that surface, so the result is Unknown rather than No.
        let mut e = engine();
        e.registry
            .add_method_def("MashLike", method_def("method_missing"));
        e.registry.add_method_def("Visitor", method_def("name"));
        let actual = Type::Class(crate::types::Sym::new("Visitor"));
        let declared = Type::Class(crate::types::Sym::new("MashLike"));
        assert_eq!(e.arg_compat(&actual, &declared), ArgCompat::Unknown);
    }

    #[test]
    fn declared_class_without_method_missing_still_rejects() {
        // Contrast: two unrelated known classes without method_missing still yield No as before.
        let mut e = engine();
        e.registry.add_method_def("PlainClass", method_def("foo"));
        e.registry.add_method_def("Visitor", method_def("name"));
        let actual = Type::Class(crate::types::Sym::new("Visitor"));
        let declared = Type::Class(crate::types::Sym::new("PlainClass"));
        assert_eq!(e.arg_compat(&actual, &declared), ArgCompat::No);
    }

    #[test]
    fn timewithzone_actual_accepts_time_declared_under_rails() {
        let mut e = engine();
        e.set_rails_mode(true);
        let actual = Type::Class(crate::types::Sym::new("ActiveSupport::TimeWithZone"));
        let declared = Type::Class(crate::types::Sym::new("Time"));
        assert_eq!(e.arg_compat(&actual, &declared), ArgCompat::Yes);
        assert_ne!(e.arg_compat(&actual, &opt(declared)), ArgCompat::No);
    }

    #[test]
    fn timewithzone_actual_not_forced_yes_without_rails() {
        // Without Rails, this isn't a universal relationship, so don't short-circuit to Yes (Rails-specific duck compatibility is limited to rails_feature). TimeWithZone is then an unknown class, so it stays Unknown.
        let mut e = engine();
        let actual = Type::Class(crate::types::Sym::new("ActiveSupport::TimeWithZone"));
        let declared = Type::Class(crate::types::Sym::new("Time"));
        assert_eq!(e.arg_compat(&actual, &declared), ArgCompat::Unknown);
    }

    fn relation_of(model: &str) -> Type {
        Type::Generic {
            base: crate::types::Sym::new("ActiveRecord::Relation"),
            args: vec![Type::Class(crate::types::Sym::new(model))].into(),
        }
    }

    #[test]
    fn tapioca_private_relation_accepts_inferred_relation_under_rails() {
        let mut e = engine();
        e.set_rails_mode(true);
        // Put `Post::PrivateRelation` and `ActiveRecord::Relation` in the "known but with unmerged ancestry" state (i.e. the resolution contract of the interactive LSP display context). In this state, subtype judgment can't resolve in either direction; before the fix, the nominal check fell through to No and produced a diagnostic (in CLI batch mode, ancestry gets merged and it silently resolves to Unknown instead — this path difference was the symptom behind this roadmap item).
        e.registry
            .add_method_def("Post::PrivateRelation", method_def("where"));
        e.registry
            .add_method_def("ActiveRecord::Relation", method_def("where"));
        let actual = relation_of("Post");
        let declared = Type::Class(crate::types::Sym::new("Post::PrivateRelation"));
        assert_eq!(e.arg_compat(&actual, &declared), ArgCompat::Yes);
        let actual_rel = Type::Class(crate::types::Sym::new("Post::PrivateRelation"));
        let declared_rel = relation_of("Post");
        assert_eq!(e.arg_compat(&actual_rel, &declared_rel), ArgCompat::Yes);
        let declared_base = Type::Class(crate::types::Sym::new("ActiveRecord::Relation"));
        assert_eq!(e.arg_compat(&actual_rel, &declared_base), ArgCompat::Yes);
    }

    #[test]
    fn tapioca_private_relation_not_forced_yes_without_rails() {
        // This naming is Rails-specific, so don't short-circuit when rails is disabled.
        // If PrivateRelation is unknown, it stays Unknown (not No).
        let mut e = engine();
        let actual = relation_of("Post");
        let declared = Type::Class(crate::types::Sym::new("Post::PrivateRelation"));
        assert_ne!(e.arg_compat(&actual, &declared), ArgCompat::Yes);
    }

    #[test]
    fn tapioca_private_relation_different_model_is_not_forced_yes() {
        let mut e = engine();
        e.set_rails_mode(true);
        e.registry
            .add_method_def("Post::PrivateRelation", method_def("where"));
        let actual = relation_of("User");
        let declared = Type::Class(crate::types::Sym::new("Post::PrivateRelation"));
        assert_ne!(e.arg_compat(&actual, &declared), ArgCompat::Yes);
    }

    #[test]
    fn unresolved_type_variable_actual_is_unknown() {
        // Fix 2: an unresolved type variable (a phantom `Type::Class("U")` from an unbound `T.type_parameter(:U)` etc. turned nominal) has an unknown concrete value type, so against a concrete class param it's Unknown rather than No. By contrast, an unrelated actual class with real substance still yields No.
        let mut e = engine();
        e.registry.add_method_def("Target", method_def("call"));
        let type_var = Type::Class(Sym::new("U"));
        let target = Type::Class(Sym::new("Target"));
        assert_eq!(e.arg_compat(&type_var, &target), ArgCompat::Unknown);

        e.registry.add_method_def("RealClass", method_def("x"));
        let real = Type::Class(Sym::new("RealClass"));
        assert_eq!(e.arg_compat(&real, &target), ArgCompat::No);
    }

    #[test]
    fn rbs_structural_liberal_detects_interfaces_and_duck_aliases() {
        let iface = rbs_ir::RbsType::Class(Sym::new("_ToPath"), Box::new([]));
        assert!(InferenceEngine::rbs_type_is_structural_liberal(&iface));

        for alias in ["string", "path", "int", "io", "interned", "encoding"] {
            let ty = rbs_ir::RbsType::Alias(Sym::new(alias), Box::new([]));
            assert!(
                InferenceEngine::rbs_type_is_structural_liberal(&ty),
                "alias `{alias}` should be treated as structural-liberal"
            );
        }

        let union = rbs_ir::RbsType::Union(Box::new([
            rbs_ir::RbsType::Alias(Sym::new("path"), Box::new([])),
            rbs_ir::RbsType::Class(Sym::new("IO"), Box::new([])),
        ]));
        assert!(InferenceEngine::rbs_type_is_structural_liberal(&union));

        assert!(!InferenceEngine::rbs_type_is_structural_liberal(
            &rbs_ir::RbsType::String
        ));
        assert!(!InferenceEngine::rbs_type_is_structural_liberal(
            &rbs_ir::RbsType::Class(Sym::new("String"), Box::new([]))
        ));
        assert!(!InferenceEngine::rbs_type_is_structural_liberal(
            &rbs_ir::RbsType::Alias(Sym::new("real"), Box::new([]))
        ));
    }

    fn alias(name: &str) -> rbs_ir::RbsType {
        rbs_ir::RbsType::Alias(Sym::new(name), Box::new([]))
    }

    fn iface(name: &str) -> rbs_ir::RbsType {
        rbs_ir::RbsType::Class(Sym::new(name), Box::new([]))
    }

    #[test]
    fn rbs_param_compat_pathname_against_path_alias_is_yes() {
        let mut e = engine();
        e.registry.add_method_def("Pathname", method_def("to_path"));
        let actual = Type::Class(Sym::new("Pathname"));
        assert_eq!(e.rbs_param_compat(&actual, &alias("path")), ArgCompat::Yes);
    }

    #[test]
    fn rbs_param_compat_string_against_string_alias_is_yes() {
        // (2) Passing a String to a `string` declaration -> immediate Yes via the nominal member.
        let mut e = engine();
        assert_eq!(
            e.rbs_param_compat(&Type::String, &alias("string")),
            ArgCompat::Yes
        );
    }

    #[test]
    fn rbs_param_compat_surface_complete_class_without_to_path_is_no() {
        let mut e = engine();
        e.registry.add_method_def("Widget", method_def("render"));
        let actual = Type::Class(Sym::new("Widget"));
        assert_eq!(e.rbs_param_compat(&actual, &alias("path")), ArgCompat::No);
    }

    #[test]
    fn rbs_param_compat_method_missing_class_is_unknown() {
        // (4) An actual with method_missing has an incomplete surface, so it's Unknown (silent).
        let mut e = engine();
        e.registry
            .add_method_def("Dynamic", method_def("method_missing"));
        let actual = Type::Class(Sym::new("Dynamic"));
        assert_eq!(
            e.rbs_param_compat(&actual, &alias("path")),
            ArgCompat::Unknown
        );
    }

    #[test]
    fn rbs_param_compat_bare_interface_param_matches_alias_behavior() {
        // (5) A declaration with an interface written directly as the param (`def f: (_ToPath) -> void`)
        //     also gets the same structural judgment as a duck alias.
        let mut e = engine();
        e.registry.add_method_def("Pathish", method_def("to_path"));
        let has = Type::Class(Sym::new("Pathish"));
        assert_eq!(e.rbs_param_compat(&has, &iface("_ToPath")), ArgCompat::Yes);

        e.registry.add_method_def("Plain", method_def("render"));
        let lacks = Type::Class(Sym::new("Plain"));
        assert_eq!(e.rbs_param_compat(&lacks, &iface("_ToPath")), ArgCompat::No);
    }

    #[test]
    fn rbs_param_compat_untyped_actual_is_unknown() {
        // actual doesn't reduce to a concrete class (e.g. Untyped) -> unjudgeable, stays silent.
        let mut e = engine();
        assert_eq!(
            e.rbs_param_compat(&Type::Untyped, &alias("path")),
            ArgCompat::Unknown
        );
    }

    #[test]
    fn rbs_param_compat_symbol_against_interned_is_yes() {
        // `interned` = Symbol | String | _ToStr. Symbol is Yes via the nominal member.
        let mut e = engine();
        assert_eq!(
            e.rbs_param_compat(&Type::Symbol, &alias("interned")),
            ArgCompat::Yes
        );
    }
}
