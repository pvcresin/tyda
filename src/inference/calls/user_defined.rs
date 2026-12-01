//! Calls to methods defined in source.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    /// The definition that a block call dispatches to, when it carries block facts.
    pub(in crate::inference) fn block_dispatch_owner(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> (String, bool) {
        self.registry
            .resolve_method_call_owners(owner_class, method_name, method_is_singleton)
            .into_iter()
            .next()
            .filter(|(owner, is_singleton)| {
                self.registry
                    .lookup_method_block_meta(owner, method_name, *is_singleton)
                    .is_some()
            })
            .map(|(owner, is_singleton)| (owner.to_string(), is_singleton))
            .unwrap_or_else(|| (owner_class.to_string(), method_is_singleton))
    }

    pub(in crate::inference) fn resolve_user_defined_block_param_types(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        depth: usize,
    ) -> Option<Vec<Type>> {
        if depth > 8 {
            crate::guard_stats::hit(crate::guard_stats::Guard::BlockParamDepth);
            return None;
        }
        let (dispatch_owner, method_is_singleton) =
            self.block_dispatch_owner(owner_class, method_name, method_is_singleton);
        let owner_class = dispatch_owner.as_str();
        let method =
            self.registry
                .lookup_method_def(owner_class, method_name, method_is_singleton)?;
        if let Some(meta) =
            self.registry
                .lookup_method_block_meta(owner_class, method_name, method_is_singleton)
        {
            if !meta.yield_param_types.is_empty() {
                return Some(meta.yield_param_types.clone());
            }
            if let Some((forwarded_name, forwarded_singleton)) = &meta.forwarded_block {
                return self.resolve_user_defined_block_param_types(
                    owner_class,
                    forwarded_name,
                    *forwarded_singleton,
                    depth + 1,
                );
            }
            if meta.yields {
                return Some(meta.yield_param_types.clone());
            }
        }
        if !method.rbs_method_types.is_empty() {
            return None;
        }
        None
    }

    pub(in crate::inference) fn substitute_user_defined_block_param_types(
        param_types: Vec<Type>,
        positional_arg_types: &[Type],
        keyword_arg_types: &HashMap<String, Type>,
    ) -> Vec<Type> {
        param_types
            .into_iter()
            .map(|ty| {
                Self::substitute_param_refs_with_keywords(
                    &ty,
                    positional_arg_types,
                    keyword_arg_types,
                )
            })
            .collect()
    }

    pub(in crate::inference) fn user_defined_method_yield_type_for_call(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        positional_arg_types: &[Type],
        keyword_arg_types: &HashMap<String, Type>,
    ) -> Option<Type> {
        let param_types = self.resolve_user_defined_block_param_types(
            owner_class,
            method_name,
            method_is_singleton,
            0,
        )?;
        if param_types.is_empty() {
            return None;
        }
        let param_types = Self::substitute_user_defined_block_param_types(
            param_types,
            positional_arg_types,
            keyword_arg_types,
        );
        Some(Self::enumerator_yielder_emit_type_from_params(param_types))
    }

    fn enumerator_class_base(name: &str) -> Option<&str> {
        let base = Self::class_name_base(name);
        let base = base.strip_prefix("::").unwrap_or(base);
        matches!(base, "Enumerator" | "Enumerator::Lazy").then_some(base)
    }

    pub(in crate::inference) fn refine_enumerator_yield_in_type(
        ty: Type,
        yield_type: &Type,
    ) -> Type {
        match ty {
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| Self::refine_enumerator_yield_in_type(part, yield_type))
                    .collect(),
            ),
            _ => {
                let Some(base) = Self::nominal_base_name(&ty).and_then(Self::enumerator_class_base)
                else {
                    return ty;
                };
                let mut args = Self::extract_type_args(&ty);
                let return_type = if args.len() >= 2 {
                    args.pop().unwrap_or(Type::Untyped)
                } else {
                    Type::Untyped
                };
                Type::Generic {
                    base: Sym::new(base),
                    args: vec![yield_type.clone(), return_type].into(),
                }
            }
        }
    }

    fn refined_enumerator_return_from_type(ty: &Type, yield_type: &Type) -> Option<Type> {
        match ty {
            _ if Self::nominal_base_name(ty)
                .and_then(Self::enumerator_class_base)
                .is_some() =>
            {
                Some(Self::refine_enumerator_yield_in_type(
                    ty.clone(),
                    yield_type,
                ))
            }
            Type::Union(parts) => {
                let refined: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::refined_enumerator_return_from_type(part, yield_type))
                    .collect();
                (!refined.is_empty()).then(|| Type::from_type_vec_preserve_untyped(refined))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_user_defined_no_block_enumerator_call(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        positional_arg_types: &[Type],
        keyword_arg_types: &HashMap<String, Type>,
    ) -> Option<Type> {
        let method =
            self.registry
                .lookup_method_def(owner_class, method_name, method_is_singleton)?;
        let yield_type = self.user_defined_method_yield_type_for_call(
            owner_class,
            method_name,
            method_is_singleton,
            positional_arg_types,
            keyword_arg_types,
        )?;
        Self::refined_enumerator_return_from_type(&method.raw_return_type, &yield_type)
    }

    /// Records the argument types of `f.call(args)` on a proc parameter `f` of the method body
    /// being typed.
    pub(in crate::inference) fn record_proc_param_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if self.proc_param_calls.is_none() {
            return;
        }
        let Some(receiver) = param_flow::plain_proc_call(call_node) else {
            return;
        };
        let Some(read) = receiver.as_local_variable_read_node() else {
            return;
        };
        let name = String::from_utf8_lossy(read.name().as_slice());
        let Some(&Type::ParamRef(index)) = scope.get(name.as_ref()) else {
            return;
        };
        let arg_types: Vec<Type> = call_node
            .arguments()
            .iter()
            .flat_map(|arguments| arguments.arguments().iter())
            .map(|argument| self.infer_node_type(class_name, &argument, parse_result, scope))
            .collect();
        if let Some(calls) = &mut self.proc_param_calls {
            calls.push((index, arg_types));
        }
    }

    /// Joins the calls on each `Called` parameter. A parameter called with different numbers
    /// of arguments is left out.
    pub(in crate::inference) fn merge_proc_param_calls(
        flows: &[(usize, ParamFlow)],
        calls: Vec<(usize, Vec<Type>)>,
    ) -> Vec<(usize, Box<[Type]>)> {
        let mut merged: Vec<(usize, Option<Vec<Vec<Type>>>)> = Vec::new();
        for (index, arg_types) in calls {
            if !flows.contains(&(index, ParamFlow::Called)) {
                continue;
            }
            match merged.iter_mut().find(|(called, _)| *called == index) {
                Some((_, Some(positions))) if positions.len() == arg_types.len() => {
                    for (position, ty) in positions.iter_mut().zip(arg_types) {
                        position.push(ty);
                    }
                }
                Some((_, slot)) => *slot = None,
                None => merged.push((
                    index,
                    Some(arg_types.into_iter().map(|ty| vec![ty]).collect()),
                )),
            }
        }
        merged
            .into_iter()
            .filter_map(|(index, positions)| {
                let arg_types = positions?
                    .into_iter()
                    .map(Type::from_type_vec_preserve_untyped)
                    .collect();
                Some((index, arg_types))
            })
            .collect()
    }

    /// A method rendered with type parameters returns, at each call, the argument types bound
    /// to them, literals included, rather than the union over all callers.
    pub(in crate::inference) fn resolve_user_defined_generic_call(
        &mut self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        positional_arg_types: &[Type],
    ) -> Option<Type> {
        let flows = self
            .registry
            .param_flows(owner_class, method_name, method_is_singleton)
            .or_else(|| {
                self.external_rbs.and_then(|external| {
                    external.param_flows(owner_class, method_name, method_is_singleton)
                })
            })?;
        // A call on a proc parameter takes what the proc passed here returns.
        let return_type =
            Self::call_proc_arguments(&flows.return_type, &flows.proc_calls, positional_arg_types);
        let mut refs = Vec::new();
        if !Self::collect_positional_param_refs(&return_type, &mut refs)
            || (refs.is_empty() && return_type == flows.return_type)
        {
            return None;
        }
        let all_bound = refs.iter().all(|index| {
            flows.params.iter().any(|(param, _)| param == index)
                && positional_arg_types
                    .get(*index)
                    .is_some_and(|ty| !matches!(ty, Type::Untyped | Type::Bot))
        });
        if !all_bound {
            return None;
        }
        let substituted = Self::substitute_param_refs(&return_type, positional_arg_types);
        Some(self.resolve_receiver_method_refs(&substituted))
    }

    /// Replaces `f.call(args)` on a proc parameter with what the proc this call passes returns
    /// for those arguments.
    fn call_proc_arguments(
        ty: &Type,
        proc_calls: &[(usize, Box<[Type]>)],
        positional_arg_types: &[Type],
    ) -> Type {
        if proc_calls.is_empty() {
            return ty.clone();
        }
        let recurse = |ty: &Type| Self::call_proc_arguments(ty, proc_calls, positional_arg_types);
        match ty {
            Type::ReceiverMethodRef(receiver, method) if method.as_str() == "call" => {
                let Type::ParamRef(index) = receiver.as_ref() else {
                    return ty.clone();
                };
                let Some((_, call_args)) = proc_calls.iter().find(|(called, _)| called == index)
                else {
                    return ty.clone();
                };
                let call_args: Vec<Type> = call_args
                    .iter()
                    .map(|arg| Self::substitute_param_refs(arg, positional_arg_types))
                    .collect();
                positional_arg_types
                    .get(*index)
                    .and_then(|proc_arg| Self::proc_result_for_arguments(proc_arg, &call_args))
                    .unwrap_or_else(|| ty.clone())
            }
            Type::Union(parts) => {
                Type::from_type_vec_preserve_untyped(parts.iter().map(recurse).collect())
            }
            Type::Tuple(parts) => Type::Tuple(parts.iter().map(recurse).collect()),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(recurse(inner)))),
            Type::Hash(Some(key), Some(value)) => {
                Type::Hash(Some(Box::new(recurse(key))), Some(Box::new(recurse(value))))
            }
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        value: recurse(&field.value),
                        ..field.clone()
                    })
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    /// What calling `proc_arg` with `call_args` returns, when it is a proc, or a union of procs,
    /// that accepts that many arguments.
    fn proc_result_for_arguments(proc_arg: &Type, call_args: &[Type]) -> Option<Type> {
        match proc_arg {
            Type::Proc(proc_type) => {
                if proc_type.exact_params && proc_type.param_count() != call_args.len() {
                    return None;
                }
                Some(Self::substitute_param_refs(
                    &proc_type.return_type,
                    call_args,
                ))
            }
            Type::Union(parts) => {
                let results = parts
                    .iter()
                    .map(|part| Self::proc_result_for_arguments(part, call_args))
                    .collect::<Option<Vec<_>>>()?;
                Some(Type::from_type_vec_preserve_untyped(results))
            }
            _ => None,
        }
    }

    /// A method of another file whose return reads only its positional arguments returns, at
    /// each call, what this call's arguments make of it. This file's calls are not among the
    /// workspace's callers, so the workspace cannot resolve it for them.
    pub(in crate::inference) fn resolve_workspace_argument_return(
        &mut self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        positional_arg_types: &[Type],
    ) -> Option<Type> {
        if self
            .registry
            .file_contribution_names()
            .contains(owner_class)
        {
            return None;
        }
        let method = self
            .registry
            .lookup_method_def(owner_class, method_name, method_is_singleton)
            .or_else(|| {
                self.external_rbs?
                    .lookup_method_def(owner_class, method_name, method_is_singleton)
            })?;
        if !method.origin.is_user_source() {
            return None;
        }
        let return_type = method.raw_return_type.clone();
        let mut refs = Vec::new();
        if !Self::collect_argument_receiver_refs(&return_type, &mut refs)
            || refs.is_empty()
            || !refs.iter().all(|index| {
                positional_arg_types
                    .get(*index)
                    .is_some_and(|ty| !matches!(ty, Type::Untyped | Type::Bot))
            })
        {
            return None;
        }
        let arg_types: Vec<Type> = positional_arg_types
            .iter()
            .cloned()
            .map(Type::widen_arg_for_param)
            .collect();
        let resolved = self
            .resolve_receiver_method_refs(&Self::substitute_param_refs(&return_type, &arg_types));
        Self::is_concrete(&resolved).then_some(resolved)
    }

    /// `collect_positional_param_refs`, also through the receivers of deferred calls.
    fn collect_argument_receiver_refs(ty: &Type, refs: &mut Vec<usize>) -> bool {
        match ty {
            Type::ReceiverMethodRef(receiver, _) => {
                Self::collect_argument_receiver_refs(receiver, refs)
            }
            Type::Union(parts) => parts
                .iter()
                .all(|part| Self::collect_argument_receiver_refs(part, refs)),
            other => Self::collect_positional_param_refs(other, refs),
        }
    }

    /// Collects the positional parameter refs in `ty`; false when it also refers to other
    /// per-call values (keywords or the block), which this substitution does not bind.
    pub(in crate::inference) fn collect_positional_param_refs(
        ty: &Type,
        refs: &mut Vec<usize>,
    ) -> bool {
        match ty {
            Type::ParamRef(index) => {
                if !refs.contains(index) {
                    refs.push(*index);
                }
                true
            }
            Type::KeywordParamRef(_) | Type::BlockReturnRef => false,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => parts
                .iter()
                .all(|part| Self::collect_positional_param_refs(part, refs)),
            Type::Array(Some(inner)) => Self::collect_positional_param_refs(inner, refs),
            Type::Hash(key, value) => [key, value]
                .into_iter()
                .flatten()
                .all(|part| Self::collect_positional_param_refs(part, refs)),
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::collect_positional_param_refs(&field.value, refs)),
            Type::Generic { args, .. } => args
                .iter()
                .all(|arg| Self::collect_positional_param_refs(arg, refs)),
            Type::Proc(proc_type) => {
                Self::collect_positional_param_refs(&proc_type.return_type, refs)
            }
            other => !Self::type_contains_call_site_param_ref(other),
        }
    }

    /// The return of a call without a block when a `block_given?` guard decides it.
    pub(in crate::inference) fn resolve_user_defined_blockless_call(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        receiver_type: &Type,
    ) -> Option<Type> {
        // Another file's methods come from the workspace registry.
        let ty = self
            .registry
            .lookup_method_block_meta(owner_class, method_name, method_is_singleton)
            .or_else(|| {
                self.external_rbs.and_then(|external| {
                    external.lookup_method_block_meta(owner_class, method_name, method_is_singleton)
                })
            })?
            .blockless_return
            .clone()?;
        if Self::type_contains_call_site_param_ref(&ty) {
            return None;
        }
        let instance = match receiver_type {
            Type::Singleton(name) => Type::Class(*name),
            other => other.clone(),
        };
        Some(
            ty.replace_self_type(receiver_type)
                .replace_instance_type(&instance),
        )
    }

    pub(in crate::inference) fn type_contains_block_return_ref(ty: &Type) -> bool {
        match ty {
            Type::BlockReturnRef => true,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_contains_block_return_ref)
            }
            Type::Array(Some(inner)) => Self::type_contains_block_return_ref(inner),
            Type::Hash(key, value) => {
                key.as_ref()
                    .is_some_and(|key| Self::type_contains_block_return_ref(key))
                    || value
                        .as_ref()
                        .is_some_and(|value| Self::type_contains_block_return_ref(value))
            }
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_block_return_ref(&field.value)),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_block_return_ref(receiver)
                    || Self::type_contains_block_return_ref(result)
            }
            Type::ReceiverMethodRef(receiver_type, _)
            | Type::PatternIndexRef(receiver_type, _)
            | Type::PatternRestRef(receiver_type)
            | Type::PatternTrailingRef(receiver_type, _)
            | Type::PatternKeyRef(receiver_type, _)
            | Type::PatternKeyRestRef(receiver_type, _)
            | Type::SplatRef(receiver_type) => Self::type_contains_block_return_ref(receiver_type),
            Type::Proc(proc_type) => Self::type_contains_block_return_ref(&proc_type.return_type),
            _ => false,
        }
    }

    pub(in crate::inference) fn substitute_block_return_ref(
        ty: Type,
        block_return_type: &Type,
    ) -> Type {
        match ty {
            Type::BlockReturnRef => block_return_type.clone(),
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call,
                Box::new(Self::substitute_block_return_ref(*block, block_return_type)),
            ),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| Self::substitute_block_return_ref(part, block_return_type))
                    .collect(),
            ),
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .into_iter()
                    .map(|part| Self::substitute_block_return_ref(part, block_return_type))
                    .collect(),
            ),
            Type::Tuple(parts) => Type::Tuple(
                parts
                    .into_iter()
                    .map(|part| Self::substitute_block_return_ref(part, block_return_type))
                    .collect(),
            ),
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::resolve_safe_navigation(&receiver, &result, |part| {
                    Self::substitute_block_return_ref(part.clone(), block_return_type)
                })
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                Self::substitute_block_return_ref(*inner, block_return_type),
            ))),
            Type::Hash(key, value) => Type::Hash(
                key.map(|key| Box::new(Self::substitute_block_return_ref(*key, block_return_type))),
                value.map(|value| {
                    Box::new(Self::substitute_block_return_ref(*value, block_return_type))
                }),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .into_iter()
                    .map(|field| RecordField {
                        key: field.key,
                        value: Self::substitute_block_return_ref(field.value, block_return_type),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::ReceiverMethodRef(receiver_type, method_name) => Type::ReceiverMethodRef(
                Box::new(Self::substitute_block_return_ref(
                    *receiver_type,
                    block_return_type,
                )),
                method_name,
            ),
            Type::PatternIndexRef(subject, index) => Type::PatternIndexRef(
                Box::new(Self::substitute_block_return_ref(
                    *subject,
                    block_return_type,
                )),
                index,
            ),
            Type::PatternRestRef(subject) => Type::PatternRestRef(Box::new(
                Self::substitute_block_return_ref(*subject, block_return_type),
            )),
            Type::SplatRef(parts) => Type::SplatRef(Box::new(Self::substitute_block_return_ref(
                *parts,
                block_return_type,
            ))),
            Type::PatternKeyRef(subject, key) => Type::PatternKeyRef(
                Box::new(Self::substitute_block_return_ref(
                    *subject,
                    block_return_type,
                )),
                key,
            ),
            Type::PatternKeyRestRef(subject, keys) => Type::PatternKeyRestRef(
                Box::new(Self::substitute_block_return_ref(
                    *subject,
                    block_return_type,
                )),
                keys,
            ),
            Type::Proc(mut proc_type) => {
                let return_type = std::mem::replace(&mut proc_type.return_type, Type::Untyped);
                proc_type.return_type =
                    Self::substitute_block_return_ref(return_type, block_return_type);
                Type::Proc(proc_type)
            }
            other => other,
        }
    }

    fn strip_enumerator_return_from_type(ty: Type) -> Option<Type> {
        match ty {
            Type::Union(parts) => {
                let parts: Vec<Type> = parts
                    .into_iter()
                    .filter_map(Self::strip_enumerator_return_from_type)
                    .collect();
                (!parts.is_empty()).then(|| Type::from_type_vec_preserve_untyped(parts))
            }
            _ if Self::nominal_base_name(&ty)
                .and_then(Self::enumerator_class_base)
                .is_some() =>
            {
                None
            }
            other => Some(other),
        }
    }

    /// Passing this method's own block on (`&block`) makes the callee's block value this
    /// method's block value.
    pub(in crate::inference) fn forwarded_block_sig() -> HoverBlockSig {
        HoverBlockSig {
            params: Vec::new(),
            return_type: Type::BlockReturnRef,
            required: true,
        }
    }

    pub(in crate::inference) fn forwards_current_block_param(
        call_node: &ruby_prism::CallNode<'_>,
        scope: &Scope,
    ) -> bool {
        call_node
            .block()
            .and_then(|block| block.as_block_argument_node())
            .and_then(|block_arg| block_arg.expression())
            .and_then(|expr| {
                expr.as_local_variable_read_node()
                    .map(|read| read.name().as_slice().to_vec())
            })
            .is_some_and(|name| {
                scope
                    .current_block_param_name
                    .as_deref()
                    .is_some_and(|current| current.as_bytes() == name.as_slice())
            })
    }

    pub(in crate::inference) fn resolve_user_defined_block_call_return(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        positional_arg_types: &[Type],
        keyword_arg_types: &HashMap<String, Type>,
        block: &HoverBlockSig,
    ) -> Option<Type> {
        let (dispatch_owner, method_is_singleton) =
            self.block_dispatch_owner(owner_class, method_name, method_is_singleton);
        let owner_class = dispatch_owner.as_str();
        let method =
            self.registry
                .lookup_method_def(owner_class, method_name, method_is_singleton)?;
        if !Self::type_contains_block_return_ref(&method.raw_return_type) {
            return None;
        }
        let substituted = Self::substitute_param_refs_with_keywords(
            &method.raw_return_type,
            positional_arg_types,
            keyword_arg_types,
        );
        let substituted = Self::substitute_block_return_ref(substituted, &block.return_type);
        Self::strip_enumerator_return_from_type(substituted)
    }

    pub(in crate::inference) fn resolve_user_defined_block_self_type(
        &self,
        owner_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        depth: usize,
    ) -> Option<Type> {
        if depth > 8 {
            crate::guard_stats::hit(crate::guard_stats::Guard::BlockSelfDepth);
            return None;
        }
        let method =
            self.registry
                .lookup_method_def(owner_class, method_name, method_is_singleton)?;
        if let Some(meta) =
            self.registry
                .lookup_method_block_meta(owner_class, method_name, method_is_singleton)
            && let Some((forwarded_name, forwarded_singleton)) = &meta.forwarded_block
            && let Some(forwarded) = self.resolve_user_defined_block_self_type(
                owner_class,
                forwarded_name,
                *forwarded_singleton,
                depth + 1,
            )
        {
            return Some(forwarded);
        }

        method.rbs_method_types.iter().find_map(|method_type| {
            method_type.block.as_ref().and_then(|block| {
                block.self_type.as_ref().map(|self_type| {
                    convert_imported_rbs_type(
                        self_type,
                        self.registry.type_aliases(),
                        Some(owner_class),
                    )
                })
            })
        })
    }

    pub(in crate::inference) fn setter_assigned_value_type(
        &mut self,
        class_name: &str,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !method_name.ends_with('=') || !call_node.is_attribute_write() {
            return None;
        }
        let args = call_node.arguments()?;
        let value_arg = if method_name == "[]=" {
            let index_assignment = call_node
                .message_loc()
                .is_some_and(|loc| loc.as_slice() != b"[]=");
            if !index_assignment {
                return None;
            }
            args.arguments().iter().last()?
        } else {
            args.arguments().iter().next()?
        };
        Some(self.infer_node_type(class_name, &value_arg, parse_result, scope))
    }
}
