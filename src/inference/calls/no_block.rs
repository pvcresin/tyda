//! Calls without a block resolved through RBS signatures.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_each_block_without_rbs(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        receiver_type: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let mut block_scope = scope.fork_for_block();
        let elem_type = Self::extract_element_type(receiver_type);
        let named_requireds =
            Self::extract_block_required_param_infos_from_source(block, parse_result);

        if !named_requireds.is_empty() {
            for (name, _, _) in &named_requireds {
                block_scope.set(name, elem_type.clone());
            }
            Self::set_named_block_param_definition_locations(
                &mut block_scope,
                &named_requireds,
                parse_result.source(),
            );
            self.record_named_block_param_hover_snapshots(
                class_name,
                scope,
                &named_requireds,
                &block_scope,
                parse_result.source(),
            );
        } else if let Some(params_node) = block.parameters() {
            if let Some(np) = params_node.as_numbered_parameters_node() {
                let max = np.maximum() as usize;
                for i in 0..max {
                    block_scope.set(&format!("_{}", i + 1), elem_type.clone());
                }
            } else if params_node.as_it_parameters_node().is_some() {
                block_scope.set("it", elem_type.clone());
            }
        }

        if let Some(body) = block.body() {
            let _ = self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
        }
    }

    pub(in crate::inference) fn resolve_no_block_generic(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_count: usize,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
    ) -> Option<Type> {
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        // A generic argument binds method type params through its declared type params.
        for arg_type in call_arg_types {
            if let Type::Generic { base, .. } = arg_type {
                self.ensure_class_available(base);
            }
        }

        if receiver_class == "Kernel"
            && method_name == "Array"
            && call_arg_count == 1
            && call_kw_arg_types.is_empty()
            && let [arg_type] = call_arg_types
        {
            // RBS declares `Array[T]` for every argument but `nil`, so an exact shape widens.
            return Some(match self.splat_array(vec![arg_type.clone()]) {
                Type::Tuple(elems) if !elems.is_empty() => {
                    Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(elems))))
                }
                other => other,
            });
        }

        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut class_type_vars =
            self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(
            &receiver_class,
            &receiver_type_args,
            &mut class_type_vars,
        );
        self.seed_source_each_elem_type_var(&receiver_class, &mut class_type_vars);

        let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
        let hide_kernel_function =
            receiver_class != "Kernel" && self.is_private_kernel_method(method_name);
        let mut direct_overloads =
            self.collect_owned_rbs_overloads(&receiver_class, method_name, prefer_singleton, false);
        if hide_kernel_function {
            direct_overloads.retain(|overload| overload.owner_class != "Kernel");
        }
        let has_type_vars = !class_type_vars.is_empty()
            || direct_overloads.iter().any(|overload| {
                !self
                    .class_type_vars_for_method_owner(
                        &receiver_class,
                        receiver_type,
                        &overload.owner_class,
                    )
                    .is_empty()
            });
        // Non-generic receivers only need this function when the receiver itself defines a mix of block and no-block overloads (e.g. Integer#times).
        // We intentionally ignore fallback overloads from Enumerable/Object etc.
        if !has_type_vars {
            let has_method_type_param_overload = direct_overloads
                .iter()
                .any(|mt| !mt.method_type.type_params.is_empty());
            let has_block_overload = direct_overloads
                .iter()
                .any(|mt| mt.method_type.block.is_some());
            let has_no_block_overload = direct_overloads
                .iter()
                .any(|mt| mt.method_type.block.is_none());
            let can_resolve_from_direct_overloads =
                has_method_type_param_overload || (has_block_overload && has_no_block_overload);
            if !can_resolve_from_direct_overloads {
                return None;
            }
        }

        if let Some(result) = self.resolve_no_block_generic_overloads(
            &direct_overloads,
            receiver_type,
            &receiver_class,
            method_name,
            call_arg_count,
            call_arg_types,
            call_kw_arg_types,
            &class_type_vars,
        ) {
            return Some(result);
        }

        let mut all_overloads =
            self.collect_owned_rbs_overloads(&receiver_class, method_name, prefer_singleton, true);
        if hide_kernel_function {
            all_overloads.retain(|overload| overload.owner_class != "Kernel");
        }
        self.resolve_no_block_generic_overloads(
            &all_overloads,
            receiver_type,
            &receiver_class,
            method_name,
            call_arg_count,
            call_arg_types,
            call_kw_arg_types,
            &class_type_vars,
        )
    }

    pub(in crate::inference) fn synthetic_framework_method_return(
        &self,
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        self.synthetic_active_record_method_return(receiver_type, method_name)
            .or_else(|| self.synthetic_action_controller_method_return(receiver_type, method_name))
            .or_else(|| self.synthetic_action_mailer_method_return(receiver_type, method_name))
            .or_else(|| {
                self.synthetic_active_support_hash_method_return(receiver_type, method_name)
            })
    }

    /// Ruby raises NoMethodError when a receiver other than `self` calls a private method. A
    /// class known only by name, or a workspace class from another file, may define the method
    /// where this file cannot see it, so the call waits for that definition. A framework or DSL
    /// plugin return for the method still applies.
    pub(in crate::inference) fn explicit_receiver_private_reach(
        &mut self,
        receiver: &Node<'_>,
        receiver_type: &Type,
        method_name: &str,
    ) -> PrivateReach {
        if matches!(receiver, Node::SelfNode { .. }) {
            return PrivateReach::None;
        }
        self.private_reach_on_type(receiver_type, method_name)
    }

    pub(in crate::inference) fn private_reach_on_type(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
    ) -> PrivateReach {
        if !matches!(
            receiver_type,
            Type::Class(_) | Type::Generic { .. } | Type::Singleton(_)
        ) {
            return PrivateReach::None;
        }
        let Some(class_name) = self.type_to_class_name(receiver_type) else {
            return PrivateReach::None;
        };
        self.ensure_class_available(&class_name);
        let is_singleton = matches!(receiver_type, Type::Singleton(_));
        if Self::first_method_owner_is_private(
            &self.registry,
            &class_name,
            method_name,
            is_singleton,
        ) != Some(true)
            || self
                .synthetic_framework_method_return(receiver_type, method_name)
                .is_some()
            || self
                .dsl_plugin_method_return_override(receiver_type, method_name)
                .is_some()
            || self
                .dsl_plugin_method_return(receiver_type, method_name)
                .is_some()
        {
            return PrivateReach::None;
        }
        let Some(data) = self.registry.class_data_for(&class_name) else {
            return PrivateReach::DefinedElsewhere;
        };
        let workspace_defined = data.user_defined
            || self
                .external_rbs
                .and_then(|external| external.class_data_for(&class_name))
                .is_some_and(|external| external.user_defined);
        if !data.has_type_substance()
            || (workspace_defined
                && !self
                    .registry
                    .file_contribution_names()
                    .contains(&class_name))
        {
            return PrivateReach::DefinedElsewhere;
        }
        PrivateReach::Raises
    }

    fn first_method_owner_is_private(
        registry: &TypeRegistry,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<bool> {
        registry
            .resolve_method_call_owners(class_name, method_name, is_singleton)
            .first()
            .map(|(owner, singleton)| {
                registry.method_visibility(owner, method_name, *singleton)
                    == Some(Visibility::Private)
            })
    }

    /// A private Kernel instance method, such as a `def self?.x` module function, cannot be
    /// reached through an explicit receiver.
    pub(in crate::inference) fn is_private_kernel_method(&self, method_name: &str) -> bool {
        self.registry
            .method_visibility("Kernel", method_name, false)
            == Some(Visibility::Private)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_no_block_generic_overloads(
        &mut self,
        overloads: &[RbsMethodTypeWithOwner],
        receiver_type: &Type,
        receiver_class: &str,
        method_name: &str,
        call_arg_count: usize,
        call_arg_types: &[Type],
        call_kw_arg_types: &HashMap<String, Type>,
        class_type_vars: &HashMap<String, Type>,
    ) -> Option<Type> {
        let mut relation_cache = HashMap::new();
        let call_matches = |mt: &&RbsMethodTypeWithOwner, relation_cache: &mut RbsRelationCache| {
            Self::rbs_function_type_accepts_positional_arg_count(
                &mt.method_type.function_type,
                call_arg_count,
            ) && self.rbs_method_type_accepts_call(
                &mt.method_type,
                call_arg_types,
                call_kw_arg_types,
                receiver_type,
                relation_cache,
            )
        };

        // Method-level type vars (e.g. Array[Integer]#zip([String]) -> Array[[Integer, String | nil]])
        // Try these FIRST so that fully-resolved overloads win over untyped fallback overloads.
        let method_type_param_overloads: Vec<_> = overloads
            .iter()
            .filter(|mt| {
                Self::rbs_method_type_callable_without_block(&mt.method_type)
                    && !mt.method_type.type_params.is_empty()
            })
            .filter(|mt| call_matches(mt, &mut relation_cache))
            .collect();
        // An argument that resolves later can still select a plain overload, so a generic one
        // only answers when no plain overload accepts the call.
        let args_are_deferred = call_arg_types
            .iter()
            .chain(call_kw_arg_types.values())
            .any(Self::is_unresolved_call_arg_type);
        let plain_overload_accepts = args_are_deferred
            && overloads
                .iter()
                .filter(|mt| {
                    Self::rbs_method_type_callable_without_block(&mt.method_type)
                        && mt.method_type.type_params.is_empty()
                })
                .any(|mt| call_matches(&mt, &mut relation_cache));
        let method_type_param_overloads = if plain_overload_accepts {
            Vec::new()
        } else {
            method_type_param_overloads
        };

        for overload in method_type_param_overloads.iter() {
            let rbs_mt = &overload.method_type;
            let mut type_vars = self.class_type_vars_for_method_owner(
                receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in class_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            self.resolve_method_type_params_from_arg_types(
                rbs_mt,
                call_arg_types,
                call_kw_arg_types,
                receiver_type,
                &mut type_vars,
            );
            // Skip if any method-level type param was not resolved from call args.
            // Without this guard, substitute_rbs_type_vars would silently drop unresolved vars from unions, producing a partially-correct type.
            if !rbs_mt
                .type_params
                .iter()
                .all(|p| type_vars.contains_key(p.as_str()))
            {
                continue;
            }
            let result = Self::substitute_rbs_return_type_vars(
                &rbs_mt.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            let result = if result != Type::Untyped
                && rbs_mt
                    .annotations
                    .iter()
                    .any(|a| a == "implicitly-returns-nil")
            {
                result.union_with(Type::Nil)
            } else {
                result
            };

            if Self::is_concrete(&result) && result != Type::Untyped {
                return Some(result);
            }
        }

        // Class-level type vars only, as fallback (e.g. Array[Integer]#first -> Integer?)
        let no_block_overloads: Vec<_> = overloads
            .iter()
            .filter(|mt| mt.method_type.block.is_none() && mt.method_type.type_params.is_empty())
            .filter(|mt| call_matches(mt, &mut relation_cache))
            .collect();
        let block_overloads: Vec<_> = overloads
            .iter()
            .filter(|mt| {
                mt.method_type.block.is_some()
                    && Self::rbs_method_type_callable_without_block(&mt.method_type)
                    && mt.method_type.type_params.is_empty()
            })
            .filter(|mt| call_matches(mt, &mut relation_cache))
            .collect();

        // An argument that resolves later can still select any accepted overload.
        if args_are_deferred
            && let Some((first, rest)) = no_block_overloads.split_first()
            && rest.iter().any(|overload| {
                overload.owner_class == first.owner_class
                    && TypeRegistry::rbs_return_without_nil(
                        &overload.method_type.function_type.return_type,
                    ) != TypeRegistry::rbs_return_without_nil(
                        &first.method_type.function_type.return_type,
                    )
            })
        {
            return None;
        }

        for overload in no_block_overloads.iter().chain(block_overloads.iter()) {
            let rbs_mt = &overload.method_type;
            let mut type_vars = self.class_type_vars_for_method_owner(
                receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in class_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            let result = Self::substitute_rbs_return_type_vars(
                &rbs_mt.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            let result = if result != Type::Untyped
                && rbs_mt
                    .annotations
                    .iter()
                    .any(|a| a == "implicitly-returns-nil")
            {
                result.union_with(Type::Nil)
            } else {
                result
            };

            if Self::is_concrete(&result) && result != Type::Untyped {
                let result = if method_name == "compact" {
                    Self::strip_nil_from_array(&result)
                } else {
                    result
                };
                return Some(result);
            }
        }

        None
    }

    pub(in crate::inference) fn resolve_forwarded_receiver_call(
        &mut self,
        receiver_type: &Type,
        receiver_node: &Node<'_>,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        let receiver_class = self.type_to_class_name(receiver_type)?;
        let method_is_singleton =
            Self::receiver_is_singleton_dispatch(receiver_node, scope.singleton_dispatch);
        let method =
            self.registry
                .lookup_method_def(&receiver_class, &method_name, method_is_singleton)?;
        let (forwarded_receiver, forwarded_name, nilable) =
            Self::extract_forwarded_receiver_method(&method.raw_return_type)?;
        let forwarded_receiver = self.try_resolve_receiver_inline(class_name, &forwarded_receiver);
        let forwarded_receiver = self.resolve_receiver_method_refs(&forwarded_receiver);
        // A forwarded call takes this call's arguments without a block, so a method that no
        // such call reaches (`items.filter { }`) is not a forward. A receiver still unknown
        // cannot show that.
        if matches!(
            forwarded_receiver,
            Type::MethodReturnRef(..)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(..)
                | Type::Untyped
        ) {
            return None;
        }
        if let Some(forwarded_class) = self.type_to_class_name(&forwarded_receiver) {
            self.ensure_class_available(&forwarded_class);
            let arg_count = Self::call_node_positional_arg_count(call_node);
            let overloads = self.collect_owned_rbs_overloads(
                &forwarded_class,
                &forwarded_name,
                matches!(forwarded_receiver, Type::Singleton(_)),
                false,
            );
            let blockless: Vec<_> = overloads
                .iter()
                .filter(|overload| {
                    Self::rbs_method_type_callable_without_block(&overload.method_type)
                        && Self::rbs_function_type_accepts_positional_arg_count(
                            &overload.method_type.function_type,
                            arg_count,
                        )
                })
                .collect();
            // An iterator's block-less `Enumerator` says nothing about a call that had a block.
            let iterator_without_block = overloads
                .iter()
                .any(|overload| overload.method_type.block.is_some())
                && blockless.iter().all(|overload| {
                    matches!(
                        &overload.method_type.function_type.return_type,
                        rbs_ir::RbsType::Class(name, _)
                            if name.trim_start_matches("::").starts_with("Enumerator")
                    )
                });
            if !overloads.is_empty() && (blockless.is_empty() || iterator_without_block) {
                return None;
            }
        }

        let mut result = if forwarded_name == "[]" {
            self.resolve_array_index(
                class_name,
                &forwarded_receiver,
                call_node,
                parse_result,
                scope,
            )
            .or_else(|| {
                self.resolve_record_index(
                    class_name,
                    &forwarded_receiver,
                    call_node,
                    parse_result,
                    scope,
                )
            })
        } else {
            None
        };

        if result.is_none() {
            result = self.resolve_overloaded_call(
                call_node,
                &forwarded_receiver,
                &forwarded_name,
                class_name,
                parse_result,
                scope,
                None,
            );
        }

        if result.is_none() {
            let resolved = self.resolve_method_on_type(&forwarded_receiver, &forwarded_name);
            if resolved != Type::Untyped && Self::is_concrete(&resolved) {
                result = Some(resolved);
            }
        }

        result.map(|ty| {
            if nilable {
                ty.union_with(Type::Nil)
            } else {
                ty
            }
        })
    }

    fn extract_forwarded_receiver_method(ty: &Type) -> Option<(Type, String, bool)> {
        match ty {
            Type::ReceiverMethodRef(receiver, method_name) => Some((
                (*receiver.clone()),
                (method_name.clone()).to_string(),
                false,
            )),
            Type::Union(parts) => {
                let mut forwarded: Option<(Type, String)> = None;
                let mut nilable = false;
                for part in parts {
                    if *part == Type::Nil {
                        nilable = true;
                        continue;
                    }
                    let (receiver, method_name, part_nilable) =
                        Self::extract_forwarded_receiver_method(part)?;
                    nilable |= part_nilable;
                    match &forwarded {
                        Some((existing_receiver, existing_name))
                            if existing_receiver != &receiver || existing_name != &method_name =>
                        {
                            return None;
                        }
                        Some(_) => {}
                        None => forwarded = Some((receiver, method_name)),
                    }
                }
                forwarded.map(|(receiver, method_name)| (receiver, method_name, nilable))
            }
            _ => None,
        }
    }
}
