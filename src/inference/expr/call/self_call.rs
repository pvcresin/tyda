//! Calls on implicit `self`: special forms, reflection, `Kernel` methods, and the result.

use super::*;

/// Fast-path filter for the bare Kernel method dispatch.
/// Most no-receiver calls are user methods, so we only try the eager Kernel overload path for names that actually live on Kernel / BasicObject / Comparable as `self?.` style module functions (Integer / rand / sleep / ...).
fn is_known_kernel_bare_method(name: &str) -> bool {
    matches!(
        name,
        "Array"
            | "Complex"
            | "Float"
            | "Hash"
            | "Integer"
            | "Rational"
            | "String"
            | "abort"
            | "at_exit"
            | "autoload"
            | "autoload?"
            | "binding"
            | "callcc"
            | "caller"
            | "caller_locations"
            | "catch"
            | "chomp"
            | "chop"
            | "eval"
            | "exec"
            | "exit"
            | "exit!"
            | "fail"
            | "fork"
            | "format"
            | "gets"
            | "global_variables"
            | "gsub"
            | "lambda"
            | "load"
            | "local_variables"
            | "loop"
            | "open"
            | "p"
            | "pp"
            | "print"
            | "printf"
            | "proc"
            | "putc"
            | "puts"
            | "raise"
            | "rand"
            | "readline"
            | "readlines"
            | "require"
            | "require_relative"
            | "select"
            | "set_trace_func"
            | "sleep"
            | "spawn"
            | "sprintf"
            | "srand"
            | "sub"
            | "syscall"
            | "system"
            | "test"
            | "throw"
            | "trace_var"
            | "trap"
            | "untrace_var"
            | "warn"
            | "__dir__"
            | "__method__"
            | "__callee__"
            | "block_given?"
            | "frozen?"
            | "instance_of?"
            | "is_a?"
            | "kind_of?"
            | "method"
            | "methods"
            | "nil?"
            | "object_id"
            | "public_method"
            | "public_methods"
            | "private_methods"
            | "protected_methods"
            | "respond_to?"
            | "tap"
            | "then"
            | "to_s"
            | "yield_self"
    )
}

