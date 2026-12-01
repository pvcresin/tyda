//! Calls with blocks resolved through RBS signatures.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_instance_eval_block(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;

        let mut block_scope = scope.fork_for_block();
        block_scope.self_override =
            Some(self.instance_eval_block_self_type(class_name, receiver_type));
        self.bind_instance_exec_block_params(
            class_name,
            call_node,
            method_name,
            &block,
            parse_result,
            scope,
            &mut block_scope,
        );

        let return_type = if let Some(body) = block.body() {
            self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope)
        } else {
            Type::Nil
        };
        Some(return_type)
    }

    pub(in crate::inference) fn instance_eval_block_self_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
    ) -> Type {
        let normalized = Self::normalize_union_receiver(receiver_type);
        self.try_resolve_receiver_inline(class_name, &normalized)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn bind_instance_exec_block_params(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        block_scope: &mut Scope,
    ) {
        if method_name != "instance_exec" {
            return;
        }
        let Some(params_node) = block.parameters() else {
            return;
        };
        let (arg_types, _) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        self.bind_block_param_types(
            class_name,
            &params_node,
            &arg_types,
            parse_result,
            block_scope,
        );
    }

    fn block_body_is_direct_break(block: &ruby_prism::BlockNode<'_>) -> bool {
        let Some(body) = block.body() else {
            return false;
        };
        if matches!(body, Node::BreakNode { .. }) {
            return true;
        }
        let Some(statements) = body.as_statements_node() else {
            return false;
        };
        let mut nodes = statements.body().iter();
        nodes
            .next()
            .is_some_and(|node| matches!(node, Node::BreakNode { .. }))
            && nodes.next().is_none()
    }

    fn integer_times_has_source_override(&self) -> bool {
        self.registry
            .resolve_instance_method_call_owners("Integer", "times")
            .first()
            .and_then(|owner| self.registry.lookup_method_def(owner, "times", false))
            .is_some_and(|method| !method.origin.is_rbs_file_source())
    }

    fn block_call_receiver_is_known_empty_array(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        let Some(receiver) = call_node.receiver() else {
            return false;
        };
        match &receiver {
            Node::ArrayNode { .. } => receiver
                .as_array_node()
                .is_some_and(|array| array.elements().is_empty()),
            Node::LocalVariableReadNode { .. } => {
                let local = receiver
                    .as_local_variable_read_node()
                    .expect("must be LocalVariableReadNode");
                let name = String::from_utf8_lossy(local.name().as_slice()).to_string();
                let is_parameter = scope
                    .method_name
                    .as_deref()
                    .and_then(|method_name| {
                        self.registry.lookup_method_def(
                            class_name,
                            method_name,
                            scope.singleton_dispatch,
                        )
                    })
                    .is_some_and(|method| {
                        method.param_infos.iter().any(|param| param.name == name)
                    });
                !is_parameter
                    && matches!(scope.get(&name), Some(Type::Tuple(elements)) if elements.is_empty())
            }
            Node::CallNode { .. } => {
                let receiver_call = receiver.as_call_node().expect("must be CallNode");
                let method_name =
                    String::from_utf8_lossy(receiver_call.name().as_slice()).to_string();
                let method_receiver = receiver_call.receiver();
                let method_is_singleton =
                    method_receiver
                        .as_ref()
                        .map_or(scope.singleton_dispatch, |method_receiver| {
                            Self::receiver_is_singleton_dispatch(
                                method_receiver,
                                scope.singleton_dispatch,
                            )
                        });
                let receiver_class = method_receiver
                    .as_ref()
                    .and_then(|method_receiver| {
                        let receiver_type =
                            self.infer_node_type(class_name, method_receiver, parse_result, scope);
                        self.type_to_class_name(&receiver_type)
                    })
                    .unwrap_or_else(|| class_name.to_string());
                let Some((owner, is_singleton)) = self
                    .registry
                    .resolve_method_call_owners(&receiver_class, &method_name, method_is_singleton)
                    .first()
                    .cloned()
                else {
                    return false;
                };
                self.registry
                    .lookup_method_def(&owner, &method_name, is_singleton)
                    .is_some_and(|method| {
                        matches!(method.raw_return_type, Type::Tuple(ref elements) if elements.is_empty())
                            && method.param_infos.is_empty()
                            && method.attr_ivar.is_none()
                            && !self.registry.is_pure_ivar_reader_method(
                                &owner,
                                &method_name,
                                is_singleton,
                            )
                    })
            }
            _ => false,
        }
    }

    /// A block call whose arguments fit an RBS overload infers its block from that signature.
    /// When the declaration alone gives no parameter type, a first pass would see only
    /// `untyped` and multiply the work at each nesting level.
    pub(in crate::inference) fn block_call_uses_rbs_signature(
        &mut self,
        target_class: &str,
        method_name: &str,
        method_is_singleton: bool,
        receiver_type: &Type,
        (arg_types, kw_types): (&[Type], &HashMap<String, Type>),
        call_node: &ruby_prism::CallNode<'_>,
    ) -> bool {
        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return false;
        };
        if self.registry.method_call_has_user_source_definition(
            target_class,
            method_name,
            method_is_singleton,
        ) {
            return false;
        }
        let (dispatch_owner, dispatch_is_singleton) =
            self.block_dispatch_owner(target_class, method_name, method_is_singleton);
        let declared_param_types = self.resolve_user_defined_block_param_types(
            &dispatch_owner,
            method_name,
            dispatch_is_singleton,
            0,
        );
        if declared_param_types.is_some_and(|types| types.iter().any(|ty| *ty != Type::Untyped)) {
            return false;
        }
        let overloads = self.collect_owned_rbs_overloads(
            target_class,
            method_name,
            matches!(receiver_type, Type::Singleton(_)),
            false,
        );
        let block_shape = Self::hover_block_shape(&block);
        let mut relation_cache = HashMap::new();
        overloads.iter().any(|overload| {
            overload.method_type.block.is_some()
                && Self::hover_overload_accepts_block_shape(
                    &overload.method_type,
                    true,
                    Some(&block_shape),
                )
                && self.rbs_method_type_accepts_call(
                    &overload.method_type,
                    arg_types,
                    kw_types,
                    receiver_type,
                    &mut relation_cache,
                )
        })
    }

    pub(in crate::inference) fn resolve_block_call_generic(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if method_name == "times"
            && !self.integer_times_has_source_override()
            && matches!(receiver_type, Type::LiteralInteger(count) if *count <= 0)
        {
            return Some(receiver_type.clone());
        }
        let block_node_raw = call_node.block()?;
        let block = block_node_raw.as_block_node()?;
        // A `nil` arm that has no such method raises, so the other arms decide the result. An
        // instance variable's `nil` may only be its type before assignment, so it stays.
        let receiver_type = &if matches!(receiver_type, Type::Union(parts) if parts.contains(&Type::Nil))
            && !call_node
                .receiver()
                .is_some_and(|receiver| receiver.as_instance_variable_read_node().is_some())
            && self.type_responds_to_method(&Type::Nil, method_name) == Some(false)
        {
            Self::remove_nil(receiver_type)
        } else {
            receiver_type.clone()
        };
        let normalized = Self::normalize_union_receiver(receiver_type);
        // Block-iterating methods (`map`/`select`/...) need the receiver's concrete element type to thread through the block.
        // A deferred instance-variable or method-return receiver (e.g.
        let receiver_type = &self.try_resolve_receiver_inline(class_name, &normalized);
        // A union of different classes runs the block call on each, as Ruby dispatches on the
        // runtime value; the block-less overload (an Enumerator) is not the answer.
        if let Type::Union(members) = receiver_type
            && members.len() > 1
            && let Some(member_classes) = members
                .iter()
                .map(|member| {
                    (!matches!(member, Type::Nil | Type::Untyped))
                        .then(|| self.type_to_class_name(member))
                        .flatten()
                })
                .collect::<Option<HashSet<String>>>()
            && member_classes.len() > 1
        {
            // Each class's walk only computes its return. The block runs once at runtime, so
            // diagnostics and hovers come from the walk with the whole union.
            let members = members.clone();
            let block_offset = block.location().start_offset();
            let block_was_walked = self.value_walked_blocks.contains(&block_offset);
            let observations = self.suspend_source_observations();
            let results: Option<Vec<Type>> = members
                .iter()
                .map(|member| {
                    self.resolve_block_call_generic(
                        class_name,
                        call_node,
                        member,
                        method_name,
                        parse_result,
                        scope,
                    )
                })
                .collect();
            self.resume_source_observations(observations);
            if !block_was_walked {
                self.value_walked_blocks.remove(&block_offset);
            }
            return results.map(Type::from_type_vec);
        }
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        self.ensure_class_available("Enumerable");
        let has_source_override = matches!(method_name, "map" | "collect" | "map!" | "collect!")
            && self.instance_method_has_source_override(&receiver_class, method_name);
        if has_source_override {
            return None;
        }
        if matches!(method_name, "map" | "collect" | "map!" | "collect!")
            && matches!(receiver_type, Type::Tuple(elements) if elements.is_empty())
            && self.block_call_receiver_is_known_empty_array(
                class_name,
                call_node,
                parse_result,
                scope,
            )
        {
            return Some(Type::Tuple(Vec::new()));
        }
        let prefer_singleton = matches!(receiver_type, Type::Singleton(_));
        let rbs_overloads =
            self.collect_owned_rbs_overloads(&receiver_class, method_name, prefer_singleton, true);
        if rbs_overloads.is_empty() {
            if method_name == "each" {
                self.infer_each_block_without_rbs(
                    class_name,
                    &block,
                    receiver_type,
                    parse_result,
                    scope,
                );
                return Some(receiver_type.clone());
            }
            return None;
        }

        let (call_arg_types, call_kw_arg_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        // An instance variable not known yet is an open argument: the block picks the overload.
        let call_arg_types: Vec<Type> = call_arg_types
            .iter()
            .map(
                |ty| match self.resolve_known_ivar_ref(ty, class_name, scope) {
                    Type::IvarRef(_) => Type::Untyped,
                    resolved => resolved,
                },
            )
            .collect();
        let block_shape = if self.record_hover_snapshots {
            call_node
                .block()
                .and_then(|block| block.as_block_node())
                .map(|block| Self::hover_block_shape(&block))
        } else {
            None
        };
        let call_arg_count = call_arg_types.len();
        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut base_type_vars =
            self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(
            &receiver_class,
            &receiver_type_args,
            &mut base_type_vars,
        );
        self.seed_source_each_elem_type_var(&receiver_class, &mut base_type_vars);
        let mut relation_cache = HashMap::new();
        let rbs_mt = rbs_overloads
            .iter()
            .find(|mt| {
                Self::hover_overload_accepts_block_shape(
                    &mt.method_type,
                    true,
                    block_shape.as_ref(),
                ) && mt.method_type.block.is_some()
                    && self.rbs_method_type_accepts_call(
                        &mt.method_type,
                        &call_arg_types,
                        &call_kw_arg_types,
                        receiver_type,
                        &mut relation_cache,
                    )
            })
            .cloned();

        let Some(rbs_mt) = rbs_mt else {
            return self.resolve_block_call_from_enumerator_return(EnumeratorBlockFallback {
                class_name,
                block: &block,
                call_node,
                receiver_class: &receiver_class,
                receiver_type,
                rbs_overloads: &rbs_overloads,
                call_arg_types: &call_arg_types,
                call_kw_arg_types: &call_kw_arg_types,
                base_type_vars: &base_type_vars,
                parse_result,
                scope,
            });
        };
        let rbs_block = rbs_mt.method_type.block.as_ref()?;

        let mut type_vars = self.class_type_vars_for_method_owner(
            &receiver_class,
            receiver_type,
            &rbs_mt.owner_class,
        );
        for (name, ty) in base_type_vars {
            type_vars.entry(name).or_insert(ty);
        }

        if !rbs_mt.method_type.type_params.is_empty() {
            self.resolve_method_type_params_from_arg_types_without_bound_fallback(
                &rbs_mt.method_type,
                &call_arg_types,
                &call_kw_arg_types,
                receiver_type,
                &mut type_vars,
            );
        }

        let ruby_param_count = Self::block_positional_param_count(&block);

        let block_param_types = Self::substitute_rbs_function_positional_param_types(
            &rbs_block.function_type,
            &type_vars,
            receiver_type,
            ruby_param_count,
        );
        let block_keyword_param_types = Self::substitute_rbs_function_keyword_param_types(
            &rbs_block.function_type,
            &type_vars,
            receiver_type,
        );
        let effective_block_param_types = Self::effective_rbs_block_param_types(
            block_param_types,
            ruby_param_count,
            receiver_type,
        );
        let effective_block_param_types = self
            .refine_grep_block_param_types(
                class_name,
                receiver_type,
                method_name,
                call_node,
                parse_result,
                scope,
            )
            .or_else(|| {
                self.refine_hash_entry_block_param_types(
                    receiver_type,
                    method_name,
                    ruby_param_count,
                )
            })
            .or_else(|| {
                self.refine_fetch_block_param_types(
                    class_name,
                    receiver_type,
                    method_name,
                    call_node,
                    ruby_param_count,
                    parse_result,
                    scope,
                )
            })
            .or_else(|| {
                Self::refine_to_h_block_param_types(receiver_type, method_name, ruby_param_count)
            })
            .or_else(|| {
                if !matches!(method_name, "each_slice" | "each_cons") {
                    return None;
                }
                let window_size =
                    self.enumerable_window_size(call_node, class_name, parse_result, scope);
                Self::refine_enumerable_window_block_param_types(
                    receiver_type,
                    method_name,
                    ruby_param_count,
                    window_size,
                )
            })
            .unwrap_or(effective_block_param_types);
        let effective_block_param_types = match block.parameters() {
            Some(params) => self
                .separately_yielded_param_types(&params, &effective_block_param_types)
                .into_owned(),
            None => effective_block_param_types,
        };
        let init_type = self.get_init_arg_type(call_node, class_name, parse_result, scope);
        let mutable_init_type = if Self::uses_mutable_seed_arg(method_name) {
            self.get_mutable_init_arg_type(call_node, class_name, parse_result, scope)
        } else {
            init_type.clone()
        };
        let init_arg_alias = if Self::uses_mutable_seed_arg(method_name) {
            self.get_init_arg_alias(call_node, class_name, parse_result, scope)
        } else {
            None
        };

        let mut block_scope = scope.fork_for_block();
        if let Some(self_type) =
            Self::substitute_rbs_block_self_type(rbs_block, &type_vars, receiver_type)
        {
            block_scope.self_override = Some(self_type);
        }
        let mut each_with_object_accumulator_name: Option<String> = None;
        let mut tap_receiver_alias: Option<AliasTarget> = None;
        let mut tap_block_param_name: Option<String> = None;
        let tap_receiver_type = if method_name == "tap" {
            if let Some(receiver) = call_node.receiver() {
                tap_receiver_alias = self
                    .resolve_alias_assignment_source(class_name, &receiver, parse_result, scope)
                    .map(|(target, _)| target);
                Self::mutable_accumulator_seed_type(&receiver, receiver_type.clone())
            } else {
                receiver_type.clone()
            }
        } else {
            receiver_type.clone()
        };

        let named_requireds =
            Self::extract_block_required_param_infos_from_source(&block, parse_result);
        let has_only_simple_positional_params = block
            .parameters()
            .is_some_and(|params| Self::block_has_only_simple_positional_params(&params));
        let has_only_plain_required_params = block
            .parameters()
            .is_some_and(|params| Self::block_has_only_plain_required_params(&params));
        let is_reduce = Self::is_reduce_like(method_name);
        let is_each_with_object = Self::is_each_with_object_like(method_name);
        if has_only_plain_required_params && !named_requireds.is_empty() {
            if is_reduce && named_requireds.len() >= 2 {
                if let Some(name) = named_requireds.first().map(|(name, _, _)| name.clone()) {
                    let acc_type = mutable_init_type.clone().unwrap_or_else(|| {
                        effective_block_param_types
                            .first()
                            .cloned()
                            .unwrap_or(Type::Untyped)
                    });
                    let acc_alias = if init_type.is_some() {
                        init_arg_alias.clone()
                    } else {
                        None
                    };
                    Self::set_block_param_or_alias(&mut block_scope, &name, acc_type, acc_alias);
                }
                if let Some(name) = named_requireds.get(1).map(|(name, _, _)| name.clone()) {
                    let elem_type = effective_block_param_types
                        .get(1)
                        .cloned()
                        .or_else(|| effective_block_param_types.first().cloned())
                        .unwrap_or_else(|| Self::extract_element_type(receiver_type));
                    let elem_type = if matches!(elem_type, Type::Untyped) {
                        Self::extract_element_type(receiver_type)
                    } else {
                        elem_type
                    };
                    block_scope.set(&name, elem_type);
                }
            } else if is_each_with_object && named_requireds.len() >= 2 {
                if let Some(name) = named_requireds.first().map(|(name, _, _)| name.clone()) {
                    let elem_type = Self::extract_element_type(receiver_type);
                    block_scope.set(&name, elem_type);
                }
                if let Some(name) = named_requireds.get(1).map(|(name, _, _)| name.clone()) {
                    let obj_type = mutable_init_type.clone().unwrap_or(Type::Untyped);
                    Self::set_block_param_or_alias(
                        &mut block_scope,
                        &name,
                        obj_type,
                        init_arg_alias.clone(),
                    );
                    each_with_object_accumulator_name = Some(name);
                }
            } else if method_name == "each_with_index" && named_requireds.len() >= 2 {
                if let Some(name) = named_requireds.first().map(|(name, _, _)| name.clone()) {
                    let elem_type = effective_block_param_types
                        .first()
                        .cloned()
                        .unwrap_or(Type::Untyped);
                    block_scope.set(&name, elem_type);
                }
                if let Some(name) = named_requireds.get(1).map(|(name, _, _)| name.clone()) {
                    block_scope.set(&name, Type::Integer);
                }
            } else {
                for (i, (name, _, _)) in named_requireds.iter().enumerate() {
                    let ty = if matches!(method_name, "tap" | "then" | "yield_self") && i == 0 {
                        if method_name == "tap" {
                            tap_receiver_type.clone()
                        } else {
                            receiver_type.clone()
                        }
                    } else {
                        effective_block_param_types
                            .get(i)
                            .cloned()
                            .unwrap_or(Type::Untyped)
                    };
                    if method_name == "tap" && i == 0 {
                        Self::set_block_param_or_alias(
                            &mut block_scope,
                            name,
                            ty,
                            tap_receiver_alias.clone(),
                        );
                        tap_block_param_name = Some(name.clone());
                    } else {
                        block_scope.set(name, ty);
                    }
                }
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
                    let name = format!("_{}", i + 1);
                    let ty = if method_name == "tap" && i == 0 {
                        tap_receiver_type.clone()
                    } else {
                        effective_block_param_types
                            .get(i)
                            .cloned()
                            .unwrap_or(Type::Untyped)
                    };
                    if method_name == "tap" && i == 0 {
                        Self::set_block_param_or_alias(
                            &mut block_scope,
                            &name,
                            ty,
                            tap_receiver_alias.clone(),
                        );
                        tap_block_param_name = Some(name);
                    } else {
                        block_scope.set(&name, ty);
                    }
                }
            } else if params_node.as_it_parameters_node().is_some() {
                let ty = if matches!(method_name, "tap" | "then" | "yield_self") {
                    if method_name == "tap" {
                        tap_receiver_type.clone()
                    } else {
                        receiver_type.clone()
                    }
                } else {
                    effective_block_param_types
                        .first()
                        .cloned()
                        .unwrap_or(Type::Untyped)
                };
                if method_name == "tap" {
                    Self::set_block_param_or_alias(
                        &mut block_scope,
                        "it",
                        ty,
                        tap_receiver_alias.clone(),
                    );
                    tap_block_param_name = Some("it".to_string());
                } else {
                    block_scope.set("it", ty);
                }
            } else if has_only_simple_positional_params {
                self.bind_block_param_types(
                    class_name,
                    &params_node,
                    &effective_block_param_types,
                    parse_result,
                    &mut block_scope,
                );
                if is_each_with_object
                    && let Some(name) = Self::simple_required_block_param_name_at(&params_node, 1)
                {
                    let obj_type = mutable_init_type.clone().unwrap_or(Type::Untyped);
                    Self::set_block_param_or_alias(
                        &mut block_scope,
                        &name,
                        obj_type,
                        init_arg_alias.clone(),
                    );
                    each_with_object_accumulator_name = Some(name);
                }
            }
            self.bind_block_keyword_param_types(
                class_name,
                &params_node,
                &block_keyword_param_types,
                parse_result,
                &mut block_scope,
            );
        } else if self.supports_it_parameter() {
            let ty = if matches!(method_name, "tap" | "then" | "yield_self") {
                if method_name == "tap" {
                    tap_receiver_type.clone()
                } else {
                    receiver_type.clone()
                }
            } else {
                effective_block_param_types
                    .first()
                    .cloned()
                    .unwrap_or(Type::Untyped)
            };
            if method_name == "tap" {
                Self::set_block_param_or_alias(
                    &mut block_scope,
                    "it",
                    ty,
                    tap_receiver_alias.clone(),
                );
                tap_block_param_name = Some("it".to_string());
            } else {
                block_scope.set("it", ty);
            }
        }

        self.block_call_result_from_block(
            block,
            block_scope,
            call_arg_count,
            call_node,
            class_name,
            each_with_object_accumulator_name,
            effective_block_param_types,
            has_source_override,
            init_type,
            method_name,
            mutable_init_type,
            parse_result,
            rbs_block,
            &rbs_mt,
            receiver_type,
            scope,
            tap_block_param_name,
            tap_receiver_type,
            type_vars,
        )
    }

    /// The call's result once its block was inferred: the RBS return with the block's type
    /// variables bound, refined for known collection methods (`select`, `partition`, `each_with_object`, ...).
    #[allow(clippy::too_many_arguments)]
    fn block_call_result_from_block(
        &mut self,
        block: ruby_prism::BlockNode<'_>,
        mut block_scope: Scope,
        call_arg_count: usize,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        each_with_object_accumulator_name: Option<String>,
        effective_block_param_types: Vec<Type>,
        has_source_override: bool,
        init_type: Option<Type>,
        method_name: &str,
        mutable_init_type: Option<Type>,
        parse_result: &ParseResult<'_>,
        rbs_block: &rbs_ir::BlockType,
        rbs_mt: &RbsMethodTypeWithOwner,
        receiver_type: &Type,
        scope: &Scope,
        tap_block_param_name: Option<String>,
        tap_receiver_type: Type,
        mut type_vars: HashMap<String, Type>,
    ) -> Option<Type> {
        if self.in_discarded_block_walk {
            self.value_walked_blocks
                .insert(block.location().start_offset());
        }
        let block_return_type = if let Some(first_pass_return) = self.unbound_block_return.take() {
            first_pass_return
        } else if let Some(body) = block.body() {
            self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope)
        } else {
            Type::Nil
        };
        self.record_hover_block_return(call_node, block_return_type.clone());
        if call_node.receiver().is_some_and(|receiver| {
            matches!(&receiver, Node::ArrayNode { .. })
                && receiver
                    .as_array_node()
                    .is_some_and(|array| array.elements().is_empty())
        }) && matches!(method_name, "map" | "collect" | "map!" | "collect!")
        {
            return Some(Type::Tuple(Vec::new()));
        }
        if matches!(method_name, "map" | "collect")
            && !self.array_map_has_ruby_override()
            && matches!(receiver_type, Type::Tuple(elements) if elements.len() == 1)
            && call_node.receiver().is_some_and(|receiver| {
                receiver
                    .as_array_node()
                    .is_some_and(|array| array.elements().len() == 1)
            })
            && call_node
                .arguments()
                .is_none_or(|arguments| arguments.arguments().is_empty())
            && Self::block_is_identity_of_first_param(&block, parse_result)
        {
            return Some(receiver_type.clone());
        }
        let block_break_type = if block_scope.break_types.is_empty() {
            None
        } else {
            Some(Self::merge_reachable_types(block_scope.break_types.clone()))
        };
        if method_name == "times"
            && !self.integer_times_has_source_override()
            && matches!(receiver_type, Type::LiteralInteger(count) if *count > 0)
            && Self::block_body_is_direct_break(&block)
            && let Some(break_type) = &block_break_type
        {
            return Some(break_type.clone());
        }
        if method_name == "tap" {
            let result = tap_block_param_name
                .as_deref()
                .and_then(|name| block_scope.get(name).cloned())
                .unwrap_or(tap_receiver_type);
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }
        if method_name == "to_h"
            && let Some(hash_result) = Self::hash_type_from_pair(&block_return_type)
        {
            return Some(Self::include_optional_control_type(
                hash_result,
                &block_break_type,
            ));
        }
        let collection_elem_type = Self::collection_block_element_type(receiver_type, method_name)
            .or_else(|| effective_block_param_types.first().cloned())
            .unwrap_or_else(|| Self::enumerable_element_type(receiver_type));
        let narrowed_collection_return = self.refine_select_reject_return_from_block(
            class_name,
            receiver_type,
            method_name,
            &block,
            parse_result,
            &block_scope,
            &collection_elem_type,
        );
        let fallback_array_filter_return = if narrowed_collection_return.is_none()
            && Self::array_filter_keeps_predicate_true(method_name).is_some()
            && Self::array_filter_updates_receiver_shape(method_name)
            && Self::is_array_like_type(receiver_type)
        {
            let elem_type = Self::static_tuple_row_element_type(receiver_type)
                .unwrap_or_else(|| collection_elem_type.clone());
            Some(Self::array_filter_call_result(
                method_name,
                Self::rebuild_array_with_elem(receiver_type, &elem_type),
            ))
        } else {
            None
        };
        let partition_return = self.refine_partition_return_from_block(
            class_name,
            method_name,
            &block,
            parse_result,
            &block_scope,
            &collection_elem_type,
        );
        let find_return = self.refine_find_return_from_block(
            class_name,
            method_name,
            &block,
            parse_result,
            &block_scope,
            &collection_elem_type,
        );

        self.resolve_method_type_params_from_block_return(
            &rbs_mt.method_type,
            &rbs_block.function_type.return_type,
            &block_return_type,
            receiver_type,
            &mut type_vars,
        );
        let method_return = Self::substitute_rbs_return_type_vars(
            &rbs_mt.method_type.function_type.return_type,
            &type_vars,
            receiver_type,
        );
        let method_return = find_return
            .or_else(|| {
                Self::hash_entry_block_call_result(
                    receiver_type,
                    method_name,
                    &block_return_type,
                    call_arg_count,
                )
            })
            .unwrap_or(method_return);
        let method_return = self.refine_find_ifnone_return(
            method_name,
            call_node,
            class_name,
            parse_result,
            scope,
            method_return,
        );

        if method_name == "each" {
            // `Enumerator#each` with a block returns what the underlying iteration returns
            // (`R`), not the enumerator; the other `each` methods return their receiver.
            let result = if Self::nominal_base_name(receiver_type) == Some("Enumerator")
                && method_return != Type::Untyped
            {
                method_return
            } else {
                receiver_type.clone()
            };
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if Self::is_each_with_object_like(method_name) {
            let result = if let Some(accumulator_type) = each_with_object_accumulator_name
                .as_deref()
                .and_then(|name| block_scope.get(name).cloned())
            {
                Self::finalize_each_with_object_result(
                    mutable_init_type.clone(),
                    init_type.clone(),
                    accumulator_type,
                )
            } else {
                init_type.unwrap_or(method_return)
            };
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if Self::is_reduce_like(method_name)
            && let Some(init) = &init_type
        {
            // The block result becomes the accumulator, so one that is not known yet keeps
            // the result open instead of narrowing it to the initial value.
            let result = if Self::is_concrete(&block_return_type) {
                Self::finalize_each_with_object_result(
                    mutable_init_type.clone(),
                    init_type.clone(),
                    block_return_type,
                )
            } else {
                Type::from_type_vec_preserve_untyped(vec![init.clone(), block_return_type])
            };
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if let Some(result) = narrowed_collection_return {
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if let Some(result) = fallback_array_filter_return {
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if let Some(result) = partition_return {
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if method_name == "filter_map" {
            let stripped = Self::strip_filter_map_falsy(block_return_type);
            return Some(Self::include_optional_control_type(
                Type::Array(Some(Box::new(stripped))),
                &block_break_type,
            ));
        }

        if matches!(method_name, "map!" | "collect!") {
            return Some(Self::include_optional_control_type(
                Type::Array(Some(Box::new(block_return_type))),
                &block_break_type,
            ));
        }

        if matches!(method_name, "transform_values" | "transform_values!")
            && let Some(result) =
                Self::rebuild_hash_with_value_type(receiver_type, &block_return_type)
        {
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if matches!(method_name, "transform_keys" | "transform_keys!")
            && let Some(result) =
                Self::rebuild_hash_with_key_type(receiver_type, &block_return_type)
        {
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if let Some(result) = Self::hash_filter_call_result(receiver_type, method_name) {
            return Some(Self::include_optional_control_type(
                result,
                &block_break_type,
            ));
        }

        if method_name == "sum" && block_return_type != Type::Untyped {
            return Some(Self::include_optional_control_type(
                block_return_type.widen(),
                &block_break_type,
            ));
        }

        if matches!(method_name, "map" | "collect")
            && matches!(receiver_type, Type::Array(_) | Type::Tuple(_))
            && matches!(&method_return, Type::Array(_))
            && !Self::is_concrete(&method_return)
            && !has_source_override
        {
            return Some(Self::include_optional_control_type(
                method_return,
                &block_break_type,
            ));
        }

        // Without method type params the return only uses receiver types, which later resolve.
        // A return bound from the block keeps its references, which resolve with the block.
        if Self::is_concrete(&method_return)
            || rbs_mt.method_type.type_params.is_empty()
            || !Self::is_concrete(&block_return_type)
        {
            Some(Self::include_optional_control_type(
                method_return,
                &block_break_type,
            ))
        } else {
            None
        }
    }

    fn infer_each_block_without_rbs(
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

    fn resolve_block_call_from_enumerator_return(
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
}
