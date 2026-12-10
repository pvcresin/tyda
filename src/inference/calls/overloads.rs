//! Choosing among RBS overloads.

use crate::inference::*;

/// What stays fixed while overloads are tried for different argument types.
#[derive(Clone, Copy)]
struct OverloadSelection<'s> {
    overloads: &'s [RbsMethodTypeWithOwner],
    receiver_type: &'s Type,
    receiver_class: &'s str,
    method_name: &'s str,
    call_has_block: bool,
    type_vars: &'s HashMap<String, Type>,
}

enum MemberSelection {
    /// No overload takes these arguments.
    Rejected,
    /// An overload takes them; `None` when its return is not known.
    Selected(Option<Type>),
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_binary_op_via_overloads(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        arg_types: &[Type],
    ) -> Option<Type> {
        let widened_receiver = Self::widen_literal_for_dispatch(receiver_type);
        let widened_args: Vec<Type> = arg_types
            .iter()
            .map(Self::widen_literal_for_dispatch)
            .collect();
        let receiver_type = &widened_receiver;
        let arg_types = &widened_args[..];
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        let overloads = self.collect_owned_rbs_overloads(
            &receiver_class,
            method_name,
            matches!(receiver_type, Type::Singleton(_)),
            true,
        );
        if overloads.is_empty() {
            return None;
        }
        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut base_type_vars =
            self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(
            &receiver_class,
            &receiver_type_args,
            &mut base_type_vars,
        );
        let mut relation_cache = HashMap::new();
        for overload in &overloads {
            let mt = &overload.method_type;
            if !self.rbs_method_type_accepts_call(
                mt,
                arg_types,
                &HashMap::new(),
                receiver_type,
                &mut relation_cache,
            ) {
                continue;
            }
            let mut type_vars = self.class_type_vars_for_method_owner(
                &receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in &base_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            if !mt.type_params.is_empty() {
                self.resolve_method_type_params_from_arg_types(
                    mt,
                    arg_types,
                    &HashMap::new(),
                    receiver_type,
                    &mut type_vars,
                );
                if !mt
                    .type_params
                    .iter()
                    .all(|param| type_vars.contains_key(param.as_str()))
                {
                    continue;
                }
            }
            let ret = Self::substitute_rbs_return_type_vars(
                &mt.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            if ret != Type::Untyped && Self::is_concrete_but_method_returns(&ret) {
                return Some(ret);
            }
        }
        None
    }

    /// Concrete except for other methods' returns, which resolve once every return is known
    /// (`Array[Integer] | Array[x.id]` is an array whatever `x.id` turns out to be).
    fn is_concrete_but_method_returns(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..) => true,
            Type::ReceiverMethodRef(receiver, _) => Self::is_concrete_but_method_returns(receiver),
            Type::Union(parts) | Type::Tuple(parts) => {
                parts.iter().all(Self::is_concrete_but_method_returns)
            }
            Type::Array(Some(inner)) => Self::is_concrete_but_method_returns(inner),
            Type::Hash(key, value) => [key, value]
                .into_iter()
                .flatten()
                .all(|part| Self::is_concrete_but_method_returns(part)),
            Type::Record(fields) => fields
                .iter()
                .all(|field| Self::is_concrete_but_method_returns(&field.value)),
            other => Self::is_concrete(other),
        }
    }

    /// An optional receiver picks the overload for the arguments on its value. A `nil` arm
    /// without the method raises, so it adds nothing to the result.
    #[allow(clippy::too_many_arguments)]
    fn resolve_overloaded_call_per_arm(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parts: &[Type],
        method_name: &str,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        collected_args: Option<(&[Type], &HashMap<String, Type>)>,
    ) -> Option<Type> {
        // Decide the arms first, so a call this rule leaves to the others changes nothing.
        if parts
            .iter()
            .any(|part| matches!(part, Type::Union(_)) || Self::is_unresolved_receiver(part))
        {
            return None;
        }
        let mut arms = Vec::new();
        for part in parts {
            if *part == Type::Nil {
                match self.type_responds_to_method(&Type::Nil, method_name) {
                    Some(false) => continue,
                    Some(true) => {}
                    None => return None,
                }
            }
            self.type_to_class_name(part)?;
            arms.push(part);
        }
        // An optional receiver (`T | nil`) is the call this rule serves. Splitting a union of
        // several values would answer per value where the general rules answer once.
        let [value] = arms[..] else {
            return None;
        };
        // The value answers as it does without `nil`, an unknown return included: unknown
        // arguments that can pick overloads with different returns stay unknown.
        self.resolve_overloaded_call(
            call_node,
            value,
            method_name,
            class_name,
            parse_result,
            scope,
            collected_args,
        )
    }