impl<'a> InferenceEngine<'a> {
    /// A call without a receiver, on implicit `self`.
    pub(in crate::inference) fn infer_receiverless_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        method_name: String,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let call_node = node.as_call_node().expect("must be CallNode");
        let implicit_self_type = scope.current_self_type(class_name);
        let self_overridden = scope.self_override.is_some();
        self.ensure_class_available("Kernel");
        self.ensure_class_available("Object");
        let self_call = SelfCall {
            class_name,
            node,
            implicit_self_type: &implicit_self_type,
            self_overridden,
            parse_result,
            scope,
        };
        let mut block_break_type: Option<Type> = None;
        let result = 'no_recv: {
            if let Some(result) = self.infer_self_call_special_forms(&self_call, &method_name) {
                break 'no_recv result;
            }
            if let Some(result) = self.infer_self_call_reflection(&self_call, &method_name) {
                break 'no_recv result;
            }
            let class_loads_before_args = self.class_loads;
            let CollectedCallArgs {
                positional: arg_types,
                keywords: kw_types,
                keyword_rest_shape,
                open_splat,
            } = self.collect_call_arg_types_scoped_with_rest_shape(
                node,
                parse_result,
                class_name,
                scope,
            );
            self.record_arg_check_site(
                &call_node,
                parse_result,
                &implicit_self_type,
                &method_name,
                scope.singleton_dispatch,
                class_name,
                scope.method_name.as_deref(),
                scope.method_context_singleton_dispatch,
                &arg_types,
                &kw_types,
            );
            if self_overridden {
                let resolved =
                    self.resolve_method_on_call(&implicit_self_type, &method_name, &call_node);
                if resolved != Type::Untyped && Self::is_concrete(&resolved) {
                    break 'no_recv resolved;
                }
                let _ = (arg_types, kw_types);
                break 'no_recv Type::ReceiverMethodRef(
                    Box::new(implicit_self_type.clone()),
                    Sym::new(&method_name),
                );
            }
            // Pick the declared overload by argument, as `self.find(x)` does.
            if call_node.block().is_none()
                && self
                    .registry
                    .lookup_method_def(class_name, &method_name, scope.singleton_dispatch)
                    .is_some_and(|method| {
                        method.origin.is_rbs_file_source() && method.rbs_method_types.len() > 1
                    })
                && let Some(result) = self.resolve_overloaded_call(
                    &call_node,
                    &implicit_self_type,
                    &method_name,
                    class_name,
                    parse_result,
                    scope,
                    (self.class_loads == class_loads_before_args)
                        .then_some((&arg_types, &kw_types)),
                )
            {
                break 'no_recv result;
            }

            let block = {
                let mut block_scope = scope.fork_for_block();
                let outer_discarded = std::mem::replace(&mut self.in_discarded_block_walk, true);
                let block = self.infer_user_defined_call_block_with_break(
                    class_name,
                    &method_name,
                    scope.singleton_dispatch,
                    None,
                    class_name,
                    &call_node,
                    parse_result,
                    &mut block_scope,
                );
                self.in_discarded_block_walk = outer_discarded;
                block.map(|(block, break_type)| {
                    block_break_type = break_type;
                    block
                })
            };
            let own_block_return = block
                .as_ref()
                .filter(|_| {
                    call_node
                        .block()
                        .is_some_and(|block| block.as_block_node().is_some())
                })
                .map(|block| block.return_type.clone());
            let arg_types_for_resolve = arg_types.clone();
            let kw_types_for_resolve = kw_types.clone();
            let forwarded_block = (block.is_none()
                && Self::forwards_current_block_param(&call_node, scope))
            .then(Self::forwarded_block_sig);
            let user_defined_block_call_result = block
                .as_ref()
                .or(forwarded_block.as_ref())
                .and_then(|block| {
                    self.resolve_user_defined_block_call_return(
                        class_name,
                        &method_name,
                        scope.singleton_dispatch,
                        &arg_types,
                        &kw_types,
                        block,
                    )
                });
            // A recursive call adds nothing a replay could resolve.
            if forwarded_block.is_some()
                && user_defined_block_call_result.is_none()
                && scope.method_name.as_deref() != Some(method_name.as_str())
            {
                self.late_block_forwards.push((
                    class_name.to_string(),
                    method_name.clone(),
                    scope.singleton_dispatch,
                ));
            }
            let user_defined_no_block_enumerator_result = if call_node.block().is_none() {
                self.resolve_user_defined_no_block_enumerator_call(
                    class_name,
                    &method_name,
                    scope.singleton_dispatch,
                    &arg_types,
                    &kw_types,
                )
                .or_else(|| {
                    self.resolve_user_defined_blockless_call(
                        class_name,
                        &method_name,
                        scope.singleton_dispatch,
                        &implicit_self_type,
                    )
                })
                .or_else(|| {
                    self.resolve_user_defined_generic_call(
                        class_name,
                        &method_name,
                        scope.singleton_dispatch,
                        &arg_types,
                    )
                })
            } else {
                None
            };
            self.record_inferred_call_site_at(
                class_name,
                {
                    let caller_context =
                        self.call_site_caller_context_for_target(TargetedCallSite {
                            target_class: class_name,
                            method_name: &method_name,
                            method_is_singleton: scope.singleton_dispatch,
                            caller_class: class_name,
                            scope,
                            arg_types: &arg_types,
                            keyword_arg_types: &kw_types,
                            block: &block,
                        });
                    let keyword_arg_types = kw_types
                        .into_iter()
                        .map(|(name, ty)| (name.into(), ty))
                        .collect();
                    CallSite {
                        method_name: method_name.clone().into(),
                        method_is_singleton: scope.singleton_dispatch,
                        arg_types,
                        keyword_arg_types,
                        keyword_rest_shape,
                        block: block.map(Box::new),
                        caller_context,
                        open_splat,
                        self_call: true,
                    }
                },
                Self::fact_span(&call_node.location()),
            );

            let identity_call = method_tables::IDENTITY_METHODS.contains(&method_name.as_str())
                || method_name == "freeze";
            if identity_call {
                break 'no_recv implicit_self_type.clone();
            }
            if method_name == "at_exit" && call_node.block().is_some() {
                break 'no_recv Type::Class(Sym::new("Proc"));
            }
            if let Some(block_result) = user_defined_block_call_result {
                break 'no_recv block_result;
            }
            if call_node.block().is_some()
                && !self_overridden
                && let Some(framework_result) = self.synthetic_active_record_block_method_return(
                    &implicit_self_type,
                    &method_name,
                    own_block_return.as_ref(),
                )
            {
                break 'no_recv framework_result;
            }
            // A block call that reaches a declared core method resolves through its
            // signature; a source method, or one defined later, has its own rules.
            if call_node.block().is_some() {
                self.ensure_class_available(class_name);
            }
            let reaches_declared_method = call_node.block().is_some()
                && self
                    .registry
                    .resolve_method_call_owners(class_name, &method_name, scope.singleton_dispatch)
                    .first()
                    .is_some_and(|(owner, owner_is_singleton)| {
                        // `Kernel` functions are not methods of the receiver's
                        // own collection (`select` is `IO.select` there).
                        !matches!(owner.as_str(), "Kernel" | "Object" | "BasicObject")
                            && self
                                .registry
                                .lookup_method_def(owner, &method_name, *owner_is_singleton)
                                .is_some_and(|method| method.origin.is_rbs_file_source())
                    });
            let generic_block_call_result = if call_node.block().is_some()
                && (self.record_hover_snapshots || reaches_declared_method)
            {
                self.resolve_block_call_generic(
                    class_name,
                    &call_node,
                    &implicit_self_type,
                    &method_name,
                    parse_result,
                    scope,
                )
            } else {
                None
            };
            if let Some(block_result) = generic_block_call_result {
                break 'no_recv block_result;
            }
            if reaches_declared_method
                && let Some(block_result) = self.resolve_symbol_to_proc(
                    class_name,
                    &call_node,
                    &implicit_self_type,
                    &method_name,
                    parse_result,
                    scope,
                )
            {
                break 'no_recv block_result;
            }
            if let Some(enum_result) = user_defined_no_block_enumerator_result {
                break 'no_recv enum_result;
            }
            if call_node.block().is_none()
                && matches!(method_name.as_str(), "to_enum" | "enum_for")
                && let Some(enum_result) = self.resolve_to_enum_call(
                    class_name,
                    &implicit_self_type,
                    &call_node,
                    &method_name,
                    parse_result,
                    scope,
                )
            {
                break 'no_recv enum_result;
            }

            if !self_overridden
                && call_node.block().is_none()
                && is_known_kernel_bare_method(&method_name)
                && !self
                    .registry
                    .has_any_method_variant(class_name, &method_name)
                && let Some(literal_result) = Self::resolve_kernel_literal_call(
                    &method_name,
                    &arg_types_for_resolve,
                    &kw_types_for_resolve,
                )
            {
                break 'no_recv literal_result;
            }

            if let Some(result) = self.infer_self_call_kernel_fallback(
                &self_call,
                &method_name,
                class_loads_before_args,
                &arg_types_for_resolve,
                &kw_types_for_resolve,
            ) {
                break 'no_recv result;
            }
            let call = if scope.singleton_dispatch
                && !self_overridden
                && !scope.in_block
                && self.instance_method_shadows_class_call(class_name, &method_name)
            {
                // A deferred self call is resolved without knowing it ran on the class object,
                // so keep that in the receiver. A block may run on an instance instead
                // (`after_create do ... end`), so it keeps the usual lookup.
                Type::ReceiverMethodRef(
                    Box::new(Type::Singleton(Sym::new(class_name))),
                    Sym::new(&method_name),
                )
            } else {
                Type::MethodReturnRef(class_name.into(), method_name.clone().into())
            };
            match own_block_return {
                Some(block) => Type::BlockCallRef(Box::new(call), Box::new(block)),
                None => call,
            }
        };
        self.finish_self_call(&self_call, &method_name, result, &block_break_type)
    }

    /// Whether the class's instances answer `method_name` from the class's own ancestry (a
    /// column reader, say), which a self call on the class object does not reach.
    fn instance_method_shadows_class_call(&self, class_name: &str, method_name: &str) -> bool {
        self.registry
            .resolve_method_call_owners(class_name, method_name, false)
            .first()
            .is_some_and(|(owner, is_singleton)| {
                !*is_singleton
                    && !matches!(
                        owner.as_str(),
                        "Class" | "Module" | "Object" | "Kernel" | "BasicObject"
                    )
            })
    }

    /// Calls on implicit `self` with their own rules: macro templates, `define_method`, `proc` /
    /// `lambda`, method objects, and `new` on the class itself.
    fn infer_self_call_special_forms(
        &mut self,
        call: &SelfCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let SelfCall {
            class_name,
            node,
            implicit_self_type,
            self_overridden,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let result = 'no_recv: {
            if self.inferring_macro_template && !self_overridden {
                break 'no_recv Type::MethodReturnRef(class_name.into(), method_name.into());
            }
            if !self_overridden
                && call_node.arguments().is_none()
                && call_node.block().is_none()
                && let Some(ty) = scope.dsl_binding(method_name)
            {
                break 'no_recv ty.clone();
            }
            if method_name == "define_method"
                && let Some(args) = call_node.arguments()
                && let Some(first_arg) = args.arguments().iter().next()
                && let Some(defined_name) = Self::extract_symbol_literal_name(&first_arg)
            {
                let loc =
                    Self::literal_name_location(parse_result.source(), &first_arg, &defined_name);
                let (start, end) =
                    Self::literal_name_offsets(parse_result.source(), &first_arg, &defined_name);
                self.push_source_definition_snapshot(start, end, loc);
            }
            if !self_overridden
                && scope.singleton_dispatch
                && self.is_active_record_model_class(class_name)
            {
                match method_name {
                    "arel_table" => {
                        break 'no_recv Type::Class(Sym::new("Arel::Table"));
                    }
                    "where" | "reorder" | "order" | "joins" | "includes" | "left_outer_joins"
                    | "group" | "limit" | "offset" | "select" | "merge" => {
                        break 'no_recv Self::active_record_relation_type(class_name);
                    }
                    _ => {}
                }
            }
            if !self_overridden && call_node.arguments().is_none() {
                match method_name {
                    "__method__" | "__callee__" => {
                        break 'no_recv scope
                            .method_name
                            .as_ref()
                            .map(|name| Type::LiteralSymbol(Sym::new(name)))
                            .unwrap_or(Type::Nil);
                    }
                    "__dir__" => {
                        break 'no_recv Type::String;
                    }
                    _ => {}
                }
            }
            if matches!(method_name, "proc" | "lambda")
                && let Some(block) = call_node.block()
                && let Some(block_node) = block.as_block_node()
            {
                let kind = if method_name == "lambda" {
                    ProcKind::Lambda
                } else {
                    ProcKind::Proc
                };
                break 'no_recv self.infer_proc_literal_type(
                    class_name,
                    ProcLiteral {
                        start: call_node.location().start_offset(),
                        params: block_node.parameters(),
                        body: block_node.body(),
                        kind,
                        hover_call_start: Some(call_node.location().start_offset()),
                    },
                    parse_result,
                    scope,
                );
            }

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
                    implicit_self_type.clone(),
                    target_method,
                );
                if let Some(proc_type) =
                    self.resolve_method_object_proc(class_name, implicit_self_type, target_method)
                {
                    break 'no_recv proc_type;
                }
            }

            if matches!(method_name, "instance_method" | "public_instance_method")
                && (scope.singleton_dispatch
                    || (scope.method_name.is_none() && class_name != "Object"))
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
                    Type::Class(Sym::new(class_name)),
                    target_method,
                );
                if let Some(proc_type) =
                    self.resolve_unbound_method_object_proc_for_owner(class_name, target_method)
                {
                    break 'no_recv proc_type;
                }
            }

            if !self_overridden
                && method_name == "loop"
                && call_node.arguments().is_none()
                && call_node.block().is_some()
                && !self
                    .registry
                    .has_any_method_variant(class_name, method_name)
                && let Some(loop_type) =
                    self.infer_kernel_loop_block_type(class_name, &call_node, parse_result, scope)
            {
                break 'no_recv loop_type;
            }

            // A source `def self.new` answers the call instead of the constructor.
            if !self_overridden
                && scope.singleton_dispatch
                && method_name == "new"
                && !self
                    .registry
                    .method_call_has_user_source_definition(class_name, "new", true)
            {
                let (arg_types, kw_types) =
                    self.collect_call_arg_types_scoped(node, parse_result, class_name, scope);
                let block = self.infer_initialize_call_block(
                    class_name,
                    class_name,
                    &call_node,
                    parse_result,
                    scope,
                );
                self.record_inferred_call_site_at(
                    class_name,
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
                break 'no_recv Type::Class(Sym::new(class_name));
            }
            return None;
        };
        Some(result)
    }

    /// Reflection on implicit `self` with static names: `const_get`, `send`, `instance_variable_get`,
    /// and `constants`.
    fn infer_self_call_reflection(
        &mut self,
        call: &SelfCall<'_>,
        method_name: &str,
    ) -> Option<Type> {
        let SelfCall {
            class_name,
            node,
            implicit_self_type,
            self_overridden,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let result = 'no_recv: {
            if matches!(method_name, "const_get" | "const_defined?")
                && let Some(owner) = self.static_const_lookup_implicit_owner(class_name, scope)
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
                    break 'no_recv result;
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
                            self.static_const_lookup_implicit_owner(class_name, scope)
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
                        break 'no_recv result;
                    }
                    if target_methods.len() == 1
                        && matches!(
                            target_methods[0].as_str(),
                            "instance_variable_get"
                                | "instance_variable_set"
                                | "instance_variable_defined?"
                        )
                    {
                        let context = self.implicit_ivar_reflection_context(class_name, scope);
                        if let Some(result) = self.infer_static_ivar_reflection_call(
                            class_name,
                            &target_methods[0],
                            &arg_list,
                            1,
                            &[context],
                            true,
                            None,
                            parse_result,
                            scope,
                        ) {
                            break 'no_recv result;
                        }
                    }
                    if target_methods.len() == 1
                        && matches!(
                            target_methods[0].as_str(),
                            "class_variable_get" | "class_variable_set" | "class_variable_defined?"
                        )
                        && let Some(owner) =
                            self.static_class_variable_implicit_owner(class_name, scope)
                        && let Some(result) = self.infer_static_class_variable_reflection_call(
                            class_name,
                            &target_methods[0],
                            &arg_list,
                            1,
                            &[owner],
                            parse_result,
                            scope,
                        )
                    {
                        break 'no_recv result;
                    }
                    if self_overridden {
                        if let Some(target_class) = self.type_to_class_name(implicit_self_type) {
                            let method_is_singleton =
                                matches!(implicit_self_type, Type::Singleton(_));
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
                    } else {
                        self.add_static_dispatch_call_sites(
                            StaticDispatchCallSiteTarget {
                                class_name,
                                method_names: &target_methods,
                                method_is_singleton: scope.singleton_dispatch,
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
                            implicit_self_type.clone(),
                            &target_method,
                        );
                        if self_overridden {
                            let resolved =
                                self.resolve_method_on_type(implicit_self_type, &target_method);
                            if resolved != Type::Untyped && Self::is_concrete(&resolved) {
                                results.push(resolved);
                            } else {
                                results.push(Type::ReceiverMethodRef(
                                    Box::new(implicit_self_type.clone()),
                                    Sym::new(target_method),
                                ));
                            }
                        } else {
                            results.push(Type::MethodReturnRef(
                                class_name.into(),
                                target_method.into(),
                            ));
                        }
                    }
                    break 'no_recv Type::from_type_vec_preserve_untyped(results);
                }
            }

            if !self_overridden
                && matches!(method_name, "strong_memoize" | "strong_memoize_with")
                && let Some(memoized) =
                    self.infer_memoize_block_return(class_name, &call_node, parse_result, scope)
            {
                break 'no_recv memoized;
            }

            if matches!(
                method_name,
                "instance_variable_get" | "instance_variable_set" | "instance_variable_defined?"
            ) && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                let context = self.implicit_ivar_reflection_context(class_name, scope);
                if let Some(result) = self.infer_static_ivar_reflection_call(
                    class_name,
                    method_name,
                    &arg_list,
                    0,
                    &[context],
                    true,
                    None,
                    parse_result,
                    scope,
                ) {
                    break 'no_recv result;
                }
            }
            if matches!(
                method_name,
                "class_variable_get" | "class_variable_set" | "class_variable_defined?"
            ) && let Some(owner) = self.static_class_variable_implicit_owner(class_name, scope)
                && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if let Some(result) = self.infer_static_class_variable_reflection_call(
                    class_name,
                    method_name,
                    &arg_list,
                    0,
                    &[owner],
                    parse_result,
                    scope,
                ) {
                    break 'no_recv result;
                }
            }

            if let Some(result) = self.resolve_static_constants_call(
                class_name,
                implicit_self_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'no_recv result;
            }

            return None;
        };
        Some(result)
    }

    /// Before deferring a call on implicit `self`: `Kernel` methods and methods every object
    /// answers (`to_s`, `class`, `hash`), resolved on the self type.
    fn infer_self_call_kernel_fallback(
        &mut self,
        call: &SelfCall<'_>,
        method_name: &str,
        class_loads_before_args: usize,
        arg_types_for_resolve: &[Type],
        kw_types_for_resolve: &HashMap<String, Type>,
    ) -> Option<Type> {
        let SelfCall {
            class_name,
            node,
            implicit_self_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let result = 'no_recv: {
            let kernel_candidate = is_known_kernel_bare_method(method_name)
                && !self
                    .registry
                    .has_any_method_variant(class_name, method_name);
            if kernel_candidate {
                let owners = self
                    .registry
                    .resolve_instance_method_call_owners(class_name, method_name);
                let kernel_only = !owners.is_empty()
                    && owners.iter().all(|owner| {
                        matches!(owner.as_str(), "Kernel" | "BasicObject" | "Comparable")
                    });
                if kernel_only {
                    let owner = owners
                        .iter()
                        .find(|o| o.as_str() == "Kernel")
                        .cloned()
                        .unwrap_or_else(|| owners[0].clone());
                    self.ensure_class_available(&owner);
                    let receiver_for_resolve = Type::Class(Sym::new(owner));
                    let mut resolved: Option<Type> = None;
                    if call_node.block().is_none()
                        && let Some(ty) = self.resolve_no_block_generic(
                            &receiver_for_resolve,
                            method_name,
                            arg_types_for_resolve.len(),
                            arg_types_for_resolve,
                            kw_types_for_resolve,
                        )
                    {
                        resolved = Some(ty);
                    }
                    if resolved.is_none()
                        && let Some(ty) = self.resolve_overloaded_call(
                            &call_node,
                            &receiver_for_resolve,
                            method_name,
                            class_name,
                            parse_result,
                            scope,
                            (self.class_loads == class_loads_before_args)
                                .then_some((arg_types_for_resolve, kw_types_for_resolve)),
                        )
                    {
                        resolved = Some(ty);
                    }
                    if resolved.is_none() {
                        let ty = self.resolve_method_on_type(&receiver_for_resolve, method_name);
                        if ty != Type::Untyped && Self::is_concrete(&ty) {
                            resolved = Some(ty);
                        }
                    }
                    if let Some(ty) = resolved {
                        break 'no_recv ty;
                    }
                }
            }

            // Before giving up and deferring via MethodReturnRef, try the universal-method dispatch on the implicit self type.
            // Methods like to_s / ! / class / hash / object_id return a known shape regardless of which subclass `self` points to, so we can resolve them eagerly.
            // On an instance, a method only the class object has (`Module#name`) is not the answer:
            // a later definition or an ancestor from another file answers it, so defer.
            let class_object_only = matches!(
                implicit_self_type,
                Type::Class(self_class)
                    if self.registry.method_only_on_class_object(self_class, method_name)
            );
            if call_node.block().is_none() && !class_object_only {
                let direct =
                    self.resolve_method_on_call(implicit_self_type, method_name, &call_node);
                // An `untyped` arm may only mean the callee waits on a later definition; defer so it resolves at the end.
                let defer_unresolved_arm = matches!(
                    &direct,
                    Type::Union(parts) if parts.contains(&Type::Untyped)
                ) && self
                    .source_method_return_waits_on_later_definition(
                        class_name,
                        method_name,
                        scope.singleton_dispatch,
                    );
                if !defer_unresolved_arm
                    && direct != Type::Untyped
                    && !matches!(
                        &direct,
                        Type::MethodReturnRef(..)
                            | Type::BlockCallRef(..)
                            | Type::ReceiverMethodRef(..)
                    )
                    && Self::is_concrete(&direct)
                {
                    let defer_partial_record_call = arg_types_for_resolve
                        .iter()
                        .any(Self::is_record_or_record_union)
                        && self.registry.method_call_has_user_source_definition(
                            class_name,
                            method_name,
                            scope.singleton_dispatch,
                        )
                        && Self::type_contains_untyped(&direct);
                    if !defer_partial_record_call {
                        break 'no_recv direct;
                    }
                }
            }

            return None;
        };
        Some(result)
    }

    /// What a call on implicit `self` returns once dispatched: the result under `self` facts
    /// and attribute writes, recorded for hover.
    fn finish_self_call(
        &mut self,
        call: &SelfCall<'_>,
        method_name: &str,
        result: Type,
        block_break_type: &Option<Type>,
    ) -> Type {
        let SelfCall {
            class_name,
            node,
            implicit_self_type,
            self_overridden,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let result = Self::include_optional_control_type(result, block_break_type);
        let result = self.dispatch_abstract_tail_call(implicit_self_type, method_name, result);
        let result = Self::override_result_with_self_fact(
            scope,
            class_name,
            &call_node,
            method_name,
            result,
        );
        let original_result = result;
        let assignment_result = if self_overridden {
            None
        } else {
            self.setter_assigned_value_type(
                class_name,
                method_name,
                &call_node,
                parse_result,
                scope,
            )
        };
        let result = assignment_result
            .clone()
            .unwrap_or_else(|| original_result.clone());
        let hover_result = assignment_result
            .filter(Self::is_concrete)
            .unwrap_or_else(|| original_result.clone());
        let is_assignment_write = method_name.ends_with('=') && call_node.is_attribute_write();
        if let Some(msg_loc) = call_node.message_loc() {
            let snapshot_name = if is_assignment_write {
                method_name
                    .strip_suffix('=')
                    .unwrap_or(method_name)
                    .to_string()
            } else {
                method_name.to_string()
            };
            let snapshot_target = if is_assignment_write {
                HoverTarget::Value(hover_result)
            } else {
                HoverTarget::MethodCall {
                    receiver_type: implicit_self_type.clone(),
                    result_type: result.clone(),
                    has_block: call_node.block().is_some(),
                    safe_navigation: call_node.is_safe_navigation(),
                    singleton_dispatch: scope.singleton_dispatch,
                    respond_to_guards: Vec::new(),
                }
            };
            self.push_hover_snapshot(HoverSnapshot {
                start: msg_loc.start_offset(),
                end: msg_loc.end_offset(),
                name: snapshot_name,
                target: snapshot_target,
                class_context: class_name.to_string(),
                method_context: scope.method_name.clone(),
                method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
            });
            if is_assignment_write && method_name != "[]=" {
                self.push_definition_snapshot(DefinitionSnapshot {
                    start: msg_loc.start_offset(),
                    end: msg_loc.end_offset(),
                    target: DefinitionLookupTarget::MethodCall {
                        receiver_type: implicit_self_type.clone(),
                        method_name: method_name.to_string(),
                    },
                });
            }
        }
        if is_assignment_write
            && method_name != "[]="
            && let Some(args) = call_node.arguments()
            && let Some(first_arg) = args.arguments().iter().next()
        {
            let arg_type = self.infer_node_type(class_name, &first_arg, parse_result, scope);
            self.widen_virtual_attribute_from_setter_call(class_name, method_name, &arg_type);
        }
        result
    }
}
