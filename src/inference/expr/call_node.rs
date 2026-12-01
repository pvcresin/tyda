//! Calls (`CallNode`): the entry point, calls on implicit `self`, and calls with a receiver.

use crate::inference::*;
use std::ops::ControlFlow;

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
    /// `Break` carries a result that skips the node's inline type assertion.
    pub(in crate::inference) fn infer_call_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> ControlFlow<Type, Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let _trace_site = self.enter_trace_site(class_name, node, parse_result, scope);
        let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        self.record_regexp_block_captures(&call_node);
        self.record_proc_param_call(class_name, &call_node, parse_result, scope);
        if call_node.receiver().is_none() {
            self.record_define_method_macro(class_name, &call_node, parse_result, scope);
        }

        if let Some(sorbet_type) = self.try_resolve_sorbet_assertion(
            class_name,
            &call_node,
            &method_name,
            parse_result,
            scope,
        ) {
            return ControlFlow::Break(sorbet_type);
        }

        if let Some(rails_type) =
            self.try_resolve_controller_respond_to(class_name, &method_name, &call_node)
        {
            return ControlFlow::Break(rails_type);
        }

        if call_node.receiver().is_none() {
            ControlFlow::Continue(self.infer_receiverless_call(
                class_name,
                node,
                method_name,
                parse_result,
                scope,
            ))
        } else {
            self.infer_receiver_call(class_name, node, method_name, parse_result, scope)
        }
    }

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
        let mut block_break_type: Option<Type> = None;
        let result = 'no_recv: {
            if self.inferring_macro_template && !self_overridden {
                break 'no_recv Type::MethodReturnRef(
                    class_name.into(),
                    method_name.clone().into(),
                );
            }
            if !self_overridden
                && call_node.arguments().is_none()
                && call_node.block().is_none()
                && let Some(ty) = scope.dsl_binding(&method_name)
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
                match method_name.as_str() {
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
                match method_name.as_str() {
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
            if matches!(method_name.as_str(), "proc" | "lambda")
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

            if matches!(method_name.as_str(), "method" | "public_method")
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
                    self.resolve_method_object_proc(class_name, &implicit_self_type, target_method)
                {
                    break 'no_recv proc_type;
                }
            }

            if matches!(
                method_name.as_str(),
                "instance_method" | "public_instance_method"
            ) && (scope.singleton_dispatch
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
                    .has_any_method_variant(class_name, &method_name)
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
                self.record_inferred_call_site(class_name, {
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
                });
                break 'no_recv Type::Class(Sym::new(class_name));
            }
            if matches!(method_name.as_str(), "const_get" | "const_defined?")
                && let Some(owner) = self.static_const_lookup_implicit_owner(class_name, scope)
                && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if let Some(result) = self.infer_static_const_lookup_call(StaticConstLookupCall {
                    method_name: &method_name,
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
                method_name.as_str(),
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
                        if let Some(target_class) = self.type_to_class_name(&implicit_self_type) {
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
                                self.resolve_method_on_type(&implicit_self_type, &target_method);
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
                && matches!(
                    method_name.as_str(),
                    "strong_memoize" | "strong_memoize_with"
                )
                && let Some(memoized) =
                    self.infer_memoize_block_return(class_name, &call_node, parse_result, scope)
            {
                break 'no_recv memoized;
            }

            if matches!(
                method_name.as_str(),
                "instance_variable_get" | "instance_variable_set" | "instance_variable_defined?"
            ) && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                let context = self.implicit_ivar_reflection_context(class_name, scope);
                if let Some(result) = self.infer_static_ivar_reflection_call(
                    class_name,
                    &method_name,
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
                method_name.as_str(),
                "class_variable_get" | "class_variable_set" | "class_variable_defined?"
            ) && let Some(owner) = self.static_class_variable_implicit_owner(class_name, scope)
                && let Some(args) = call_node.arguments()
            {
                let arg_list: Vec<_> = args.arguments().iter().collect();
                if let Some(result) = self.infer_static_class_variable_reflection_call(
                    class_name,
                    &method_name,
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
                &implicit_self_type,
                &call_node,
                parse_result,
                scope,
            ) {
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
            self.record_inferred_call_site(class_name, {
                let caller_context = self.call_site_caller_context_for_target(TargetedCallSite {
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
            });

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

            let kernel_candidate = is_known_kernel_bare_method(&method_name)
                && !self
                    .registry
                    .has_any_method_variant(class_name, &method_name);
            if kernel_candidate {
                let owners = self
                    .registry
                    .resolve_instance_method_call_owners(class_name, &method_name);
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
                            &method_name,
                            arg_types_for_resolve.len(),
                            &arg_types_for_resolve,
                            &kw_types_for_resolve,
                        )
                    {
                        resolved = Some(ty);
                    }
                    if resolved.is_none()
                        && let Some(ty) = self.resolve_overloaded_call(
                            &call_node,
                            &receiver_for_resolve,
                            &method_name,
                            class_name,
                            parse_result,
                            scope,
                            (self.class_loads == class_loads_before_args)
                                .then_some((&arg_types_for_resolve, &kw_types_for_resolve)),
                        )
                    {
                        resolved = Some(ty);
                    }
                    if resolved.is_none() {
                        let ty = self.resolve_method_on_type(&receiver_for_resolve, &method_name);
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
            if call_node.block().is_none() {
                let direct =
                    self.resolve_method_on_call(&implicit_self_type, &method_name, &call_node);
                // An `untyped` arm may only mean the callee waits on a later definition; defer so it resolves at the end.
                let defer_unresolved_arm = matches!(
                    &direct,
                    Type::Union(parts) if parts.contains(&Type::Untyped)
                ) && self
                    .source_method_return_waits_on_later_definition(
                        class_name,
                        &method_name,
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
                            &method_name,
                            scope.singleton_dispatch,
                        )
                        && Self::type_contains_untyped(&direct);
                    if !defer_partial_record_call {
                        break 'no_recv direct;
                    }
                }
            }

            let call = Type::MethodReturnRef(class_name.into(), method_name.clone().into());
            match own_block_return {
                Some(block) => Type::BlockCallRef(Box::new(call), Box::new(block)),
                None => call,
            }
        };
        let result = Self::include_optional_control_type(result, &block_break_type);
        let result = Self::override_result_with_self_fact(
            scope,
            class_name,
            &call_node,
            &method_name,
            result,
        );
        let original_result = result;
        let assignment_result = if self_overridden {
            None
        } else {
            self.setter_assigned_value_type(
                class_name,
                &method_name,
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
                    .unwrap_or(&method_name)
                    .to_string()
            } else {
                method_name.clone()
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
                        method_name: method_name.clone(),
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
            self.widen_virtual_attribute_from_setter_call(class_name, &method_name, &arg_type);
        }
        result
    }

    /// A call with an explicit receiver. `Break` skips the node's inline type assertion.
    pub(in crate::inference) fn infer_receiver_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        mut method_name: String,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> ControlFlow<Type, Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let mut receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
        if receiver_type == Type::Bot
            && !self.node_always_exits_in_method_scope(class_name, scope, &receiver)
            && Self::node_is_implicit_self_method_call(&receiver)
        {
            receiver_type = Type::Untyped;
        }
        let receiver_type = if receiver_type == Type::Untyped
            && matches!(
                receiver,
                Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
            ) {
            let path = self.resolve_constant_path(&receiver, parse_result);
            let bare = path.strip_prefix("::").unwrap_or(&path);
            if bare == "Unknown" {
                receiver_type
            } else {
                let resolved = self.resolve_constant_type_in_scope(&path, class_name);
                if resolved != Type::Untyped {
                    resolved
                } else {
                    Type::Singleton(Sym::new(bare))
                }
            }
        } else {
            receiver_type
        };
        // In a module, `self.name` reaches whatever the includer defines; a private
        // `Kernel` function such as `open` is only one guess.
        if matches!(receiver, Node::SelfNode { .. })
            && let Type::Class(name) = &receiver_type
            && self
                .registry
                .class_data_for(name.as_str())
                .is_some_and(|data| data.is_module)
            && {
                self.ensure_class_available(name.as_str());
                self.ensure_class_available("Kernel");
                true
            }
            && self
                .registry
                .resolve_method_call_owners(name.as_str(), &method_name, false)
                .first()
                .is_some_and(|(owner, _)| owner == "Kernel")
            && self.is_private_kernel_method(&method_name)
        {
            return ControlFlow::Break(Type::Untyped);
        }
        if let Some(result) = self.dispatch_receiver_union_with_unknown_arm(
            class_name,
            node,
            &receiver,
            &receiver_type,
            parse_result,
            scope,
        ) {
            return ControlFlow::Break(result);
        }
        // Resolving again from these arms reuses the lookups they already settled.
        let resolved_arms = Self::resolution_can_yield_unknown_arm(&receiver_type)
            .then(|| self.resolve_receiver_method_refs_keeping_untyped(&receiver_type));
        if let Some(resolved_arms) = &resolved_arms
            && let Some(result) = self.dispatch_receiver_union_with_unknown_arm(
                class_name,
                node,
                &receiver,
                resolved_arms,
                parse_result,
                scope,
            )
        {
            return ControlFlow::Break(result);
        }
        let receiver_to_resolve = resolved_arms.as_ref().unwrap_or(&receiver_type);
        let track_deferred_block_receiver = (call_node.block().is_some()
            || call_node.arguments().is_some())
            && (self.defer_unresolved_body_call_sites || self.track_deferred_block_receiver_bodies)
            && self.active_method_body.is_some();
        let (receiver_type, has_deferred_receiver_candidate) = if track_deferred_block_receiver {
            let (resolved, has_deferred_method_ref) =
                self.resolve_receiver_method_refs_with_deferred_candidate(receiver_to_resolve);
            let has_deferred_ivar = Self::type_contains_method_ref(&resolved);
            (resolved, has_deferred_method_ref || has_deferred_ivar)
        } else {
            (
                self.resolve_receiver_method_refs(receiver_to_resolve),
                false,
            )
        };
        if has_deferred_receiver_candidate && let Some(body) = self.active_method_body.as_mut() {
            body.unresolved_block_receivers.insert(&receiver_type);
        }
        let is_safe_nav = call_node.is_safe_navigation();
        let active_support_try =
            matches!(method_name.as_str(), "try" | "try!") && self.rails_feature_enabled();
        let nil_safe_dispatch = is_safe_nav || active_support_try;
        let safe_nav_receiver_type = if nil_safe_dispatch {
            if Type::contains_deferred_receiver_ref(&receiver_type) {
                receiver_type.clone()
            } else {
                Self::remove_nil(&receiver_type)
            }
        } else {
            receiver_type.clone()
        };
        let safe_nav_receiver_type = self
            .active_record_records_receiver(
                &safe_nav_receiver_type,
                &method_name,
                call_node.block().is_some(),
            )
            .unwrap_or(safe_nav_receiver_type);
        let safe_nav_adds_nil = nil_safe_dispatch && Self::contains_nil(&receiver_type);
        let defer_safe_navigation = nil_safe_dispatch
            && !safe_nav_adds_nil
            && Type::contains_deferred_receiver_ref(&receiver_type);
        let wrap = |ty: Type| -> Type {
            if safe_nav_adds_nil {
                Type::from_type_vec_preserve_untyped(vec![ty, Type::Nil])
            } else if defer_safe_navigation {
                Type::deferred_safe_navigation(receiver_type.clone(), ty)
            } else {
                ty
            }
        };

        if method_name == "select" && self.rails_feature_enabled() {
            self.record_active_record_select_aliases(&receiver_type, &call_node);
        }
        let mut block_break_type: Option<Type> = None;
        let result = 'recv: {
            // A class another file declares may define the method there, so a
            // core method found here waits for the merged definitions.
            // A reference keeps no arguments or block, so only a plain call waits.
            if call_node.arguments().is_none()
                && call_node.block().is_none()
                && let Type::Singleton(name) | Type::Class(name) = &safe_nav_receiver_type
                && self.other_file_class_method_waits(
                    name.as_str(),
                    &method_name,
                    matches!(safe_nav_receiver_type, Type::Singleton(_)),
                )
            {
                break 'recv wrap(Type::ReceiverMethodRef(
                    Box::new(safe_nav_receiver_type.clone()),
                    Sym::new(&method_name),
                ));
            }
            if receiver_type == Type::Bot
                && self.node_always_exits_in_method_scope(class_name, scope, &receiver)
            {
                break 'recv Type::Bot;
            }
            if nil_safe_dispatch && safe_nav_receiver_type == Type::Bot {
                break 'recv Type::Nil;
            }
            if let Some(local_result) = self.resolve_local_singleton_method_call(
                class_name,
                &receiver,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(local_result);
            }
            if let Some(translation) =
                Self::i18n_translation_return(&safe_nav_receiver_type, &method_name, &call_node)
            {
                break 'recv wrap(translation);
            }
            if let Some(runtime_result) = self.runtime_fact_call_result(
                class_name,
                &receiver,
                &method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(runtime_result);
            }
            if let Some(refined_result) = self.resolve_refinement_method_call(
                class_name,
                &safe_nav_receiver_type,
                &method_name,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(refined_result);
            }
            // gem plugin override hook: calls to a phantom stub (an undefined gem constant) get resolved to the wrong owner by the universal fallback (the owner walk / overload chain's Class/Module/Object -> Kernel tail), e.g. `Oj.load` -> `Kernel#load -> bool`. So we settle only the (receiver, method) pairs a plugin claims ahead of the rest of the resolution chain (including untyped; falling back to a deferred ref would let the registry's lazy resolution re-misresolve it without knowing about the plugin). The plugin itself judges "the receiver has no real definition of its own", so a real definition still wins.
            if call_node.block().is_none()
                && let Some(override_ty) =
                    self.dsl_plugin_method_return_override(&safe_nav_receiver_type, &method_name)
            {
                let _ = self.collect_call_arg_types_with_kw_skip(
                    &call_node,
                    parse_result,
                    class_name,
                    scope,
                    0,
                );
                break 'recv wrap(override_ty);
            }
            let class_loads_before_args = self.class_loads;
            // Arguments collected for a plugin claim are reused by the dispatch below.
            let mut scoped_call_args = None;
            if call_node.block().is_none() && plugins::plugin_claims_call_return(&method_name) {
                let collected = self.collect_call_arg_types_scoped_with_rest_shape(
                    node,
                    parse_result,
                    class_name,
                    scope,
                );
                if collected.keywords.is_empty()
                    && let Some(call_ty) = self.dsl_plugin_call_return(
                        &safe_nav_receiver_type,
                        &method_name,
                        &collected.positional,
                    )
                {
                    break 'recv wrap(call_ty);
                }
                scoped_call_args = Some(collected);
            }
            if let Some(result) = self.infer_static_reflection_receiver_call(
                class_name,
                node,
                &receiver_type,
                &safe_nav_receiver_type,
                &method_name,
                &wrap,
                parse_result,
                scope,
            ) {
                break 'recv result;
            }

            // `Struct.new` and `Data.define` classes alias `.[]` to `.new`.
            if let Type::Singleton(target) = &safe_nav_receiver_type
                && method_name == "[]"
                && self.registry.constructor_base_class(target).is_some()
                && !self.singleton_method_has_source_override(target, "[]")
            {
                method_name = "new".to_string();
            }
            if let Some(result) = self.infer_core_receiver_call(
                class_name,
                node,
                &safe_nav_receiver_type,
                &method_name,
                &wrap,
                parse_result,
                scope,
            ) {
                break 'recv result;
            }

            let mut call_arg_types_for_generic: Vec<Type> = Vec::new();
            let mut call_kw_arg_types_for_generic: HashMap<String, Type> = HashMap::new();
            // Set once the two above hold the call's arguments as inferred.
            let mut call_args_collected = false;
            let mut user_defined_block_call_result: Option<Type> = None;
            let mut block_uses_rbs_signature = false;
            let mut first_pass_block_return: Option<Type> = None;
            let mut user_defined_no_block_enumerator_result: Option<Type> = None;
            if self.record_hover_snapshots && matches!(safe_nav_receiver_type, Type::Union(_)) {
                let collected = scoped_call_args.take().unwrap_or_else(|| {
                    self.collect_call_arg_types_scoped_with_rest_shape(
                        node,
                        parse_result,
                        class_name,
                        scope,
                    )
                });
                self.record_arg_check_site(
                    &call_node,
                    parse_result,
                    &safe_nav_receiver_type,
                    &method_name,
                    Self::receiver_is_singleton_dispatch(&receiver, scope.singleton_dispatch),
                    class_name,
                    scope.method_name.as_deref(),
                    scope.method_context_singleton_dispatch,
                    &collected.positional,
                    &collected.keywords,
                );
                scoped_call_args = Some(collected);
            }
            if let Some(target_class) = self.type_to_class_name(&safe_nav_receiver_type) {
                let CollectedCallArgs {
                    positional: mut arg_types,
                    keywords: mut kw_types,
                    mut keyword_rest_shape,
                    open_splat,
                } = scoped_call_args.take().unwrap_or_else(|| {
                    self.collect_call_arg_types_scoped_with_rest_shape(
                        node,
                        parse_result,
                        class_name,
                        scope,
                    )
                });
                let has_bot_argument = arg_types.iter().any(|ty| matches!(ty, Type::Bot))
                    || kw_types.values().any(|ty| matches!(ty, Type::Bot));
                if has_bot_argument
                    && (self.call_argument_always_exits(class_name, scope, &call_node)
                        || !self.call_arguments_include_bot_implicit_self_call(
                            &call_node,
                            &arg_types,
                            &kw_types,
                            parse_result,
                        ))
                {
                    break 'recv Type::Bot;
                }
                for ty in &mut arg_types {
                    if matches!(ty, Type::Bot) {
                        *ty = Type::Untyped;
                    }
                }
                for ty in kw_types.values_mut() {
                    if matches!(ty, Type::Bot) {
                        *ty = Type::Untyped;
                    }
                }
                if keyword_rest_shape
                    .as_deref()
                    .is_some_and(|ty| matches!(ty, Type::Bot))
                {
                    keyword_rest_shape = Some(Box::new(Type::Untyped));
                }
                call_arg_types_for_generic = arg_types.clone();
                call_kw_arg_types_for_generic = kw_types.clone();
                call_args_collected = !has_bot_argument;
                let method_is_singleton =
                    Self::receiver_is_singleton_dispatch(&receiver, scope.singleton_dispatch);
                self.record_arg_check_site(
                    &call_node,
                    parse_result,
                    &safe_nav_receiver_type,
                    &method_name,
                    method_is_singleton,
                    class_name,
                    scope.method_name.as_deref(),
                    scope.method_context_singleton_dispatch,
                    &arg_types,
                    &kw_types,
                );
                if call_node.block().is_none() {
                    user_defined_no_block_enumerator_result = self
                        .resolve_user_defined_no_block_enumerator_call(
                            &target_class,
                            &method_name,
                            method_is_singleton,
                            &arg_types,
                            &kw_types,
                        )
                        .or_else(|| {
                            self.resolve_user_defined_blockless_call(
                                &target_class,
                                &method_name,
                                method_is_singleton,
                                &safe_nav_receiver_type,
                            )
                        })
                        .or_else(|| {
                            self.resolve_user_defined_generic_call(
                                &target_class,
                                &method_name,
                                method_is_singleton,
                                &arg_types,
                            )
                        })
                        .or_else(|| {
                            self.resolve_workspace_argument_return(
                                &target_class,
                                &method_name,
                                method_is_singleton,
                                &arg_types,
                            )
                        });
                }
                block_uses_rbs_signature = self.block_call_uses_rbs_signature(
                    &target_class,
                    &method_name,
                    method_is_singleton,
                    &safe_nav_receiver_type,
                    (&arg_types, &kw_types),
                    &call_node,
                );
                let block = if matches!(
                    method_name.as_str(),
                    "instance_eval" | "instance_exec" | "class_eval" | "module_eval"
                ) || (block_uses_rbs_signature
                    && self.block_pass_chain == BlockPassChain::Bound)
                {
                    None
                } else {
                    let outer_chain = self.block_pass_chain;
                    if block_uses_rbs_signature {
                        self.block_pass_chain = BlockPassChain::Unbound;
                    }
                    let mut block_scope = scope.fork_for_block();
                    let outer_discarded =
                        std::mem::replace(&mut self.in_discarded_block_walk, true);
                    let block = self.infer_user_defined_call_block_with_break(
                        &target_class,
                        &method_name,
                        method_is_singleton,
                        Some(&safe_nav_receiver_type),
                        class_name,
                        &call_node,
                        parse_result,
                        &mut block_scope,
                    );
                    self.in_discarded_block_walk = outer_discarded;
                    self.block_pass_chain = outer_chain;
                    block.map(|(block, break_type)| {
                        block_break_type = break_type;
                        block
                    })
                };
                first_pass_block_return = block.as_ref().map(|block| block.return_type.clone());
                if let Some(block) = block.as_ref() {
                    self.record_hover_block_return(&call_node, block.return_type.clone());
                }
                let forwarded_block = (block.is_none()
                    && Self::forwards_current_block_param(&call_node, scope))
                .then(Self::forwarded_block_sig);
                user_defined_block_call_result = block
                    .as_ref()
                    .or(forwarded_block.as_ref())
                    .and_then(|block| {
                        self.resolve_user_defined_block_call_return(
                            &target_class,
                            &method_name,
                            method_is_singleton,
                            &arg_types,
                            &kw_types,
                            block,
                        )
                    });
                if forwarded_block.is_some() && user_defined_block_call_result.is_none() {
                    self.late_block_forwards.push((
                        target_class.clone(),
                        method_name.clone(),
                        method_is_singleton,
                    ));
                }
                self.record_inferred_call_site(&target_class, {
                    let caller_context =
                        self.call_site_caller_context_for_target(TargetedCallSite {
                            target_class: &target_class,
                            method_name: &method_name,
                            method_is_singleton,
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
                        method_is_singleton,
                        arg_types,
                        keyword_arg_types,
                        keyword_rest_shape,
                        block: block.map(Box::new),
                        caller_context,
                        open_splat,
                        self_call: matches!(receiver, Node::SelfNode { .. }),
                    }
                });
            } else if self.coverage_recorder.is_some() && scoped_call_args.is_none() {
                let _ = self.collect_call_arg_types_scoped(node, parse_result, class_name, scope);
            }

            if let Some(block_result) = user_defined_block_call_result {
                break 'recv wrap(block_result);
            }
            if let Some(enum_result) = user_defined_no_block_enumerator_result {
                break 'recv wrap(enum_result);
            }
            // `freeze` returns the receiver whatever a deferred element resolves to.
            if method_name == "freeze"
                && call_node.arguments().is_none()
                && call_node.block().is_none()
                && matches!(
                    safe_nav_receiver_type,
                    Type::Record(_) | Type::Tuple(_) | Type::Hash(..) | Type::Array(_)
                )
            {
                break 'recv wrap(safe_nav_receiver_type.clone());
            }

            if call_node.block().is_none()
                && matches!(method_name.as_str(), "find" | "first" | "last" | "take")
                && let Some(ar_result) = self.refine_active_record_find_with_args(
                    &safe_nav_receiver_type,
                    &method_name,
                    call_arg_types_for_generic.first(),
                    // Splatted tuples count as their elements (`find(*[1, 2])`).
                    call_arg_types_for_generic.len(),
                )
            {
                break 'recv wrap(ar_result);
            }

            if let Some(grouped) = self.active_record_grouped_calculation_return(
                &safe_nav_receiver_type,
                &method_name,
                &call_node,
            ) {
                break 'recv wrap(grouped);
            }

            if call_node.block().is_none()
                && let Some(args) = call_node.arguments()
                && crate::rails::relation_api::reads_columns(&method_name)
            {
                let arg_nodes: Vec<_> = args.arguments().iter().collect();
                let symbol_args: Vec<String> = arg_nodes
                    .iter()
                    .filter_map(Self::extract_symbol_literal_name)
                    .collect();
                if symbol_args.len() == arg_nodes.len()
                    && let Some(column_result) = self.refine_active_record_column_call(
                        &safe_nav_receiver_type,
                        &method_name,
                        &symbol_args,
                    )
                {
                    break 'recv wrap(column_result);
                }
            }

            if call_node.block().is_none()
                && let Some(column_result) = self.active_record_attribute_read(
                    class_name,
                    &receiver,
                    &safe_nav_receiver_type,
                    &call_node,
                    &method_name,
                    scope,
                )
            {
                break 'recv wrap(column_result);
            }

            if let Some(enumerator_result) = self.resolve_enumerator_singleton_call(
                class_name,
                &safe_nav_receiver_type,
                &call_node,
                &method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(enumerator_result);
            }
            if let Some(object_space_result) = self.resolve_object_space_each_object_call(
                class_name,
                &safe_nav_receiver_type,
                &call_node,
                &method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(object_space_result);
            }

            let block_stage_result = if call_node.block().is_some() {
                self.infer_receiver_block_call(
                    class_name,
                    node,
                    &safe_nav_receiver_type,
                    &method_name,
                    &call_arg_types_for_generic,
                    block_uses_rbs_signature,
                    &mut first_pass_block_return,
                    &wrap,
                    parse_result,
                    scope,
                )
            } else {
                self.infer_receiver_blockless_call(
                    class_name,
                    node,
                    &safe_nav_receiver_type,
                    &method_name,
                    &call_arg_types_for_generic,
                    &call_kw_arg_types_for_generic,
                    &wrap,
                    parse_result,
                    scope,
                )
            };
            if let Some(result) = block_stage_result {
                break 'recv result;
            }

            if let Some(overload_result) = self.resolve_overloaded_call(
                &call_node,
                &safe_nav_receiver_type,
                &method_name,
                class_name,
                parse_result,
                scope,
                (call_args_collected && self.class_loads == class_loads_before_args).then_some((
                    call_arg_types_for_generic.as_slice(),
                    &call_kw_arg_types_for_generic,
                )),
            ) {
                break 'recv wrap(overload_result);
            }

            if let Some(forwarded_result) = self.resolve_forwarded_receiver_call(
                &safe_nav_receiver_type,
                &receiver,
                &call_node,
                class_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(forwarded_result);
            }

            let effective_receiver =
                self.try_resolve_receiver_inline(class_name, &safe_nav_receiver_type);
            if effective_receiver != safe_nav_receiver_type
                && let Some(result) = self.dispatch_receiver_union_with_unknown_arm(
                    class_name,
                    node,
                    &receiver,
                    &effective_receiver,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(result);
            }
            let resolved =
                self.resolve_method_on_call(&effective_receiver, &method_name, &call_node);
            let resolved = if call_node.block().is_some() {
                self.block_overload_return_for_enumerator(
                    &effective_receiver,
                    &method_name,
                    resolved,
                )
            } else {
                resolved
            };
            if Self::is_unresolved_receiver(&effective_receiver)
                && let Some(block) = call_node.block().and_then(|block| block.as_block_node())
            {
                self.unwalked_receiver_blocks
                    .insert(block.location().start_offset());
            }
            let (safe_nav_unknown, safe_nav_deferred) =
                Self::receiver_union_flags(&safe_nav_receiver_type);
            let (effective_unknown, has_deferred_union_member) =
                if safe_nav_receiver_type == effective_receiver {
                    (safe_nav_unknown, safe_nav_deferred)
                } else {
                    Self::receiver_union_flags(&effective_receiver)
                };
            let has_unknown_union_member = safe_nav_unknown || effective_unknown;
            let can_defer_receiver_call = has_deferred_union_member
                && call_node.block().is_none()
                && call_node
                    .arguments()
                    .is_none_or(|arguments| arguments.arguments().iter().next().is_none());
            let is_known_nil_predicate = method_name == "nil?"
                && resolved == Type::Bool
                && !self.source_method_name_is_defined("nil?");
            let is_known_rails_boolean_predicate =
                resolved == Type::Bool && self.is_known_rails_boolean_predicate(&method_name);
            let has_unknown_deferred_result = has_deferred_union_member
                && !is_known_rails_boolean_predicate
                && ((!can_defer_receiver_call && !is_known_nil_predicate)
                    || Self::type_contains_untyped(&resolved)
                    || (method_name == "nil?" && self.source_method_name_is_defined("nil?"))
                    || (resolved == Type::Bool
                        && method_name.ends_with('?')
                        && !method_tables::RBS_CORE_BOOL_METHODS.contains(&method_name.as_str())));
            let has_unknown_receiver = (has_unknown_union_member
                && !is_known_nil_predicate
                && !is_known_rails_boolean_predicate)
                || has_unknown_deferred_result;
            let has_deferred_receiver = has_deferred_union_member
                && can_defer_receiver_call
                && !is_known_nil_predicate
                && !is_known_rails_boolean_predicate;
            let keep_symbolic_result = matches!(method_name.as_str(), "presence" | "presence_in")
                && resolved != Type::Untyped;
            let structural = if !has_unknown_receiver
                && !has_deferred_receiver
                && (resolved == Type::Untyped || matches!(resolved, Type::ReceiverMethodRef(_, _)))
            {
                self.resolve_deferred_structural_call(
                    class_name,
                    &safe_nav_receiver_type,
                    &method_name,
                    &call_node,
                    parse_result,
                    scope,
                )
            } else {
                None
            };
            let result = if has_unknown_receiver {
                Type::Untyped
            } else if has_deferred_receiver && !keep_symbolic_result {
                Self::deferred_method_call_for_receiver_union(&effective_receiver, &method_name)
            } else if resolved != Type::Untyped
                && (Self::is_concrete(&resolved) || keep_symbolic_result)
            {
                resolved
            } else if method_name != "tap"
                && Self::block_argument_symbol_name(&call_node).is_some()
                && resolved != Type::Untyped
                && resolved == effective_receiver
            {
                // `each(&:sym)` returns its receiver and the symbol call only sees
                // elements, so the receiver's own references resolve later.
                resolved
            } else if let Some(structural) = structural {
                structural
            } else if call_node.block().is_none()
                && matches!(resolved, Type::ReceiverMethodRef(_, _))
            {
                let fallback_arg_types;
                let literal_arg_types = if call_arg_types_for_generic.is_empty()
                    && matches!(safe_nav_receiver_type, Type::Union(_))
                    && Self::literal_call_method_uses_args(&method_name)
                {
                    fallback_arg_types = self
                        .collect_call_arg_types_scoped(node, parse_result, class_name, scope)
                        .0;
                    &fallback_arg_types
                } else {
                    &call_arg_types_for_generic
                };
                Self::resolve_literal_call(&safe_nav_receiver_type, &method_name, literal_arg_types)
                    .unwrap_or_else(|| {
                        Type::ReceiverMethodRef(
                            Box::new(safe_nav_receiver_type.clone()),
                            Sym::new(&method_name),
                        )
                    })
            } else {
                let call = Type::ReceiverMethodRef(
                    Box::new(safe_nav_receiver_type.clone()),
                    Sym::new(&method_name),
                );
                // The receiver may turn out to be a relation whose block form
                // differs from the blockless one (`find_each { }`).
                if call_node.block().is_some()
                    && crate::rails::relation_api::returns_nil_with_block(&method_name)
                {
                    Type::BlockCallRef(Box::new(call), Box::new(Type::Untyped))
                } else {
                    call
                }
            };
            wrap(result)
        };

        let result = Self::include_optional_control_type(result, &block_break_type);
        self.note_param_call_shape_drop(&call_node, &safe_nav_receiver_type, &result);
        self.note_reference_call_shape_drop(&call_node, &safe_nav_receiver_type, &result, scope);
        // The call is still walked so its arguments reach a definition in another file.
        let result = match self.explicit_receiver_private_reach(
            &receiver,
            &safe_nav_receiver_type,
            &method_name,
        ) {
            PrivateReach::None => result,
            PrivateReach::Raises => wrap(Type::Untyped),
            PrivateReach::DefinedElsewhere => wrap(Type::ReceiverMethodRef(
                Box::new(safe_nav_receiver_type.clone()),
                Sym::new(&method_name),
            )),
        };
        let result = Self::override_result_with_self_fact(
            scope,
            class_name,
            &call_node,
            &method_name,
            result,
        );
        let original_result = result;
        let assignment_result = self.setter_assigned_value_type(
            class_name,
            &method_name,
            &call_node,
            parse_result,
            scope,
        );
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
                    .unwrap_or(&method_name)
                    .to_string()
            } else {
                method_name.clone()
            };
            let snapshot_target = if is_assignment_write {
                HoverTarget::Value(hover_result)
            } else {
                HoverTarget::MethodCall {
                    receiver_type: receiver_type.clone(),
                    result_type: result.clone(),
                    has_block: call_node.block().is_some(),
                    safe_navigation: call_node.is_safe_navigation(),
                    singleton_dispatch: scope.singleton_dispatch,
                    respond_to_guards: if scope.respond_to_guards.is_empty() {
                        Vec::new()
                    } else {
                        call_node
                            .receiver()
                            .and_then(|receiver| Self::respond_to_guard_subject(&receiver))
                            .map_or_else(Vec::new, |name| scope.respond_to_guards_for_local(&name))
                    },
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
            self.record_unresolved_constant_receiver(&call_node, parse_result, class_name, scope);
            if is_assignment_write && method_name != "[]=" {
                self.push_definition_snapshot(DefinitionSnapshot {
                    start: msg_loc.start_offset(),
                    end: msg_loc.end_offset(),
                    target: DefinitionLookupTarget::MethodCall {
                        receiver_type: receiver_type.clone(),
                        method_name: method_name.clone(),
                    },
                });
            }
        }
        if is_assignment_write
            && method_name != "[]="
            && let Some(target_class) = self.type_to_class_name(&receiver_type)
            && let Some(args) = call_node.arguments()
            && let Some(first_arg) = args.arguments().iter().next()
        {
            let arg_type = self.infer_node_type(class_name, &first_arg, parse_result, scope);
            self.widen_virtual_attribute_from_setter_call(&target_class, &method_name, &arg_type);
        }
        ControlFlow::Continue(result)
    }

    /// Reflection whose target is known statically: `ancestors`, `const_get`, `send` with a literal
    /// name, and `constantize`.
    #[allow(clippy::too_many_arguments)]
    fn infer_static_reflection_receiver_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        receiver_type: &Type,
        safe_nav_receiver_type: &Type,
        method_name: &str,
        wrap: &impl Fn(Type) -> Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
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

    /// Core methods with results more precise than their RBS signatures: constructors, indexing,
    /// regexp matches, collection methods, and method or proc objects.
    #[allow(clippy::too_many_arguments)]
    fn infer_core_receiver_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,

        safe_nav_receiver_type: &Type,
        method_name: &str,
        wrap: &impl Fn(Type) -> Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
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
                    self.record_inferred_call_site(&target_class, {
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
                    });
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

    /// A call with a block: precise results of known block methods, then the receiver's
    /// method with the block's parameter and return types.
    #[allow(clippy::too_many_arguments)]
    fn infer_receiver_block_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        safe_nav_receiver_type: &Type,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
        block_uses_rbs_signature: bool,
        first_pass_block_return: &mut Option<Type>,
        wrap: &impl Fn(Type) -> Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let result = 'recv: {
            if matches!(method_name, "instance_eval" | "instance_exec")
                && let Some(eval_result) = self.resolve_instance_eval_block(
                    class_name,
                    &call_node,
                    safe_nav_receiver_type,
                    method_name,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(eval_result);
            }
            if let Some(product_result) = self.resolve_array_product_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(product_result);
            }
            if let Some(arrangement_result) = self.resolve_array_arrangement_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result_inner(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                true,
                &arrangement_result,
            ) {
                break 'recv wrap(arrangement_result);
            }
            if let Some(mutating_result) = self.resolve_array_mutating_identity_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(mutating_result);
            }
            if method_name == "zip"
                && let Some(zip_result) = self.resolve_array_zip_block_call(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
                && self.rbs_return_allows_refined_result_inner(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    true,
                    &zip_result,
                )
            {
                break 'recv wrap(zip_result);
            }
            if method_name == "to_h"
                && let Some(to_h_result) = self.resolve_to_h_block_from_pair_receiver(
                    class_name,
                    &call_node,
                    safe_nav_receiver_type,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(to_h_result);
            }
            if let Some(active_support_result) = self.resolve_active_support_block_method(
                class_name,
                &call_node,
                safe_nav_receiver_type,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(active_support_result);
            }
            if let Some(to_set_result) = self.resolve_to_set_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result_inner(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                true,
                &to_set_result,
            ) {
                break 'recv wrap(to_set_result);
            }
            if let Some(match_result) = self.resolve_regexp_match_call(
                class_name,
                &receiver,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(match_result);
            }
            if let Some(scan_result) = self.resolve_string_scan_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(scan_result);
            }
            if let Some(string_each_result) = self.resolve_literal_string_each_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(string_each_result);
            }
            if method_name == "step"
                && let Some(step_result) = self.resolve_numeric_step_block_call(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(step_result);
            }
            if let Some(lazy_result) = self.resolve_lazy_enumerator_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(lazy_result);
            }
            if let Some(slice_result) = self.resolve_array_edge_or_slice_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(slice_result);
            }
            if let Some(block_result) = self.resolve_symbol_to_proc(
                class_name,
                &call_node,
                safe_nav_receiver_type,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(block_result);
            }
            if method_name == "with_index"
                && let Some(block_result) = self.resolve_block_dependent_enumerator_with_index(
                    class_name,
                    &receiver,
                    &call_node,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(block_result);
            }
            // `&block` forwarding the method's own block gives what `yield` gives.
            let own_block_return = if Self::forwards_current_block_param(&call_node, scope) {
                Some(Type::BlockReturnRef)
            } else {
                first_pass_block_return.clone()
            };
            let outer_chain = self.block_pass_chain;
            if block_uses_rbs_signature {
                if outer_chain == BlockPassChain::Unbound {
                    self.unbound_block_return = first_pass_block_return.take();
                } else {
                    self.block_pass_chain = BlockPassChain::Bound;
                }
            }
            // The block form of a framework method can differ from the blockless
            // signature the generic dispatch reads (`find_each { }` is nil).
            let framework_block_result = self.synthetic_active_record_block_method_return(
                safe_nav_receiver_type,
                method_name,
                own_block_return.as_ref(),
            );
            let generic_result = if framework_block_result.is_some() {
                None
            } else {
                self.resolve_block_call_generic(
                    class_name,
                    &call_node,
                    safe_nav_receiver_type,
                    method_name,
                    parse_result,
                    scope,
                )
            };
            self.block_pass_chain = outer_chain;
            self.unbound_block_return = None;
            if let Some(block_result) = generic_result {
                break 'recv wrap(block_result);
            }
            if let Some(framework_result) = framework_block_result {
                break 'recv wrap(framework_result);
            }
            return None;
        };
        Some(result)
    }

    /// A call without a block: precise results of known core and framework methods.
    #[allow(clippy::too_many_arguments)]
    fn infer_receiver_blockless_call(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        safe_nav_receiver_type: &Type,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
        call_kw_arg_types_for_generic: &HashMap<String, Type>,
        wrap: &impl Fn(Type) -> Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let result = 'recv: {
            if matches!(method_name, "inject" | "reduce")
                && matches!(&safe_nav_receiver_type, Type::Array(_) | Type::Tuple(_))
                && let Some(sym_proc_result) = self.resolve_inject_symbol_proc(
                    safe_nav_receiver_type,
                    &call_node,
                    class_name,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(sym_proc_result);
            }
            if let Some(active_support_result) = self.resolve_active_support_no_block_method(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
            ) {
                break 'recv wrap(active_support_result);
            }
            if method_name == "to_h"
                && let Some(hash_result) = Self::array_pairs_to_hash_type(safe_nav_receiver_type)
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &hash_result,
                )
            {
                break 'recv wrap(hash_result);
            }
            if let Some(to_set_result) = self.resolve_to_set_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &to_set_result,
            ) {
                break 'recv wrap(to_set_result);
            }
            if let Some(match_result) = self.resolve_regexp_match_call(
                class_name,
                &receiver,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(match_result);
            }
            if let Some(scan_result) = self.resolve_string_scan_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) {
                break 'recv wrap(scan_result);
            }
            if let Some(product_result) = self.resolve_array_product_no_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &product_result,
            ) {
                break 'recv wrap(product_result);
            }
            if let Some(zip_result) = self.resolve_array_zip_no_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &zip_result,
            ) {
                break 'recv wrap(zip_result);
            }
            if let Some(arrangement_result) = self.resolve_array_arrangement_no_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &arrangement_result,
            ) {
                break 'recv wrap(arrangement_result);
            }
            if method_name == "join"
                && call_arg_types_for_generic.len() <= 1
                && let Some(join_result) = Self::array_join_call_result(
                    safe_nav_receiver_type,
                    call_arg_types_for_generic.first(),
                )
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &join_result,
                )
            {
                break 'recv wrap(join_result);
            }
            if method_name == "*"
                && call_arg_types_for_generic.len() == 1
                && matches!(
                    call_arg_types_for_generic.first(),
                    Some(Type::LiteralString(_) | Type::String)
                )
                && let Some(join_result) = Self::array_join_call_result(
                    safe_nav_receiver_type,
                    call_arg_types_for_generic.first(),
                )
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &join_result,
                )
            {
                break 'recv wrap(join_result);
            }
            if method_name == "*"
                && call_arg_types_for_generic.len() == 1
                && call_arg_types_for_generic
                    .first()
                    .is_some_and(Self::integer_or_integer_union)
                && let Some(repeated_type) = Self::array_repeat_call_result(safe_nav_receiver_type)
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &repeated_type,
                )
            {
                break 'recv wrap(repeated_type);
            }
            if method_name == "transpose"
                && call_node.arguments().is_none()
                && let Some(transposed) = Self::transpose_call_result(safe_nav_receiver_type)
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &transposed,
                )
            {
                break 'recv wrap(transposed);
            }
            if method_name == "compact!"
                && matches!(&safe_nav_receiver_type, Type::Tuple(_) | Type::Array(_))
            {
                break 'recv wrap(Self::compact_bang_call_result(safe_nav_receiver_type));
            }
            if method_name == "flatten!"
                && matches!(&safe_nav_receiver_type, Type::Tuple(_) | Type::Array(_))
                && let Some(flattened) = self.flatten_call_result(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(flattened.union_with(Type::Nil));
            }
            if let Some(mutating_result) =
                Self::array_mutating_identity_call_result(safe_nav_receiver_type, method_name)
            {
                break 'recv wrap(mutating_result);
            }
            if matches!(method_name, "grep" | "grep_v")
                && let Some(grep_result) = self.resolve_grep_no_block(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    method_name,
                    parse_result,
                    scope,
                )
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &grep_result,
                )
            {
                break 'recv wrap(grep_result);
            }
            if let Some(array_set_result) = self.resolve_array_set_operation(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &array_set_result,
            ) {
                break 'recv wrap(array_set_result);
            }
            if let Some(set_result) = self.resolve_set_operation_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(set_result);
            }
            if method_name == "step"
                && let Some(step_result) = self.resolve_numeric_step_no_block_call(
                    class_name,
                    safe_nav_receiver_type,
                    &call_node,
                    parse_result,
                    scope,
                )
            {
                break 'recv wrap(step_result);
            }
            if let Some(chain_result) = self.resolve_enumerable_chain_call(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &call_node,
            ) && self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &chain_result,
            ) {
                break 'recv wrap(chain_result);
            }
            if let Some(lazy_result) = self.resolve_lazy_enumerator_no_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(lazy_result);
            }
            if let Some(slice_result) = self.resolve_array_edge_or_slice_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && (method_name == "fetch_values"
                || self.call_args_use_literal_float_integer_conversion(
                    class_name,
                    &call_node,
                    parse_result,
                    scope,
                )
                || self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &slice_result,
                ))
            {
                break 'recv wrap(slice_result);
            }
            if matches!(&safe_nav_receiver_type, Type::Union(_))
                && call_node.arguments().is_none()
                && let Some(array_edge_result) =
                    Self::resolve_array_edge_no_arg_call(safe_nav_receiver_type, method_name)
                && self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &array_edge_result,
                )
            {
                break 'recv wrap(array_edge_result);
            }
            if matches!(method_name, "each_slice" | "each_cons")
                && call_node
                    .arguments()
                    .is_some_and(|a| a.arguments().iter().count() == 1)
            {
                let window_size =
                    self.enumerable_window_size(&call_node, class_name, parse_result, scope);
                let window_result = Self::enumerable_window_enumerator_type(
                    safe_nav_receiver_type,
                    method_name,
                    window_size,
                );
                if self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &window_result,
                ) {
                    break 'recv wrap(window_result);
                }
            }
            if let Some(enum_result) = self.resolve_to_enum_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) {
                break 'recv wrap(enum_result);
            }
            if let Some(each_entry_result) = Self::resolve_each_entry_no_block_call(
                safe_nav_receiver_type,
                method_name,
                &call_node,
            ) {
                break 'recv wrap(each_entry_result);
            }
            if let Some(string_slice_result) = self.resolve_literal_string_slice_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && (self.call_args_use_literal_float_integer_conversion(
                class_name,
                &call_node,
                parse_result,
                scope,
            ) || self.rbs_return_allows_refined_result(
                safe_nav_receiver_type,
                method_name,
                call_arg_types_for_generic,
                &string_slice_result,
            )) {
                break 'recv wrap(string_slice_result);
            }
            if let Some(line_result) = self.resolve_literal_string_line_no_block_call(
                class_name,
                safe_nav_receiver_type,
                &call_node,
                method_name,
                parse_result,
                scope,
            ) && (method_name == "each_line"
                && call_node
                    .arguments()
                    .is_some_and(|args| args.arguments().iter().next().is_some())
                || self.rbs_return_allows_refined_result(
                    safe_nav_receiver_type,
                    method_name,
                    call_arg_types_for_generic,
                    &line_result,
                ))
            {
                break 'recv wrap(line_result);
            }
            if matches!(method_name, "unpack" | "unpack1")
                && self.type_to_class_name(safe_nav_receiver_type).as_deref() == Some("String")
                && let Some(template_arg) = call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
            {
                let template_type =
                    self.infer_node_type(class_name, &template_arg, parse_result, scope);
                let unpack_result = if method_name == "unpack" {
                    Self::string_unpack_result_from_template_type(&template_type)
                } else {
                    Self::string_unpack1_result_from_template_type(&template_type)
                };
                if let Some(unpack_result) = unpack_result
                    && self.rbs_return_allows_refined_result(
                        safe_nav_receiver_type,
                        method_name,
                        call_arg_types_for_generic,
                        &unpack_result,
                    )
                {
                    break 'recv wrap(unpack_result);
                }
            }
            if method_name == "*"
                && Self::literal_call_receiver_is_supported(safe_nav_receiver_type)
            {
                let literal_arg_types;
                let literal_call_arg_types: &[Type] =
                    if call_arg_types_for_generic.is_empty() && call_node.arguments().is_some() {
                        literal_arg_types = self
                            .collect_call_arg_types_scoped(node, parse_result, class_name, scope)
                            .0;
                        &literal_arg_types
                    } else {
                        call_arg_types_for_generic
                    };
                if let Some(literal_result) = Self::resolve_literal_call(
                    safe_nav_receiver_type,
                    method_name,
                    literal_call_arg_types,
                ) {
                    break 'recv wrap(literal_result);
                }
            }
            if Self::literal_call_preempts_dispatch(method_name) {
                let literal_arg_types;
                let literal_call_arg_types: &[Type] =
                    if call_arg_types_for_generic.is_empty() && call_node.arguments().is_some() {
                        literal_arg_types = self
                            .collect_call_arg_types_scoped(node, parse_result, class_name, scope)
                            .0;
                        &literal_arg_types
                    } else {
                        call_arg_types_for_generic
                    };
                if let Some(literal_result) = Self::resolve_literal_call(
                    safe_nav_receiver_type,
                    method_name,
                    literal_call_arg_types,
                ) {
                    break 'recv wrap(literal_result);
                }
            }
            if let Some(grouped) = self.active_record_grouped_calculation_return(
                safe_nav_receiver_type,
                method_name,
                &call_node,
            ) {
                break 'recv wrap(grouped);
            }
            let call_arg_count = call_arg_types_for_generic
                .len()
                .max(Self::call_node_positional_arg_count(&call_node));
            if let Some(no_block_result) = self.resolve_no_block_generic(
                safe_nav_receiver_type,
                method_name,
                call_arg_count,
                call_arg_types_for_generic,
                call_kw_arg_types_for_generic,
            ) {
                break 'recv wrap(no_block_result);
            }
            return None;
        };
        Some(result)
    }
}