    /// `collected_args` are the call's arguments when the caller has already inferred them and no
    /// class was loaded since, so inferring them again would give the same types.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn resolve_overloaded_call(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        method_name: &str,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        collected_args: Option<(&[Type], &HashMap<String, Type>)>,
    ) -> Option<Type> {
        if let Type::Union(parts) = receiver_type
            && let Some(result) = self.resolve_overloaded_call_per_arm(
                call_node,
                parts,
                method_name,
                class_name,
                parse_result,
                scope,
                collected_args,
            )
        {
            return Some(result);
        }
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);

        let mut overloads = self.collect_owned_rbs_overloads(
            &receiver_class,
            method_name,
            matches!(receiver_type, Type::Singleton(_)),
            true,
        );
        if receiver_class != "Kernel" && self.is_private_kernel_method(method_name) {
            overloads.retain(|overload| overload.owner_class != "Kernel");
        }
        if overloads.len() <= 1 {
            return None;
        }

        let (arg_types, kw_arg_types) = match collected_args {
            Some((positional, keywords)) => (positional.to_vec(), keywords.clone()),
            None => self.collect_call_arg_types_with_kw_skip(
                call_node,
                parse_result,
                class_name,
                scope,
                0,
            ),
        };
        if arg_types.is_empty() && kw_arg_types.is_empty() {
            return None;
        }
        // An instance variable whose type is known already picks the overload.
        let mut arg_types: Vec<Type> = arg_types
            .iter()
            .map(|ty| self.resolve_known_ivar_ref(ty, class_name, scope))
            .collect();
        // An instance variable written only later can still select any overload, so the call
        // is unknown for now and the method is inferred again after the class body.
        for ty in &mut arg_types {
            let Type::IvarRef(name) = ty else {
                continue;
            };
            match self.current_ivar_type(class_name, scope, name.as_str()) {
                // A parameter or `untyped` value can be anything, so the call is unknown.
                Some(written) if Self::is_unresolved_call_arg_type(&written) => {
                    *ty = Type::Untyped;
                }
                // Writes that resolve later decide the call then.
                Some(_) => return None,
                None => {
                    self.late_ivar_reads
                        .insert((class_name.to_string(), name.as_str().to_string()));
                    *ty = Type::Untyped;
                }
            }
        }

        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut type_vars = self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(&receiver_class, &receiver_type_args, &mut type_vars);
        let selection = OverloadSelection {
            overloads: &overloads,
            receiver_type,
            receiver_class: &receiver_class,
            method_name,
            call_has_block: call_node.block().is_some(),
            type_vars: &type_vars,
        };

        let mut relation_cache = HashMap::new();
        if arg_types.iter().any(|ty| matches!(ty, Type::Union(_)))
            && !self.overload_accepts_any(
                &selection,
                &arg_types,
                &kw_arg_types,
                &mut relation_cache,
            )
        {
            if let MemberSelection::Selected(Some(ret)) = self.select_overload_return_per_member(
                &selection,
                &arg_types,
                &kw_arg_types,
                &mut relation_cache,
            ) {
                return Some(ret);
            }
            // A `nil` arm that no overload accepts would raise, so the other arms pick the
            // overload.
            if arg_types
                .iter()
                .any(|ty| matches!(ty, Type::Union(parts) if parts.contains(&Type::Nil)))
            {
                arg_types = arg_types.iter().map(Self::remove_nil).collect();
            }
        }
        self.select_overload_return(&selection, &arg_types, &kw_arg_types, &mut relation_cache)
    }

    fn overload_accepts_any(
        &self,
        selection: &OverloadSelection<'_>,
        arg_types: &[Type],
        kw_arg_types: &HashMap<String, Type>,
        relation_cache: &mut RbsRelationCache,
    ) -> bool {
        selection.overloads.iter().any(|overload| {
            self.rbs_method_type_accepts_call(
                &overload.method_type,
                arg_types,
                kw_arg_types,
                selection.receiver_type,
                relation_cache,
            )
        })
    }

    /// A union argument that no overload takes whole picks an overload for each member, and the
    /// call returns what those overloads return. A member that no overload takes raises, so it
    /// adds nothing. Members of later union arguments split the same way when still needed.
    fn select_overload_return_per_member(
        &mut self,
        selection: &OverloadSelection<'_>,
        arg_types: &[Type],
        kw_arg_types: &HashMap<String, Type>,
        relation_cache: &mut RbsRelationCache,
    ) -> MemberSelection {
        if self.overload_accepts_any(selection, arg_types, kw_arg_types, relation_cache) {
            return MemberSelection::Selected(self.select_overload_return(
                selection,
                arg_types,
                kw_arg_types,
                relation_cache,
            ));
        }
        let Some((index, Type::Union(members))) = arg_types
            .iter()
            .enumerate()
            .find(|(_, ty)| matches!(ty, Type::Union(_)))
        else {
            return MemberSelection::Rejected;
        };
        let mut member_args = arg_types.to_vec();
        let mut returns = Vec::new();
        for member in members.iter() {
            member_args[index] = member.clone();
            match self.select_overload_return_per_member(
                selection,
                &member_args,
                kw_arg_types,
                relation_cache,
            ) {
                MemberSelection::Rejected => {}
                MemberSelection::Selected(Some(ret)) if ret != Type::Untyped => returns.push(ret),
                MemberSelection::Selected(_) => return MemberSelection::Selected(None),
            }
        }
        if returns.is_empty() {
            MemberSelection::Rejected
        } else {
            MemberSelection::Selected(Some(Type::from_type_vec(returns)))
        }
    }

    fn select_overload_return(
        &mut self,
        selection: &OverloadSelection<'_>,
        arg_types: &[Type],
        kw_arg_types: &HashMap<String, Type>,
        relation_cache: &mut RbsRelationCache,
    ) -> Option<Type> {
        let OverloadSelection {
            overloads,
            receiver_type,
            receiver_class,
            method_name,
            call_has_block,
            type_vars,
        } = *selection;
        let mut skipped_required_block_match = false;
        let args_are_unknown = arg_types.iter().chain(kw_arg_types.values()).any(|ty| {
            Self::is_unresolved_call_arg_type(ty)
                || (!matches!(ty, Type::Union(_)) && Self::type_contains_untyped(ty))
        });
        let mut unknown_arg_return: Option<(String, Type)> = None;
        for overload in overloads {
            let mt = &overload.method_type;
            if !call_has_block && !Self::rbs_method_type_callable_without_block(mt) {
                if self.rbs_method_type_accepts_call(
                    mt,
                    arg_types,
                    kw_arg_types,
                    receiver_type,
                    relation_cache,
                ) {
                    skipped_required_block_match = true;
                }
                continue;
            }
            if !self.rbs_method_type_accepts_call(
                mt,
                arg_types,
                kw_arg_types,
                receiver_type,
                relation_cache,
            ) {
                continue;
            }

            let mut local_vars = self.class_type_vars_for_method_owner(
                receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in type_vars {
                local_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }

            if !mt.type_params.is_empty() {
                self.resolve_method_type_params_from_arg_types(
                    mt,
                    arg_types,
                    kw_arg_types,
                    receiver_type,
                    &mut local_vars,
                );
            }

            let ret = Self::substitute_rbs_return_type_vars(
                &mt.function_type.return_type,
                &local_vars,
                receiver_type,
            );
            let ret = if ret != Type::Untyped
                && mt
                    .annotations
                    .iter()
                    .any(|annotation| annotation.as_ref() == "implicitly-returns-nil")
            {
                ret.union_with(Type::Nil)
            } else {
                ret
            };
            if ret != Type::Untyped && Self::is_concrete(&ret) {
                // A plugin's overload order is its declared answer for an unknown argument.
                let is_singleton = matches!(receiver_type, Type::Singleton(_));
                if !args_are_unknown
                    || self
                        .registry
                        .lookup_method_def(&overload.owner_class, method_name, is_singleton)
                        .is_some_and(|method| method.origin.is_synthetic_dsl())
                {
                    return Some(ret);
                }
                // Unknown arguments can select any overload the nearest owner accepts, so only a
                // return covering the others is known. A nil-only difference keeps the earlier one.
                match &mut unknown_arg_return {
                    None => unknown_arg_return = Some((overload.owner_class.clone(), ret)),
                    // A `nil`-only overload differs from the others only by `nil`.
                    Some((owner, seen)) if *owner == overload.owner_class && ret == Type::Nil => {
                        *seen = seen.clone().union_with(Type::Nil);
                    }
                    Some((owner, seen)) if *owner == overload.owner_class => {
                        let seen_value = Self::remove_nil(seen);
                        let ret_value = Self::remove_nil(&ret);
                        let covering = seen_value.clone().union_with(ret_value.clone());
                        if covering == ret_value && covering != seen_value {
                            *seen = ret;
                        } else if covering != seen_value {
                            return Some(Type::Untyped);
                        }
                    }
                    Some(_) => {}
                }
            }
        }

        // A call without a block never takes an overload that requires one. A fallback owner
        // the receiver does not have (`Enumerable#find` for a model's `find`) does not decide.
        match unknown_arg_return {
            Some((owner, ret))
                if !skipped_required_block_match
                    || self
                        .registry
                        .resolve_method_call_owners(
                            receiver_class,
                            method_name,
                            matches!(receiver_type, Type::Singleton(_)),
                        )
                        .iter()
                        .any(|(actual, _)| *actual == owner) =>
            {
                Some(ret)
            }
            Some(_) => Some(Type::Untyped),
            None => skipped_required_block_match.then_some(Type::Untyped),
        }
    }

    pub(in crate::inference) fn rbs_return_allows_refined_result(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_types: &[Type],
        refined_result: &Type,
    ) -> bool {
        self.rbs_return_allows_refined_result_inner(
            receiver_type,
            method_name,
            call_arg_types,
            false,
            refined_result,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn rbs_return_allows_call_node_refined_result(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        refined_result: &Type,
    ) -> bool {
        self.rbs_return_allows_call_node_refined_result_inner(
            receiver_type,
            method_name,
            call_node,
            class_name,
            parse_result,
            scope,
            false,
            refined_result,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn rbs_return_allows_call_node_refined_result_inner(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        has_block: bool,
        refined_result: &Type,
    ) -> bool {
        let (arg_types, kw_arg_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        self.rbs_return_allows_refined_result_inner_with_keywords(
            receiver_type,
            method_name,
            &arg_types,
            &kw_arg_types,
            has_block,
            refined_result,
        )
    }

    pub(in crate::inference) fn rbs_return_allows_refined_result_inner(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_types: &[Type],
        has_block: bool,
        refined_result: &Type,
    ) -> bool {
        self.rbs_return_allows_refined_result_inner_with_keywords(
            receiver_type,
            method_name,
            call_arg_types,
            &HashMap::new(),
            has_block,
            refined_result,
        )
    }

    fn rbs_return_allows_refined_result_inner_with_keywords(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
        has_block: bool,
        refined_result: &Type,
    ) -> bool {
        let Some(receiver_class) = self.type_to_class_name(receiver_type) else {
            return false;
        };
        self.ensure_class_available(&receiver_class);
        if method_name == "to_set" {
            self.ensure_class_available("Set");
        }
        let is_singleton = matches!(receiver_type, Type::Singleton(_));
        let mut overloads = Vec::new();
        let lookup_names = Self::rbs_refinement_lookup_names(&receiver_class, method_name);
        for name in &lookup_names {
            let found =
                self.lookup_rbs_method_types_with_fallback(&receiver_class, name, is_singleton);
            if !found.is_empty() {
                overloads = found;
                break;
            }
        }
        if overloads.is_empty() {
            return false;
        }

        let mut relation_cache = HashMap::new();
        overloads.iter().any(|mt| {
            Self::rbs_method_type_matches_block_presence(mt, has_block)
                && self.rbs_method_type_accepts_call(
                    mt,
                    call_arg_types,
                    call_kw_arg_types,
                    receiver_type,
                    &mut relation_cache,
                )
                && (Self::rbs_return_type_structurally_matches_cached(
                    &mt.function_type.return_type,
                    refined_result,
                    receiver_type,
                    &mut relation_cache,
                ) || (method_name == "compact"
                    && matches!(
                        mt.function_type.return_type,
                        rbs_ir::RbsType::InstanceType | rbs_ir::RbsType::SelfType
                    )))
        })
    }

    fn rbs_method_type_matches_block_presence(mt: &rbs_ir::MethodType, has_block: bool) -> bool {
        match &mt.block {
            None => !has_block,
            Some(block) if block.required => has_block,
            Some(_) => true,
        }
    }

    pub(in crate::inference) fn call_node_positional_arg_types(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Vec<Type> {
        call_node
            .arguments()
            .map(|args| {
                args.arguments()
                    .iter()
                    .filter(|arg| !matches!(arg, Node::KeywordHashNode { .. }))
                    .map(|arg| self.infer_node_type(class_name, &arg, parse_result, scope))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(in crate::inference) fn call_node_positional_arg_count(
        call_node: &ruby_prism::CallNode<'_>,
    ) -> usize {
        call_node
            .arguments()
            .map(|args| {
                args.arguments()
                    .iter()
                    .filter(|arg| !matches!(arg, Node::KeywordHashNode { .. }))
                    .count()
            })
            .unwrap_or(0)
    }

    pub(in crate::inference) fn rbs_method_type_accepts_positional_call(
        &self,
        mt: &rbs_ir::MethodType,
        call_arg_types: &[Type],
        receiver_type: &Type,
        relation_cache: &mut RbsRelationCache,
    ) -> bool {
        let argc = call_arg_types.len();
        if !Self::rbs_function_type_accepts_positional_arg_count(&mt.function_type, argc) {
            return false;
        }

        for (i, arg_type) in call_arg_types.iter().enumerate() {
            let Some(rbs_param) =
                Self::rbs_positional_param_type_for_arg(&mt.function_type, argc, i)
            else {
                return false;
            };
            if Self::is_unresolved_call_arg_type(arg_type) {
                continue;
            }
            let matched = self.rbs_param_type_structurally_matches_with_registry_cached(
                rbs_param,
                arg_type,
                receiver_type,
                relation_cache,
            );
            if !matched {
                return false;
            }
        }

        true
    }

    pub(in crate::inference) fn rbs_method_type_accepts_call(
        &self,
        mt: &rbs_ir::MethodType,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
        receiver_type: &Type,
        relation_cache: &mut RbsRelationCache,
    ) -> bool {
        if !self.rbs_method_type_accepts_positional_call(
            mt,
            call_arg_types,
            receiver_type,
            relation_cache,
        ) {
            return false;
        }
        let ft = &mt.function_type;
        for (keyword, param) in &ft.required_keywords {
            let Some(arg_type) = call_kw_arg_types.get(keyword.as_str()) else {
                return false;
            };
            if !Self::is_unresolved_call_arg_type(arg_type)
                && !self.rbs_param_type_structurally_matches_with_registry_cached(
                    &param.type_,
                    arg_type,
                    receiver_type,
                    relation_cache,
                )
            {
                return false;
            }
        }
        for (keyword, arg_type) in call_kw_arg_types {
            let expected = ft
                .required_keywords
                .iter()
                .chain(ft.optional_keywords.iter())
                .find(|(name, _)| name == keyword)
                .map(|(_, param)| &param.type_)
                .or_else(|| ft.rest_keywords.as_ref().map(|param| &param.type_));
            let Some(expected) = expected else {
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
        true
    }

    pub(in crate::inference) fn rbs_method_type_callable_without_block(
        mt: &rbs_ir::MethodType,
    ) -> bool {
        mt.block.as_ref().is_none_or(|block| !block.required)
    }

    /// The type of an instance variable reference once it is known; otherwise the reference.
    pub(in crate::inference) fn resolve_known_ivar_ref(
        &self,
        ty: &Type,
        class_name: &str,
        scope: &Scope,
    ) -> Type {
        let Type::IvarRef(name) = ty else {
            return ty.clone();
        };
        match self.current_ivar_type(class_name, scope, name.as_str()) {
            Some(resolved) if resolved != Type::Untyped && Self::is_concrete(&resolved) => resolved,
            _ => ty.clone(),
        }
    }

    pub(in crate::inference) fn is_unresolved_call_arg_type(ty: &Type) -> bool {
        match ty {
            Type::Untyped
            | Type::Todo
            | Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _)
            | Type::MethodReturnRef(_, _)
            | Type::BlockYieldRef(..)
            | Type::BlockCallRef(..)
            | Type::SplatRef(_) => true,
            // A flow projection of a deferred value is still unknown until the call site.
            Type::NonNilProjection(inner)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::OrWriteReader(inner) => Self::is_unresolved_call_arg_type(inner),
            _ => false,
        }
    }
}
