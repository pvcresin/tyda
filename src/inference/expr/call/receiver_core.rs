//! Core methods on an explicit receiver whose results are more precise than their RBS signatures.

use super::*;

impl<'a> InferenceEngine<'a> {
    /// Reflection whose target is known statically: `ancestors`, `const_get`, `send` with a literal
    /// name, and `constantize`.
    pub(in crate::inference) fn infer_static_reflection_receiver_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            receiver_type,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let wrap = |ty: Type| call.wrap(ty);
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let result = 'recv: {
            if call_node.block().is_none()
                && let Some(ancestors_result) =
                    self.resolve_static_ancestors_return(safe_nav_receiver_type, method_name)
            {
                break 'recv wrap(ancestors_result);
            }
            if matches!(method_name, "const_get" | "const_defined?")
                && let Some(owner) =
                    Self::static_const_lookup_receiver_owner(safe_nav_receiver_type)
                && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if let Some(result) = self.infer_static_const_lookup_call(StaticConstLookupCall {
                    method_name,
                    args: &arg_list,
                    const_name_arg_idx: 0,
                    owner: &owner,
                    class_context: class_name,
                    parse_result,
                    scope,
                }) {
                    break 'recv wrap(result);
                }
            }
            if matches!(
                method_name,
                "send" | "public_send" | "__send__" | "try" | "try!"
            ) && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if let Some(first_arg) = arg_list.first()
                    && let Some(target_methods) = self.static_dispatch_names_from_arg(
                        class_name,
                        first_arg,
                        parse_result,
                        scope,
                    )
                {
                    if target_methods.len() == 1
                        && matches!(target_methods[0].as_str(), "const_get" | "const_defined?")
                        && let Some(owner) =
                            Self::static_const_lookup_receiver_owner(safe_nav_receiver_type)
                        && let Some(result) =
                            self.infer_static_const_lookup_call(StaticConstLookupCall {
                                method_name: &target_methods[0],
                                args: &arg_list,
                                const_name_arg_idx: 1,
                                owner: &owner,
                                class_context: class_name,
                                parse_result,
                                scope,
                            })
                    {
                        break 'recv wrap(result);
                    }
                    if target_methods.len() == 1
                        && matches!(
                            target_methods[0].as_str(),
                            "instance_variable_get"
                                | "instance_variable_set"
                                | "instance_variable_defined?"
                        )
                    {
                        let resolved_receiver =
                            self.try_resolve_receiver_inline(class_name, safe_nav_receiver_type);
                        let contexts =
                            self.ivar_reflection_contexts_for_receiver(&resolved_receiver);
                        if let Some(result) = self.infer_static_ivar_reflection_call(
                            class_name,
                            &target_methods[0],
                            &arg_list,
                            1,
                            &contexts,
                            false,
                            Some(safe_nav_receiver_type),
                            parse_result,
                            scope,
                        ) {
                            break 'recv wrap(result);
                        }
                    }
                    if target_methods.len() == 1
                        && matches!(
                            target_methods[0].as_str(),
                            "class_variable_get" | "class_variable_set" | "class_variable_defined?"
                        )
                    {
                        let resolved_receiver =
                            self.try_resolve_receiver_inline(class_name, safe_nav_receiver_type);
                        let owners =
                            Self::class_variable_reflection_owners_for_receiver(&resolved_receiver);
                        if let Some(result) = self.infer_static_class_variable_reflection_call(
                            class_name,
                            &target_methods[0],
                            &arg_list,
                            1,
                            &owners,
                            parse_result,
                            scope,
                        ) {
                            break 'recv wrap(result);
                        }
                    }
                    if let Some(target_class) = self.type_to_class_name(safe_nav_receiver_type) {
                        let method_is_singleton = Self::receiver_is_singleton_dispatch(
                            &receiver,
                            scope.singleton_dispatch,
                        );
                        self.add_static_dispatch_call_sites(
                            StaticDispatchCallSiteTarget {
                                class_name: &target_class,
                                method_names: &target_methods,
                                method_is_singleton,
                            },
                            &call_node,
                            parse_result,
                            class_name,
                            scope,
                        );
                    }
                    let mut results = Vec::new();
                    for target_method in target_methods {
                        self.push_method_name_argument_definition_snapshot_if_literal(
                            parse_result.source(),
                            first_arg,
                            safe_nav_receiver_type.clone(),
                            &target_method,
                        );
                        let mut resolved =
                            self.resolve_method_on_type(safe_nav_receiver_type, &target_method);
                        if resolved != Type::Untyped && Self::is_concrete(&resolved) {
                            if matches!(method_name, "try" | "try!")
                                && Self::contains_nil(receiver_type)
                            {
                                resolved =
                                    Type::from_type_vec_preserve_untyped(vec![resolved, Type::Nil]);
                            }
                            results.push(resolved);
                        } else {
                            let symbolic = Type::ReceiverMethodRef(
                                Box::new(safe_nav_receiver_type.clone()),
                                Sym::new(target_method),
                            );
                            if matches!(method_name, "try" | "try!") {
                                results.push(Type::from_type_vec_preserve_untyped(vec![
                                    symbolic,
                                    Type::Nil,
                                ]));
                            } else {
                                results.push(symbolic);
                            }
                        }
                    }
                    let result = Type::from_type_vec_preserve_untyped(results);
                    break 'recv wrap(result);
                }
            }

            if call_node.arguments().is_none()
                && let Some(result) = self.infer_static_constantize_call(
                    method_name,
                    safe_nav_receiver_type,
                    class_name,
                )
            {
                break 'recv wrap(result);
            }
            return None;
        };
        Some(result)
    }

    /// Core methods with results more precise than their RBS signatures, tried in order:
    /// constructors, lookups and indexing, collection methods, method and proc objects, and
    /// variable reflection.
    pub(in crate::inference) fn infer_core_receiver_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        if let Some(result) = self.infer_receiver_constructor_call(call, method_name) {
            return Some(result);
        }
        if let Some(result) = self.infer_receiver_lookup_call(call, method_name) {
            return Some(result);
        }
        if let Some(result) = self.infer_receiver_collection_call(call, method_name) {
            return Some(result);
        }
        if let Some(result) = self.infer_receiver_callable_call(call, method_name) {
            return Some(result);
        }
        self.infer_receiver_variable_reflection_call(call, method_name)
    }

    /// `new` on a class: generic instances, Struct and Data members, and `Class.new`.
    fn infer_receiver_constructor_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            let new_result = if method_name == "new" {
                let target_class_from_receiver = match &safe_nav_receiver_type {
                    Type::Singleton(name) => *name,
                    _ => Sym::new(self.resolve_constant_path(&receiver, parse_result)),
                };
                // `::Name` already names the top-level constant.
                let receiver_is_top_level_path = receiver
                    .as_constant_path_node()
                    .is_some_and(|path| path.parent().is_none());
                let target_class = if !target_class_from_receiver.contains("::")
                    && target_class_from_receiver != "Unknown"
                    && !receiver_is_top_level_path
                {
                    match self
                        .resolve_constant_type_in_scope(&target_class_from_receiver, class_name)
                    {
                        Type::Singleton(name) => name,
                        _ => target_class_from_receiver,
                    }
                } else {
                    target_class_from_receiver
                };
                let static_target_class = (target_class == "Unknown"
                    && matches!(
                        receiver,
                        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                    ))
                .then(|| {
                    let raw = String::from_utf8_lossy(receiver.location().as_slice());
                    match raw.trim_scope_prefix() {
                        "Array" => Some("Array"),
                        "Hash" => Some("Hash"),
                        "Set" => Some("Set"),
                        "Enumerator" => Some("Enumerator"),
                        "Enumerator::Lazy" => Some("Enumerator::Lazy"),
                        _ => None,
                    }
                })
                .flatten();
                let new_override_target = if target_class == "Unknown" {
                    static_target_class
                } else {
                    Some(target_class.as_str())
                };
                if new_override_target
                    .is_some_and(|target| self.singleton_method_has_source_override(target, "new"))
                {
                    None
                } else if (target_class == "Array" || static_target_class == Some("Array"))
                    && let Some(array_type) =
                        self.infer_array_new_type(class_name, &call_node, parse_result, scope)
                {
                    Some(array_type)
                } else if (target_class == "Hash" || static_target_class == Some("Hash"))
                    && let Some(hash_type) =
                        self.infer_hash_new_type(class_name, &call_node, parse_result, scope)
                {
                    Some(hash_type)
                } else if (target_class == "Set" || static_target_class == Some("Set"))
                    && let Some(set_type) =
                        self.infer_set_new_type(class_name, &call_node, parse_result, scope)
                {
                    Some(set_type)
                } else if (target_class == "Enumerator::Lazy"
                    || static_target_class == Some("Enumerator::Lazy"))
                    && let Some(lazy_enumerator_type) = self.infer_lazy_enumerator_new_type(
                        class_name,
                        &call_node,
                        parse_result,
                        scope,
                    )
                {
                    Some(lazy_enumerator_type)
                } else if (target_class == "Enumerator"
                    || static_target_class == Some("Enumerator"))
                    && let Some(enumerator_type) =
                        self.infer_enumerator_new_type(class_name, &call_node, parse_result, scope)
                {
                    Some(enumerator_type)
                } else if target_class == "Proc"
                    && let Some(block_raw) = call_node.block()
                    && let Some(block) = block_raw.as_block_node()
                {
                    Some(self.infer_proc_literal_type(
                        class_name,
                        ProcLiteral {
                            start: call_node.location().start_offset(),
                            params: block.parameters(),
                            body: block.body(),
                            kind: ProcKind::Proc,
                            hover_call_start: None,
                        },
                        parse_result,
                        scope,
                    ))
                } else if target_class == "Class" {
                    self.infer_class_new_type(class_name, node, parse_result, scope)
                } else if target_class != "Unknown" {
                    let (arg_types, kw_types) =
                        self.collect_call_arg_types_scoped(node, parse_result, class_name, scope);
                    self.record_arg_check_site(
                        &call_node,
                        parse_result,
                        safe_nav_receiver_type,
                        "new",
                        true,
                        class_name,
                        scope.method_name.as_deref(),
                        scope.method_context_singleton_dispatch,
                        &arg_types,
                        &kw_types,
                    );
                    let generic_new_args = (!self
                        .registry
                        .get_class_type_params(&target_class)
                        .is_empty())
                    .then(|| (arg_types.to_vec(), kw_types.clone()));
                    let block = self.infer_initialize_call_block(
                        &target_class,
                        class_name,
                        &call_node,
                        parse_result,
                        scope,
                    );
                    self.record_inferred_call_site_at(
                        &target_class,
                        {
                            let caller_context = Self::call_site_caller_context(
                                class_name, scope, &arg_types, &kw_types, None, &block,
                            );
                            let keyword_arg_types = kw_types
                                .into_iter()
                                .map(|(name, ty)| (name.into(), ty))
                                .collect();
                            CallSite {
                                method_name: "initialize".into(),
                                method_is_singleton: false,
                                arg_types,
                                keyword_arg_types,
                                keyword_rest_shape: None,
                                block: block.map(Box::new),
                                caller_context,
                                open_splat: None,
                                self_call: false,
                            }
                        },
                        Self::fact_span(&call_node.location()),
                    );
                    Some(
                        generic_new_args
                            .and_then(|(arg_types, kw_types)| {
                                self.generic_new_instance_type(&target_class, &arg_types, &kw_types)
                            })
                            .unwrap_or(Type::Class(target_class)),
                    )
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(result) = new_result {
                break 'recv wrap(result);
            }

            return None;
        };
        Some(result)
    }

    /// `class`, `Array.wrap`, `[]` on core classes and collections, regexp match data, and
    /// `constants`.
    fn infer_receiver_lookup_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            if method_name == "class"
                && let Some(result) = self.infer_class_method_result(
                    class_name,
                    &receiver,
                    safe_nav_receiver_type,
                    parse_result,
                )
            {
                break 'recv wrap(result);
            }

            if self.rails_feature_enabled()
                && method_name == "wrap"
                && matches!(&safe_nav_receiver_type, Type::Singleton(name) if name == "Array")
            {
                let arg_type = call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
                    .map(|arg| self.infer_node_type(class_name, &arg, parse_result, scope))
                    .unwrap_or(Type::Nil);
                break 'recv wrap(Self::active_support_array_wrap_type(arg_type));
            }

            if method_name == "[]"
                && matches!(&safe_nav_receiver_type, Type::Singleton(name) if name == "Hash")
                && let Some(hash_result) =
                    self.infer_hash_bracket_type(class_name, &call_node, parse_result, scope)
            {
                break 'recv wrap(hash_result);
            }

            if method_name == "[]"
                && matches!(&safe_nav_receiver_type, Type::Singleton(name) if name == "Set")
                && let Some(set_result) =
                    self.infer_set_bracket_type(class_name, &call_node, parse_result, scope)
            {
                break 'recv wrap(set_result);
            }

            if method_name == "[]"
                && let Some(array_result) = self.resolve_array_index(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
            {
                if array_result == Type::Untyped {
                    break 'recv wrap(array_result);
                }
                let rbs_allows = self.rbs_return_allows_call_node_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    &call_node,
                    class_name,
                    parse_result,
                    scope,
                    &array_result,
                );
                let static_integer_args = self.call_args_use_literal_float_integer_conversion(
                    class_name,
                    &call_node,
                    parse_result,
                    scope,
                );
                if rbs_allows || static_integer_args {
                    break 'recv wrap(array_result);
                }
            }

            if method_name == "[]"
                && let Some(record_result) = self.resolve_record_index(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
                && self.rbs_return_allows_call_node_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    &call_node,
                    class_name,
                    parse_result,
                    scope,
                    &record_result,
                )
            {
                self.record_missing_record_key_site(
                    safe_nav_receiver_type,
                    class_name,
                    &call_node,
                    parse_result,
                    scope,
                );
                break 'recv wrap(record_result);
            }

            if let Some(last_match_result) = self.resolve_regexp_last_match_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_call_node_refined_result(
                safe_nav_receiver_type,
                method_name,
                &call_node,
                class_name,
                parse_result,
                scope,
                &last_match_result,
            ) {
                break 'recv wrap(last_match_result);
            }

            if let Some(match_data_result) = self.resolve_match_data_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_call_node_refined_result(
                safe_nav_receiver_type,
                method_name,
                &call_node,
                class_name,
                parse_result,
                scope,
                &match_data_result,
            ) {
                break 'recv wrap(match_data_result);
            }

            if let Some(constants_result) = self.resolve_static_constants_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(constants_result);
            }

            return None;
        };
        Some(result)
    }

    /// Collection and string methods whose results follow from the receiver's shape: `fill`,
    /// `sample`, in-place changes, hash and set methods, static predicates, `compact`, `flatten`.
    fn infer_receiver_collection_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            if method_name == "fill"
                && let Some(array_result) = self.resolve_array_fill_call(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(array_result);
            }

            if method_name == "sample"
                && let Some(array_result) = self.resolve_array_sample_call(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
                && self.rbs_return_allows_call_node_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    &call_node,
                    class_name,
                    parse_result,
                    scope,
                    &array_result,
                )
            {
                break 'recv wrap(array_result);
            }

            if let Some(array_result) = self.resolve_array_mutating_read_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(array_result);
            }

            if let Some(array_result) = self.resolve_array_mutating_write_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(array_result);
            }

            if call_node.block().is_none()
                && Self::is_string_mutating_write_method(method_name)
                && matches!(
                    safe_nav_receiver_type,
                    Type::String | Type::LiteralString(_)
                )
            {
                // The result does not depend on the arguments, but they are expressions too.
                if let Some(arguments) = call_node.arguments() {
                    for argument in arguments.arguments().iter() {
                        self.infer_node_type(class_name, &argument, parse_result, scope);
                    }
                }
                // These mutate and return self; widen a literal receiver to `String` instead of echoing the stale pre-mutation literal (e.g. `s = ""; s << "x"`).
                break 'recv wrap(Type::String);
            }

            if let Some(hash_result) = self.resolve_hash_like_method(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && (!Self::hash_like_no_block_refinement_should_respect_rbs(
                method_name,
                &call_node,
            ) || self.rbs_return_allows_call_node_refined_result_inner(
                safe_nav_receiver_type,
                method_name,
                &call_node,
                class_name,
                parse_result,
                scope,
                call_node.block().is_some(),
                &hash_result,
            )) {
                break 'recv wrap(hash_result);
            }

            if let Some(predicate_result) = self.resolve_static_predicate_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_call_node_refined_result(
                safe_nav_receiver_type,
                method_name,
                &call_node,
                class_name,
                parse_result,
                scope,
                &predicate_result,
            ) {
                break 'recv wrap(predicate_result);
            }

            if let Some(cardinality_result) = self.resolve_static_cardinality_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_call_node_refined_result(
                safe_nav_receiver_type,
                method_name,
                &call_node,
                class_name,
                parse_result,
                scope,
                &cardinality_result,
            ) {
                break 'recv wrap(cardinality_result);
            }

            if let Some(set_result) = self.resolve_set_mutating_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(set_result);
            }

            if let Some(assoc_result) = self.resolve_assoc_like_method(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_call_node_refined_result(
                safe_nav_receiver_type,
                method_name,
                &call_node,
                class_name,
                parse_result,
                scope,
                &assoc_result,
            ) {
                break 'recv wrap(assoc_result);
            }

            if self.rails_feature_enabled()
                && method_name == "compact_blank"
                && call_node.arguments().is_none()
            {
                break 'recv wrap(Self::active_support_compact_blank_type(
                    safe_nav_receiver_type,
                ));
            }

            if method_name == "compact" && matches!(&safe_nav_receiver_type, Type::Tuple(_)) && {
                let compact_result = Self::strip_nil_from_array(safe_nav_receiver_type);
                self.rbs_return_allows_call_node_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    &call_node,
                    class_name,
                    parse_result,
                    scope,
                    &compact_result,
                )
            } {
                break 'recv wrap(Self::strip_nil_from_array(safe_nav_receiver_type));
            }

            if method_name == "flatten"
                && matches!(&safe_nav_receiver_type, Type::Tuple(_) | Type::Array(_))
                && let Some(flattened) = self.flatten_call_result(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
                && self.rbs_return_allows_call_node_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    &call_node,
                    class_name,
                    parse_result,
                    scope,
                    &flattened,
                )
            {
                break 'recv wrap(flattened);
            }

            return None;
        };
        Some(result)
    }

    /// Method objects (`method`, `instance_method`) and proc objects (`call`, `curry`, `to_proc`).
    fn infer_receiver_callable_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            if matches!(method_name, "method" | "public_method")
                && let Some(args) = call_node.arguments()
                && let Some(first_arg) = args.arguments().iter().next()
                && let Some(target_methods) =
                    self.static_dispatch_names_from_arg(class_name, &first_arg, parse_result, scope)
                && target_methods.len() == 1
            {
                let target_method = &target_methods[0];
                self.push_method_name_argument_definition_snapshot_if_literal(
                    parse_result.source(),
                    &first_arg,
                    safe_nav_receiver_type.clone(),
                    target_method,
                );
                if let Some(proc_type) = self.resolve_method_object_proc(
                    class_name,
                    safe_nav_receiver_type,
                    target_method,
                ) {
                    break 'recv wrap(proc_type);
                }
            }

            if matches!(method_name, "instance_method" | "public_instance_method")
                && let Some(owner_class) = self.unbound_method_owner_from_receiver(
                    class_name,
                    &receiver,
                    safe_nav_receiver_type,
                    parse_result,
                )
                && let Some(args) = call_node.arguments()
                && let Some(first_arg) = args.arguments().iter().next()
                && let Some(target_methods) =
                    self.static_dispatch_names_from_arg(class_name, &first_arg, parse_result, scope)
                && target_methods.len() == 1
            {
                let target_method = &target_methods[0];
                self.push_method_name_argument_definition_snapshot_if_literal(
                    parse_result.source(),
                    &first_arg,
                    Type::Class(Sym::new(&owner_class)),
                    target_method,
                );
                if let Some(proc_type) =
                    self.resolve_unbound_method_object_proc_for_owner(&owner_class, target_method)
                {
                    break 'recv wrap(proc_type);
                }
            }

            // A proc literal an earlier method stored in an ivar answers `call`
            // itself. A stored block (`@block = block`) stays as it was: its value
            // belongs to the method that received it.
            let ivar_proc = match &safe_nav_receiver_type {
                Type::IvarRef(ivar_name)
                    if !scope.singleton_dispatch
                        && matches!(method_name, "call" | "[]" | "yield") =>
                {
                    self.registry
                        .lookup_ivar_type(class_name, ivar_name.as_str())
                        .filter(
                            |ty| matches!(ty, Type::Proc(proc_type) if proc_type.literal.is_some()),
                        )
                }
                _ => None,
            };
            if let Type::Proc(proc_value) = ivar_proc.as_ref().unwrap_or(safe_nav_receiver_type) {
                let return_type = &proc_value.return_type;
                let literal = &proc_value.literal;
                if method_name == "to_proc" && call_node.arguments().is_none() {
                    break 'recv wrap(
                        safe_nav_receiver_type
                            .clone()
                            .with_callable_kind(CallableKind::Proc),
                    );
                }
                if method_name == "curry"
                    || (matches!(method_name, "freeze" | "dup" | "clone" | "itself")
                        && call_node.arguments().is_none()
                        && call_node.block().is_none())
                {
                    break 'recv wrap(safe_nav_receiver_type.clone());
                }
                if method_name == "arity" && call_node.arguments().is_none() {
                    break 'recv wrap(Type::Integer);
                }
                if method_name == "bind" && call_node.arguments().is_some() {
                    let bound_receiver = call_node
                        .arguments()
                        .and_then(|args| args.arguments().iter().next())
                        .map(|arg| self.infer_node_type(class_name, &arg, parse_result, scope))
                        .unwrap_or(Type::Untyped);
                    break 'recv wrap(
                        Type::proc(
                            proc_value.params.iter().skip(1).cloned().collect(),
                            Self::bind_first_positional_param_ref(return_type, &bound_receiver),
                            false,
                            None,
                        )
                        .with_callable_kind(CallableKind::Method),
                    );
                }
                if method_name == "bind_call" {
                    let mut arg_types = Vec::new();
                    if let Some(args) = call_node.arguments() {
                        for arg in args.arguments().iter() {
                            arg_types.push(self.infer_node_type(
                                class_name,
                                &arg,
                                parse_result,
                                scope,
                            ));
                        }
                    }
                    let substituted = Self::substitute_param_refs(return_type, &arg_types);
                    break 'recv wrap(self.resolve_receiver_method_refs(&substituted));
                }
                if matches!(method_name, "call" | "[]" | "yield") {
                    if call_node.block().is_none()
                        && call_node
                            .arguments()
                            .is_none_or(|args| args.arguments().iter().next().is_none())
                        && let Some(proc_receiver) = call_node.receiver()
                        && let Some((method_receiver_type, target_method)) = self
                            .direct_method_object_proc_target(
                                class_name,
                                &proc_receiver,
                                parse_result,
                                scope,
                            )
                        && let Some(result) = self.resolve_rbs_no_arg_method_return_on_type(
                            &method_receiver_type,
                            &target_method,
                            true,
                        )
                    {
                        break 'recv wrap(result);
                    }
                    if call_node.block().is_some()
                        && !call_node.is_safe_navigation()
                        && let Some(proc_receiver) = call_node.receiver()
                        && let Some((method_receiver_type, target_method)) = self
                            .direct_method_object_proc_target(
                                class_name,
                                &proc_receiver,
                                parse_result,
                                scope,
                            )
                        && let Some(result) = self.resolve_block_call_generic(
                            class_name,
                            &call_node,
                            &method_receiver_type,
                            &target_method,
                            parse_result,
                            scope,
                        )
                    {
                        break 'recv wrap(result);
                    }
                    let signature = literal.and_then(|id| self.proc_literals.get(&id)).cloned();
                    let result = if let Some(signature) = signature {
                        let result = self.call_proc_literal(
                            class_name,
                            &call_node,
                            return_type,
                            &signature,
                            parse_result,
                            scope,
                        );
                        if let Some(id) = *literal {
                            self.record_proc_literal_call(
                                &signature,
                                (id, &result),
                                &call_node,
                                parse_result,
                                class_name,
                                scope,
                            );
                        }
                        result
                    } else if proc_value.param_count() > 0 {
                        let mut arg_types = Vec::new();
                        if let Some(args) = call_node.arguments() {
                            for arg in args.arguments().iter() {
                                arg_types.push(self.infer_node_type(
                                    class_name,
                                    &arg,
                                    parse_result,
                                    scope,
                                ));
                            }
                        }
                        let substituted = Self::substitute_param_refs(return_type, &arg_types);
                        self.resolve_receiver_method_refs(&substituted)
                    } else {
                        return_type.clone()
                    };
                    break 'recv wrap(result);
                }
            }
            return None;
        };
        Some(result)
    }

    /// `instance_variable_get` / `class_variable_get` style reflection with static names.
    fn infer_receiver_variable_reflection_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
            if matches!(
                method_name,
                "instance_variable_get" | "instance_variable_set" | "instance_variable_defined?"
            ) && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                let resolved_receiver =
                    self.try_resolve_receiver_inline(class_name, safe_nav_receiver_type);
                let contexts = self.ivar_reflection_contexts_for_receiver(&resolved_receiver);
                if let Some(result) = self.infer_static_ivar_reflection_call(
                    class_name,
                    method_name,
                    &arg_list,
                    0,
                    &contexts,
                    false,
                    Some(safe_nav_receiver_type),
                    parse_result,
                    scope,
                ) {
                    break 'recv wrap(result);
                }
            }
            if matches!(
                method_name,
                "class_variable_get" | "class_variable_set" | "class_variable_defined?"
            ) && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                let resolved_receiver =
                    self.try_resolve_receiver_inline(class_name, safe_nav_receiver_type);
                let owners =
                    Self::class_variable_reflection_owners_for_receiver(&resolved_receiver);
                if let Some(result) = self.infer_static_class_variable_reflection_call(
                    class_name,
                    method_name,
                    &arg_list,
                    0,
                    &owners,
                    parse_result,
                    scope,
                ) {
                    break 'recv wrap(result);
                }
            }
            return None;
        };
        Some(result)
    }

    fn infer_class_new_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let call_node = node.as_call_node()?;
        let superclass = Self::class_new_superclass_name(node, parse_result)
            .map(|name| {
                let resolved = self.resolve_constant_type_in_scope(&name, class_name);
                match resolved {
                    Type::Singleton(sym) => Type::Singleton(sym),
                    _ => Type::Singleton(Sym::new(name.trim_scope_prefix())),
                }
            })
            .unwrap_or_else(|| Type::Singleton(Sym::new("Object")));
        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            let mut block_scope = scope.fork_for_block();
            // The block runs with self = the new class, which has no name to resolve methods on.
            block_scope.self_override = Some(Type::Class(Sym::new("Class")));
            if let Some(params_node) = block.parameters() {
                self.bind_call_block_param_types(
                    class_name,
                    &params_node,
                    std::slice::from_ref(&superclass),
                    parse_result,
                    &mut block_scope,
                );
            }
            if let Some(body) = block.body() {
                let _ =
                    self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
            }
        }
        Some(superclass)
    }
}
