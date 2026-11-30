//! RBS method types: overload lookup, type parameters, and block seeds.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn lookup_rbs_method_types_with_fallback(
        &mut self,
        receiver_class: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Vec<rbs_ir::MethodType> {
        let aliases = Self::method_aliases(method_name);
        let names_to_try: Vec<&str> = std::iter::once(method_name)
            .chain(aliases.iter().map(|s| s.as_str()))
            .collect();

        for name in &names_to_try {
            let overloads = self
                .registry
                .lookup_rbs_method_types_with_hint(receiver_class, name, prefer_singleton)
                .to_vec();
            if !overloads.is_empty() {
                return overloads;
            }
        }
        // Class / Module / Object are the universal tail of the singleton chain (`Foo.allocate`, `Foo.name`, etc.).
        // Include them only when the caller actually wants singleton-side dispatch.
        let fallbacks: &[&str] = if prefer_singleton {
            &["Class", "Module", "Object", "Kernel", "BasicObject"]
        } else {
            &[
                "Enumerable",
                "Comparable",
                "Object",
                "Kernel",
                "BasicObject",
            ]
        };
        for fallback in fallbacks {
            self.ensure_class_available(fallback);
            for name in &names_to_try {
                // Fallback classes store these methods as *instance* methods of Class / Module / Object — so query them as instance-side regardless of the original intent.
                let overloads = self
                    .registry
                    .lookup_rbs_method_types_with_hint(fallback, name, false)
                    .to_vec();
                if !overloads.is_empty() {
                    return overloads;
                }
            }
        }
        Vec::new()
    }

    pub(in crate::inference) fn collect_owned_rbs_overloads(
        &mut self,
        receiver_class: &str,
        method_name: &str,
        prefer_singleton: bool,
        include_universal_fallbacks: bool,
    ) -> Vec<RbsMethodTypeWithOwner> {
        let aliases = Self::method_aliases(method_name);
        let names_to_try: Vec<&str> = std::iter::once(method_name)
            .chain(aliases.iter().map(|s| s.as_str()))
            .collect();

        let mut overloads = Vec::new();
        for name in &names_to_try {
            overloads.extend(self.owned_rbs_overloads_for_lookup(
                receiver_class,
                name,
                prefer_singleton,
            ));
        }
        if !include_universal_fallbacks {
            return overloads;
        }

        let fallbacks: &[&str] = if prefer_singleton {
            &["Class", "Module", "Object", "Kernel", "BasicObject"]
        } else {
            &[
                "Enumerable",
                "Comparable",
                "Object",
                "Kernel",
                "BasicObject",
            ]
        };
        for fallback in fallbacks {
            self.ensure_class_available(fallback);
            for name in &names_to_try {
                // A private `Kernel` function is not a method of another receiver (`select`
                // through the `filter` alias is `IO.select` there).
                if *fallback == "Kernel"
                    && receiver_class != "Kernel"
                    && self.is_private_kernel_method(name)
                {
                    continue;
                }
                if let Some(method) = self.registry.lookup_method_def(fallback, name, false)
                    && !method.rbs_method_types.is_empty()
                    && !self.stdlib_feature_owner_unloaded(fallback, name, false)
                {
                    overloads.extend(method.rbs_method_types.iter().cloned().map(|method_type| {
                        RbsMethodTypeWithOwner {
                            owner_class: (*fallback).to_string(),
                            method_type,
                        }
                    }));
                }
            }
        }

        overloads
    }

    fn owned_rbs_overloads_for_lookup(
        &self,
        receiver_class: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Vec<RbsMethodTypeWithOwner> {
        self.registry
            .resolve_method_call_owners(receiver_class, method_name, prefer_singleton)
            .into_iter()
            .filter(|(owner, is_singleton)| {
                !self.stdlib_feature_owner_unloaded(owner, method_name, *is_singleton)
            })
            .filter_map(|(owner, is_singleton)| {
                self.registry
                    .lookup_method_def(&owner, method_name, is_singleton)
                    .filter(|method| !method.rbs_method_types.is_empty())
                    .map(|method| (owner, method.rbs_method_types.clone()))
            })
            .flat_map(|(owner, method_types)| {
                method_types
                    .iter()
                    .cloned()
                    .map(move |method_type| RbsMethodTypeWithOwner {
                        owner_class: owner.clone(),
                        method_type,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub(in crate::inference) fn resolve_block_call_from_enumerator_return(
        &mut self,
        ctx: EnumeratorBlockFallback<'_, '_>,
    ) -> Option<Type> {
        let mut relation_cache = HashMap::new();
        for overload in ctx
            .rbs_overloads
            .iter()
            .filter(|mt| mt.method_type.block.is_none())
        {
            let rbs_mt = &overload.method_type;
            if !self.rbs_method_type_accepts_call(
                rbs_mt,
                ctx.call_arg_types,
                ctx.call_kw_arg_types,
                ctx.receiver_type,
                &mut relation_cache,
            ) {
                continue;
            }

            let mut type_vars = self.class_type_vars_for_method_owner(
                ctx.receiver_class,
                ctx.receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in ctx.base_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            if !rbs_mt.type_params.is_empty() {
                self.resolve_method_type_params_from_arg_types(
                    rbs_mt,
                    ctx.call_arg_types,
                    ctx.call_kw_arg_types,
                    ctx.receiver_type,
                    &mut type_vars,
                );
                if !rbs_mt
                    .type_params
                    .iter()
                    .all(|param| type_vars.contains_key(param.as_str()))
                {
                    continue;
                }
            }

            let method_return = Self::substitute_rbs_return_type_vars(
                &rbs_mt.function_type.return_type,
                &type_vars,
                ctx.receiver_type,
            );
            let Some((yield_type, return_type)) =
                Self::enumerator_yield_and_return_types(&method_return)
            else {
                continue;
            };
            if !Self::is_concrete(&return_type) || return_type == Type::Untyped {
                continue;
            }

            let ruby_param_count = Self::block_positional_param_count(ctx.block);
            let param_types = if ruby_param_count >= 2 {
                Self::destructure_single_block_param_type(&yield_type, ruby_param_count)
                    .unwrap_or_else(|| {
                        Self::destructure_hash_block_params(
                            ctx.receiver_type,
                            &yield_type,
                            ruby_param_count,
                        )
                    })
            } else {
                vec![yield_type]
            };
            let (block_return_type, control_type) = self.infer_block_return_with_param_types(
                ctx.class_name,
                ctx.block,
                &param_types,
                ctx.parse_result,
                ctx.scope,
            );
            self.record_hover_block_return(ctx.call_node, block_return_type);
            return Some(Self::include_optional_control_type(
                return_type,
                &control_type,
            ));
        }

        None
    }

    pub(in crate::inference) fn rbs_function_type_accepts_positional_arg_count(
        ft: &rbs_ir::FunctionType,
        call_arg_count: usize,
    ) -> bool {
        let required = ft.required_positionals.len();
        let optional = ft.optional_positionals.len();
        let trailing = ft.trailing_positionals.len();
        if call_arg_count < required + trailing {
            return false;
        }
        ft.rest_positionals.is_some() || call_arg_count <= required + optional + trailing
    }

    fn rbs_function_type_effective_block_arg_count(
        ft: &rbs_ir::FunctionType,
        ruby_param_count: usize,
    ) -> usize {
        let required = ft.required_positionals.len();
        let optional = ft.optional_positionals.len();
        let trailing = ft.trailing_positionals.len();
        let minimum = required + trailing;
        let requested = ruby_param_count.max(minimum);
        if ft.rest_positionals.is_some() {
            requested
        } else {
            requested.min(required + optional + trailing)
        }
    }

    pub(in crate::inference) fn rbs_positional_param_type_for_arg(
        ft: &rbs_ir::FunctionType,
        call_arg_count: usize,
        arg_index: usize,
    ) -> Option<&rbs_ir::RbsType> {
        if !Self::rbs_function_type_accepts_positional_arg_count(ft, call_arg_count) {
            return None;
        }
        let required = ft.required_positionals.len();
        if arg_index < required {
            return Some(&ft.required_positionals[arg_index].type_);
        }
        let trailing = ft.trailing_positionals.len();
        let trailing_start = call_arg_count.checked_sub(trailing)?;
        if arg_index >= trailing_start {
            return ft
                .trailing_positionals
                .get(arg_index - trailing_start)
                .map(|param| &param.type_);
        }
        let optional_index = arg_index - required;
        if let Some(param) = ft.optional_positionals.get(optional_index) {
            return Some(&param.type_);
        }
        ft.rest_positionals.as_ref().map(|param| &param.type_)
    }

    pub(in crate::inference) fn substitute_rbs_function_positional_param_types(
        ft: &rbs_ir::FunctionType,
        type_vars: &HashMap<String, Type>,
        receiver_type: &Type,
        ruby_param_count: usize,
    ) -> Vec<Type> {
        let effective_arg_count =
            Self::rbs_function_type_effective_block_arg_count(ft, ruby_param_count);
        (0..effective_arg_count)
            .filter_map(|index| {
                Self::rbs_positional_param_type_for_arg(ft, effective_arg_count, index)
            })
            .map(|param_type| {
                Self::substitute_rbs_return_type_vars(param_type, type_vars, receiver_type)
            })
            .collect()
    }

    pub(in crate::inference) fn substitute_rbs_function_keyword_param_types(
        ft: &rbs_ir::FunctionType,
        type_vars: &HashMap<String, Type>,
        receiver_type: &Type,
    ) -> RbsBlockKeywordParamTypes {
        let named = ft
            .required_keywords
            .iter()
            .chain(ft.optional_keywords.iter())
            .map(|(name, param)| {
                (
                    name.to_string(),
                    Self::substitute_rbs_return_type_vars(&param.type_, type_vars, receiver_type),
                )
            })
            .collect();
        let rest = ft.rest_keywords.as_ref().map(|param| {
            Self::substitute_rbs_return_type_vars(&param.type_, type_vars, receiver_type)
        });
        RbsBlockKeywordParamTypes { named, rest }
    }

    pub(in crate::inference) fn substitute_rbs_block_self_type(
        rbs_block: &rbs_ir::BlockType,
        type_vars: &HashMap<String, Type>,
        receiver_type: &Type,
    ) -> Option<Type> {
        rbs_block.self_type.as_ref().and_then(|self_type| {
            let ty = Self::substitute_rbs_return_type_vars(self_type, type_vars, receiver_type);
            if Self::is_concrete(&ty) && ty != Type::Untyped {
                Some(ty)
            } else {
                None
            }
        })
    }

    pub(in crate::inference) fn resolve_method_type_params_from_arg_types(
        &self,
        rbs_mt: &rbs_ir::MethodType,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
        receiver_type: &Type,
        type_vars: &mut HashMap<String, Type>,
    ) {
        self.collect_method_type_params_from_arg_types(
            rbs_mt,
            call_arg_types,
            call_kw_arg_types,
            type_vars,
        );
        self.fill_unresolved_method_type_vars_from_upper_bounds(rbs_mt, receiver_type, type_vars);
        self.retain_method_type_vars_satisfying_bounds(rbs_mt, receiver_type, type_vars);
    }

    pub(in crate::inference) fn resolve_method_type_params_from_arg_types_without_bound_fallback(
        &self,
        rbs_mt: &rbs_ir::MethodType,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
        receiver_type: &Type,
        type_vars: &mut HashMap<String, Type>,
    ) {
        self.collect_method_type_params_from_arg_types(
            rbs_mt,
            call_arg_types,
            call_kw_arg_types,
            type_vars,
        );
        self.retain_method_type_vars_satisfying_bounds(rbs_mt, receiver_type, type_vars);
    }

    /// `Box.new(1)` for a declared `class Box[T]` whose `initialize` takes `(T)` is `Box[Integer]`.
    /// A type parameter `initialize` does not bind falls back to its default or `untyped`.
    pub(in crate::inference) fn generic_new_instance_type(
        &mut self,
        target_class: &str,
        arg_types: &[Type],
        kw_types: &HashMap<String, Type>,
    ) -> Option<Type> {
        let params = self.registry.get_class_type_params(target_class).to_vec();
        if params.is_empty() {
            return None;
        }
        let method_types = self
            .registry
            .lookup_rbs_method_types(target_class, "initialize")
            .to_vec();
        let mut vars = HashMap::new();
        for method_type in &method_types {
            let mut candidate = HashMap::new();
            self.collect_method_type_params_from_arg_types(
                method_type,
                arg_types,
                kw_types,
                &mut candidate,
            );
            if params.iter().any(|param| candidate.contains_key(param)) {
                vars = candidate;
                break;
            }
        }
        if !params.iter().any(|param| vars.contains_key(param)) {
            return None;
        }
        // An argument outside a declared bound does not bind the parameter.
        for (param, bound) in self
            .registry
            .get_class_type_param_bounds(target_class)
            .to_vec()
        {
            if let Some(actual) = vars.get(&param).cloned()
                && !self.rbs_param_type_structurally_matches_with_registry_cached(
                    &bound,
                    &actual,
                    &Type::Class(Sym::new(target_class)),
                    &mut HashMap::new(),
                )
            {
                vars.remove(&param);
            }
        }
        let defaults = self
            .registry
            .get_class_type_param_defaults(target_class)
            .to_vec();
        let args: Box<[Type]> = params
            .iter()
            .map(|param| {
                vars.get(param)
                    .map(|ty| ty.clone().widen())
                    .or_else(|| {
                        defaults
                            .iter()
                            .find(|(name, _)| name == param)
                            .map(|(_, ty)| ty.clone())
                    })
                    .unwrap_or(Type::Untyped)
            })
            .collect();
        Some(Type::Generic {
            base: Sym::new(target_class),
            args,
        })
    }

    fn collect_method_type_params_from_arg_types(
        &self,
        rbs_mt: &rbs_ir::MethodType,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
        type_vars: &mut HashMap<String, Type>,
    ) {
        let ft = &rbs_mt.function_type;
        for (index, arg_type) in call_arg_types.iter().enumerate() {
            if let Some(rbs_param) =
                Self::rbs_positional_param_type_for_arg(ft, call_arg_types.len(), index)
            {
                self.resolve_type_variable(rbs_param, arg_type, type_vars);
            }
        }
        for (keyword, param) in ft
            .required_keywords
            .iter()
            .chain(ft.optional_keywords.iter())
        {
            if let Some(arg_type) = call_kw_arg_types.get(keyword.as_str()) {
                self.resolve_type_variable(&param.type_, arg_type, type_vars);
            }
        }
        if let Some(rest) = &ft.rest_keywords {
            for (keyword, arg_type) in call_kw_arg_types {
                let is_declared = ft
                    .required_keywords
                    .iter()
                    .chain(ft.optional_keywords.iter())
                    .any(|(name, _)| name == keyword);
                if !is_declared {
                    self.resolve_type_variable(&rest.type_, arg_type, type_vars);
                }
            }
        }
    }

    pub(in crate::inference) fn resolve_method_type_params_from_block_return(
        &self,
        rbs_mt: &rbs_ir::MethodType,
        rbs_block_return_type: &rbs_ir::RbsType,
        block_return_type: &Type,
        receiver_type: &Type,
        type_vars: &mut HashMap<String, Type>,
    ) {
        self.resolve_type_variable(rbs_block_return_type, block_return_type, type_vars);
        self.fill_unresolved_method_type_vars_from_upper_bounds(rbs_mt, receiver_type, type_vars);
        self.retain_method_type_vars_satisfying_bounds(rbs_mt, receiver_type, type_vars);
    }

    pub(in crate::inference) fn fill_unresolved_method_type_vars_from_upper_bounds(
        &self,
        rbs_mt: &rbs_ir::MethodType,
        receiver_type: &Type,
        type_vars: &mut HashMap<String, Type>,
    ) {
        if rbs_mt.type_param_bounds.is_empty() {
            return;
        }
        for param in &rbs_mt.type_params {
            if type_vars.contains_key(param.as_str()) {
                continue;
            }
            let Some((_, bound)) = rbs_mt
                .type_param_bounds
                .iter()
                .find(|(name, _)| name == param)
            else {
                continue;
            };
            let bound_type = Self::substitute_rbs_return_type_vars(bound, type_vars, receiver_type);
            if bound_type != Type::Top
                && !Self::type_needs_backward_propagation(&bound_type)
                && Self::is_concrete(&bound_type)
            {
                type_vars.insert(param.to_string(), bound_type);
            }
        }
    }

    pub(in crate::inference) fn retain_method_type_vars_satisfying_bounds(
        &self,
        rbs_mt: &rbs_ir::MethodType,
        receiver_type: &Type,
        type_vars: &mut HashMap<String, Type>,
    ) {
        if rbs_mt.type_param_bounds.is_empty() && rbs_mt.type_param_lower_bounds.is_empty() {
            return;
        }
        let mut relation_cache = HashMap::new();
        for (name, bound) in &rbs_mt.type_param_bounds {
            let Some(actual_type) = type_vars.get(name.as_str()).cloned() else {
                continue;
            };
            if !self.rbs_param_type_structurally_matches_with_registry_cached(
                bound,
                &actual_type,
                receiver_type,
                &mut relation_cache,
            ) {
                type_vars.remove(name.as_str());
            }
        }
        for (name, lower_bound) in &rbs_mt.type_param_lower_bounds {
            let Some(actual_type) = type_vars.get(name.as_str()).cloned() else {
                continue;
            };
            let Some(resolved_type) = self.resolve_method_type_lower_bound(
                lower_bound,
                &actual_type,
                receiver_type,
                type_vars,
                &mut relation_cache,
            ) else {
                type_vars.remove(name.as_str());
                continue;
            };
            if resolved_type != actual_type {
                type_vars.insert(name.to_string(), resolved_type);
            }
        }
    }

    fn resolve_method_type_lower_bound(
        &self,
        lower_bound: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        type_vars: &HashMap<String, Type>,
        relation_cache: &mut RbsRelationCache,
    ) -> Option<Type> {
        let lower_type =
            Self::substitute_rbs_return_type_vars(lower_bound, type_vars, receiver_type);
        if Self::type_needs_backward_propagation(&lower_type) {
            return Some(actual_type.clone());
        }
        if let Some(actual_as_rbs) = Self::tyda_type_to_rbs_type_for_relation(actual_type)
            && self.rbs_param_type_structurally_matches_with_registry_cached(
                &actual_as_rbs,
                &lower_type,
                receiver_type,
                relation_cache,
            )
        {
            return Some(actual_type.clone());
        }
        if let Some(lower_as_rbs) = Self::tyda_type_to_rbs_type_for_relation(&lower_type)
            && self.rbs_param_type_structurally_matches_with_registry_cached(
                &lower_as_rbs,
                actual_type,
                receiver_type,
                relation_cache,
            )
            && Self::is_concrete(&lower_type)
        {
            return Some(lower_type);
        }
        None
    }

    fn tyda_type_to_rbs_type_for_relation(ty: &Type) -> Option<rbs_ir::RbsType> {
        if let Type::Generic { base, args } = ty {
            let bare = Sym::new(base.as_str().trim_scope_prefix());
            let args = args
                .iter()
                .map(Self::tyda_type_to_rbs_type_for_relation)
                .collect::<Option<Box<[_]>>>()?;
            return Some(rbs_ir::RbsType::Class(bare, args));
        }
        type_to_rbs_type(ty)
    }

    pub(in crate::inference) fn effective_rbs_block_param_types(
        block_param_types: Vec<Type>,
        ruby_param_count: usize,
        receiver_type: &Type,
    ) -> Vec<Type> {
        if block_param_types.len() == 1 && ruby_param_count >= 2 {
            Self::destructure_single_block_param_type(&block_param_types[0], ruby_param_count)
                .unwrap_or_else(|| {
                    Self::destructure_hash_block_params(
                        receiver_type,
                        &block_param_types[0],
                        ruby_param_count,
                    )
                })
        } else {
            block_param_types
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn rbs_block_seed_for_side_effects(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        ruby_param_count: usize,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<RbsBlockCallSeed> {
        let receiver_class = self.type_to_class_name(receiver_type)?;
        let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
        let rbs_overloads =
            self.collect_owned_rbs_overloads(&receiver_class, method_name, prefer_singleton, true);
        if rbs_overloads.is_empty() {
            return None;
        }

        let (call_arg_types, call_kw_arg_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        let block_shape = if self.record_hover_snapshots {
            call_node
                .block()
                .and_then(|block| block.as_block_node())
                .map(|block| Self::hover_block_shape(&block))
        } else {
            None
        };
        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut base_type_vars =
            self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(
            &receiver_class,
            &receiver_type_args,
            &mut base_type_vars,
        );

        let mut relation_cache = HashMap::new();
        if let Some(overload) = rbs_overloads.iter().find(|mt| {
            Self::hover_overload_accepts_block_shape(&mt.method_type, true, block_shape.as_ref())
                && mt.method_type.block.is_some()
                && self.rbs_method_type_accepts_call(
                    &mt.method_type,
                    &call_arg_types,
                    &call_kw_arg_types,
                    receiver_type,
                    &mut relation_cache,
                )
        }) {
            let rbs_mt = &overload.method_type;
            let mut type_vars = self.class_type_vars_for_method_owner(
                &receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in &base_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            self.resolve_method_type_params_from_arg_types(
                rbs_mt,
                &call_arg_types,
                &call_kw_arg_types,
                receiver_type,
                &mut type_vars,
            );
            let rbs_block = rbs_mt.block.as_ref()?;
            let param_types = Self::substitute_rbs_function_positional_param_types(
                &rbs_block.function_type,
                &type_vars,
                receiver_type,
                ruby_param_count,
            );
            let keyword_param_types = Self::substitute_rbs_function_keyword_param_types(
                &rbs_block.function_type,
                &type_vars,
                receiver_type,
            );
            return Some(RbsBlockCallSeed {
                param_types: Self::effective_rbs_block_param_types(
                    param_types,
                    ruby_param_count,
                    receiver_type,
                ),
                keyword_param_types,
                self_type: Self::substitute_rbs_block_self_type(
                    rbs_block,
                    &type_vars,
                    receiver_type,
                ),
            });
        }

        if let Some(overload) = rbs_overloads.iter().find(|mt| {
            mt.method_type.block.is_none()
                && self.rbs_method_type_accepts_call(
                    &mt.method_type,
                    &call_arg_types,
                    &call_kw_arg_types,
                    receiver_type,
                    &mut relation_cache,
                )
        }) {
            let rbs_mt = &overload.method_type;
            let mut type_vars = self.class_type_vars_for_method_owner(
                &receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in &base_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            self.resolve_method_type_params_from_arg_types(
                rbs_mt,
                &call_arg_types,
                &call_kw_arg_types,
                receiver_type,
                &mut type_vars,
            );
            let method_return = Self::substitute_rbs_return_type_vars(
                &rbs_mt.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            let (yield_type, _) = Self::enumerator_yield_and_return_types(&method_return)?;
            return Some(RbsBlockCallSeed {
                param_types: Self::effective_rbs_block_param_types(
                    vec![yield_type],
                    ruby_param_count,
                    receiver_type,
                ),
                keyword_param_types: RbsBlockKeywordParamTypes::default(),
                self_type: None,
            });
        }

        None
    }

    pub(in crate::inference) fn rbs_block_overload_context_for_call(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_count: usize,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
    ) -> Option<(RbsMethodTypeWithOwner, HashMap<String, Type>)> {
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
        let rbs_overloads =
            self.collect_owned_rbs_overloads(&receiver_class, method_name, prefer_singleton, true);

        let mut relation_cache = HashMap::new();
        let overload = rbs_overloads.into_iter().find(|mt| {
            mt.method_type.block.is_some()
                && Self::rbs_function_type_accepts_positional_arg_count(
                    &mt.method_type.function_type,
                    call_arg_count,
                )
                && self.rbs_method_type_accepts_call(
                    &mt.method_type,
                    call_arg_types,
                    call_kw_arg_types,
                    receiver_type,
                    &mut relation_cache,
                )
        })?;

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
        for (name, ty) in base_type_vars {
            type_vars.entry(name).or_insert(ty);
        }

        Some((overload, type_vars))
    }

    /// A call with a block never returns the `Enumerator` of a block-less overload.
    pub(in crate::inference) fn block_overload_return_for_enumerator(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        resolved: Type,
    ) -> Type {
        if Self::enumerator_yield_and_return_types(&resolved).is_none() {
            return resolved;
        }
        let Some(receiver_class) = self.type_to_class_name(receiver_type) else {
            return resolved;
        };
        let overloads = self.collect_owned_rbs_overloads(
            &receiver_class,
            method_name,
            matches!(receiver_type, Type::Singleton(_)),
            true,
        );
        let Some(overload) = overloads
            .iter()
            .find(|overload| overload.method_type.block.is_some())
        else {
            return resolved;
        };
        let type_vars = self.class_type_vars_for_method_owner(
            &receiver_class,
            receiver_type,
            &overload.owner_class,
        );
        Self::substitute_rbs_return_type_vars(
            &overload.method_type.function_type.return_type,
            &type_vars,
            receiver_type,
        )
    }

    fn enumerator_yield_and_return_types(ty: &Type) -> Option<(Type, Type)> {
        let base = Self::nominal_base_name(ty)?;
        let base = base.strip_prefix("::").unwrap_or(base);
        if !matches!(base, "Enumerator" | "Enumerator::Lazy") {
            return None;
        }
        let mut args = Self::extract_type_args(ty);
        if args.len() < 2 {
            return None;
        }
        let return_type = args.pop()?;
        let yield_type = args.into_iter().next()?;
        Some((yield_type, return_type))
    }

    pub(in crate::inference) fn method_aliases(method_name: &str) -> Vec<String> {
        match method_name {
            "then" => vec!["yield_self".to_string()],
            "yield_self" => vec!["then".to_string()],
            "map" => vec!["collect".to_string()],
            "collect" => vec!["map".to_string()],
            "select" => vec!["filter".to_string(), "find_all".to_string()],
            "filter" => vec!["select".to_string(), "find_all".to_string()],
            "find_all" => vec!["select".to_string(), "filter".to_string()],
            "detect" => vec!["find".to_string()],
            "find" => vec!["detect".to_string()],
            "reduce" => vec!["inject".to_string()],
            "inject" => vec!["reduce".to_string()],
            "flat_map" => vec!["collect_concat".to_string()],
            "collect_concat" => vec!["flat_map".to_string()],
            "find_index" => vec!["index".to_string()],
            _ => Vec::new(),
        }
    }

    pub(in crate::inference) fn is_each_with_object_like(method_name: &str) -> bool {
        matches!(method_name, "each_with_object" | "with_object")
    }

    pub(in crate::inference) fn is_reduce_like(method_name: &str) -> bool {
        matches!(method_name, "reduce" | "inject")
    }

    pub(in crate::inference) fn uses_mutable_seed_arg(method_name: &str) -> bool {
        Self::is_each_with_object_like(method_name) || Self::is_reduce_like(method_name)
    }

    pub(in crate::inference) fn simple_required_block_param_name_at(
        params_node: &Node<'_>,
        index: usize,
    ) -> Option<String> {
        let inner = params_node.as_block_parameters_node()?.parameters()?;
        let required = inner.requireds().iter().nth(index)?;
        if !matches!(required, Node::RequiredParameterNode { .. }) {
            return None;
        }
        Self::extract_param_name(&required)
    }

    pub(in crate::inference) fn resolve_block_dependent_enumerator_with_index(
        &mut self,
        class_name: &str,
        receiver_node: &Node<'_>,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let source_call = receiver_node.as_call_node()?;
        if source_call.block().is_some() {
            return None;
        }

        let source_method = String::from_utf8_lossy(source_call.name().as_slice()).to_string();
        if !matches!(
            source_method.as_str(),
            "map"
                | "collect"
                | "map!"
                | "collect!"
                | "filter_map"
                | "flat_map"
                | "collect_concat"
                | "select"
                | "filter"
                | "find_all"
                | "reject"
                | "partition"
                | "sort_by"
        ) {
            return None;
        }

        let source_receiver = source_call.receiver()?;
        let source_receiver_type =
            self.infer_node_type(class_name, &source_receiver, parse_result, scope);
        let source_receiver_type = self.resolve_receiver_method_refs(&source_receiver_type);
        let elem_type = Self::enumerable_element_type(&source_receiver_type);
        let (block_return, control) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &[elem_type.clone(), Type::Integer],
            parse_result,
            scope,
        );

        let elem = match source_method.as_str() {
            "map" | "collect" | "map!" | "collect!" => block_return,
            "filter_map" => Self::strip_filter_map_falsy(block_return),
            "flat_map" | "collect_concat" => Self::flat_map_block_element_type(block_return),
            "select" | "filter" | "find_all" | "reject" | "sort_by" => elem_type,
            "partition" => {
                return Some(Self::include_optional_control_type(
                    Self::partition_tuple_type(elem_type.clone(), elem_type),
                    &control,
                ));
            }
            _ => return None,
        };
        Some(Self::include_optional_control_type(
            Type::Array(Some(Box::new(elem))),
            &control,
        ))
    }

    pub(in crate::inference) fn apply_block_dependent_enumerator_receiver_side_effect(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if method_name != "with_index" {
            return;
        }
        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return;
        };
        let Some(source_node) = call_node.receiver() else {
            return;
        };
        let Some(source_call) = source_node.as_call_node() else {
            return;
        };
        let source_method = String::from_utf8_lossy(source_call.name().as_slice());
        if !matches!(source_method.as_ref(), "map!" | "collect!") {
            return;
        }
        let Some(source_receiver) = source_call.receiver() else {
            return;
        };
        let Some((target, existing)) =
            self.resolve_alias_assignment_source(class_name, &source_receiver, parse_result, scope)
        else {
            return;
        };
        let receiver_type = self.resolve_receiver_method_refs(&existing);
        if !Self::is_array_like_type(&receiver_type) {
            return;
        }
        let elem_type = Self::enumerable_element_type(&receiver_type);
        let (block_return, _control) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &[elem_type, Type::Integer],
            parse_result,
            scope,
        );
        self.write_alias_target(
            class_name,
            scope,
            &target,
            &existing,
            Type::Array(Some(Box::new(block_return))),
        );
    }
}
