//! Entry points of the collection pass over a file's top level.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub fn collect_top_level_definitions_and_calls(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        sig_source: Option<String>,
    ) {
        match node {
            Node::DefNode { .. } => {
                let sigs = sig_source.map(|s| vec![s]);
                let owner_class = node
                    .as_def_node()
                    .and_then(|d| d.receiver())
                    .map(|recv| Self::def_receiver_expression(&recv).unwrap_or(recv))
                    .and_then(|recv| match recv {
                        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                            let raw = self.resolve_constant_path(&recv, parse_result);
                            (raw != "Unknown").then(|| raw.trim_scope_prefix().to_string())
                        }
                        _ => None,
                    });
                if let Some(owner) = owner_class {
                    let owner = self
                        .canonicalize_namespace(&owner, "Object")
                        .unwrap_or(owner);
                    self.collect_method_def_with_singleton(
                        &owner,
                        node,
                        parse_result,
                        comments,
                        MethodCollectionOptions {
                            sig_sources: sigs,
                            annotation_anchor_offset: None,
                            force_singleton: true,
                            singleton_class_constants: false,
                            cvar_owner: None,
                        },
                    );
                } else {
                    self.collect_method_def("Object", node, parse_result, comments, sigs);
                }
            }
            Node::ClassNode { .. } => {
                let class_node = node.as_class_node().expect("must be ClassNode");
                let class_name = self.resolve_nested_definition_name(
                    "Object",
                    &class_node.constant_path(),
                    parse_result,
                );
                self.record_definition(&class_name);
                let class_loc =
                    offset_to_location(parse_result.source(), class_node.location().start_offset());
                self.record_source_class_definition(&class_name, class_loc);
                if let Some(ref fp) = self.file_path {
                    self.registry.set_file_path(&class_name, fp);
                }
                self.push_class_or_module_definition_hover(
                    &class_node.constant_path(),
                    &class_name,
                );
                if let Some(superclass) = class_node.superclass() {
                    if Self::is_struct_new_call(&superclass, parse_result) {
                        let call = superclass.as_call_node().expect("must be CallNode");
                        self.collect_struct_new_members(
                            &class_name,
                            &call,
                            parse_result,
                            comments,
                            true,
                        );
                    } else if self.supports_data_define()
                        && Self::is_data_define_call(&superclass, parse_result)
                    {
                        let call = superclass.as_call_node().expect("must be CallNode");
                        self.collect_struct_new_members(
                            &class_name,
                            &call,
                            parse_result,
                            comments,
                            false,
                        );
                    } else {
                        let superclass_name = self.resolve_constant_path(&superclass, parse_result);
                        if superclass_name != "Unknown" {
                            let superclass_is_absolute = superclass_name.starts_with("::");
                            let superclass_name = self
                                .follow_namespace_alias(&superclass_name, "Object")
                                .unwrap_or(superclass_name);
                            self.record_reference(&superclass_name);
                            self.set_source_superclass(
                                &class_name,
                                &superclass_name,
                                superclass_is_absolute,
                            );
                            self.push_class_or_module_definition_hover(
                                &superclass,
                                &superclass_name,
                            );
                        } else {
                            self.registry.mark_superclass_unknown(&class_name);
                        }
                    }
                }
                let inherits_active_job =
                    self.register_rails_framework_methods(&class_name, class_loc);
                self.dsl_plugin_register_on_class(&class_name, class_loc);
                self.extract_sorbet_class_modifiers(&class_name, node, parse_result, comments);
                self.extract_class_type_params(&class_name, node, parse_result, comments);
                if let Some(body) = class_node.body() {
                    self.with_definition_nesting("Object", &class_name, |engine| {
                        engine.collect_class_body(&class_name, &body, parse_result, comments);
                    });
                }
                if self.rails_feature_enabled() && self.is_active_record_model_class(&class_name) {
                    self.register_active_record_relation_model_methods(&class_name, class_loc);
                }
                self.register_active_job_helpers(&class_name, class_loc, inherits_active_job);
            }
            Node::ModuleNode { .. } => {
                let module_node = node.as_module_node().expect("must be ModuleNode");
                let module_name = self.resolve_nested_definition_name(
                    "Object",
                    &module_node.constant_path(),
                    parse_result,
                );
                self.record_definition(&module_name);
                let module_loc = offset_to_location(
                    parse_result.source(),
                    module_node.location().start_offset(),
                );
                self.record_source_class_definition(&module_name, module_loc);
                if let Some(ref fp) = self.file_path {
                    self.registry.set_file_path(&module_name, fp);
                }
                self.registry.set_is_module(&module_name, true);
                self.push_class_or_module_definition_hover(
                    &module_node.constant_path(),
                    &module_name,
                );
                self.extract_sorbet_class_modifiers(&module_name, node, parse_result, comments);
                self.extract_class_type_params(&module_name, node, parse_result, comments);
                if let Some(body) = module_node.body() {
                    self.with_definition_nesting("Object", &module_name, |engine| {
                        engine.collect_class_body(&module_name, &body, parse_result, comments);
                    });
                }
            }
            Node::SingletonClassNode { .. } => {
                // Top-level `class << SomeConst` — open the constant's singleton class. Body methods land on `SomeConst`'s singleton; constants land on `SomeConst`.
                // Without this handler the body would be silently dropped.
                let sc_node = node
                    .as_singleton_class_node()
                    .expect("must be SingletonClassNode");
                let expr = sc_node.expression();
                let owner = match expr {
                    Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                        let raw = self.resolve_constant_path(&expr, parse_result);
                        if raw == "Unknown" {
                            None
                        } else {
                            Some(raw.trim_scope_prefix().to_string())
                        }
                    }
                    _ => None,
                };
                if let Some(owner) = owner
                    && let Some(body) = sc_node.body()
                {
                    self.collect_class_body_inner(
                        &owner,
                        &body,
                        parse_result,
                        comments,
                        ClassBodyCollectionOptions::new(true, Scope::default()),
                    );
                }
            }
            Node::ConstantWriteNode { .. } => {
                let write_node = node
                    .as_constant_write_node()
                    .expect("must be ConstantWriteNode");
                let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let loc =
                    offset_to_location(parse_result.source(), write_node.location().start_offset());
                if self.collect_struct_class_constant(
                    "Object",
                    &const_name,
                    &write_node.value(),
                    loc,
                    parse_result,
                    comments,
                ) || self.collect_dynamic_namespace_constant(
                    "Object",
                    &const_name,
                    &write_node.value(),
                    parse_result,
                    comments,
                    self.top_level_scope.clone(),
                ) {
                } else if let Some(alias_type) =
                    self.try_extract_type_alias(&write_node.value(), parse_result)
                {
                    self.constants
                        .insert(const_name.clone(), alias_type.clone());
                } else {
                    let scope = self.top_level_scope.clone();
                    let unresolved_before = self.unresolved_constant_reads;
                    let value_type =
                        self.infer_node_type("Object", &write_node.value(), parse_result, &scope);
                    self.note_pending_constant_write(node, unresolved_before, &scope);
                    let value_type = self.forward_namespace_alias_type(
                        &const_name,
                        &write_node.value(),
                        parse_result,
                        value_type,
                    );
                    self.constants
                        .insert(const_name.clone(), value_type.clone());
                    let alias = self.constant_write_alias(
                        "Object",
                        &write_node.value(),
                        &value_type,
                        parse_result,
                    );
                    self.registry.set_constant_entry(
                        "Object",
                        &const_name,
                        value_type,
                        Some(offset_to_location(
                            parse_result.source(),
                            write_node.location().start_offset(),
                        )),
                        self.file_path.as_deref(),
                        alias,
                    );
                }
            }
            Node::ConstantOrWriteNode { .. }
                if self.collect_struct_or_write_constant(
                    "Object",
                    node,
                    parse_result,
                    comments,
                ) => {}
            Node::ConstantOrWriteNode { .. }
            | Node::ConstantAndWriteNode { .. }
            | Node::ConstantOperatorWriteNode { .. }
            | Node::ConstantPathWriteNode { .. }
            | Node::ConstantPathOrWriteNode { .. }
            | Node::ConstantPathAndWriteNode { .. }
            | Node::ConstantPathOperatorWriteNode { .. }
            | Node::ShareableConstantNode { .. } => {
                let scope = Scope::default();
                let _ = self.infer_node_type("Object", node, parse_result, &scope);
            }
            Node::MultiWriteNode { .. } => {
                let mut scope = Scope::default();
                let unresolved_before = self.unresolved_constant_reads;
                let _ = self.process_multi_write("Object", node, parse_result, &mut scope);
                self.note_pending_constant_write(node, unresolved_before, &Scope::default());
            }
            Node::CallNode { .. } => {
                let call_node = node.as_call_node().expect("must be CallNode");
                if self.collect_refinement_call("Object", &call_node, parse_result) {
                    return;
                }
                let scope = self.top_level_scope.clone();
                let collected_static_send_definition = if let Some(sent_method_name) =
                    self.static_send_target_method_name("Object", &call_node, parse_result, &scope)
                {
                    match sent_method_name.as_str() {
                        "alias_method" => {
                            if let Some(target) = self.class_body_send_definition_target(
                                "Object",
                                &call_node,
                                parse_result,
                                false,
                            ) {
                                self.collect_alias_method_scoped(
                                    &target.owner,
                                    &call_node,
                                    parse_result,
                                    target.in_singleton_class,
                                    1,
                                    &scope,
                                );
                                true
                            } else {
                                false
                            }
                        }
                        "define_method" => {
                            if let Some(target) = self.class_body_send_definition_target(
                                "Object",
                                &call_node,
                                parse_result,
                                false,
                            ) {
                                self.collect_define_method_scoped(
                                    &target.owner,
                                    &call_node,
                                    parse_result,
                                    comments,
                                    target.in_singleton_class,
                                    1,
                                    &scope,
                                );
                                true
                            } else {
                                false
                            }
                        }
                        "define_singleton_method" => {
                            if let Some(owner) = self.resolve_static_definition_receiver_owner(
                                "Object",
                                call_node.receiver().as_ref(),
                                parse_result,
                            ) {
                                self.collect_define_method_scoped(
                                    &owner,
                                    &call_node,
                                    parse_result,
                                    comments,
                                    true,
                                    1,
                                    &scope,
                                );
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    }
                } else {
                    false
                };
                if !(self.collect_static_eval_block(
                    "Object",
                    &call_node,
                    parse_result,
                    comments,
                    StaticEvalCollectionOptions {
                        in_singleton_class: false,
                        class_body_scope: &scope,
                        allow_implicit_receiver: false,
                    },
                ) || self.collect_static_singleton_class_definition_call(
                    "Object",
                    &call_node,
                    parse_result,
                    comments,
                ) || self.collect_static_class_define_method(
                    "Object",
                    &call_node,
                    parse_result,
                    comments,
                ) || self.collect_static_define_singleton_method(
                    "Object",
                    &call_node,
                    parse_result,
                    comments,
                    false,
                    false,
                ) || collected_static_send_definition
                    || self.collect_static_const_set(
                        "Object",
                        &call_node,
                        parse_result,
                        comments,
                        &scope,
                    ))
                {
                    self.collect_top_level_calls_with_scope(
                        "Object",
                        node,
                        parse_result,
                        false,
                        &scope,
                    );
                    if call_node.block().is_some() {
                        let mut scope = scope;
                        self.process_call_block_side_effects(
                            "Object",
                            &call_node,
                            parse_result,
                            &mut scope,
                        );
                    }
                }
            }
            Node::PreExecutionNode { .. } => {
                let pre_node = node
                    .as_pre_execution_node()
                    .expect("must be PreExecutionNode");
                if let Some(statements) = pre_node.statements() {
                    for child in statements.body().iter() {
                        self.collect_top_level_definitions_and_calls(
                            &child,
                            parse_result,
                            comments,
                            None,
                        );
                    }
                }
            }
            Node::PostExecutionNode { .. } => {
                let post_node = node
                    .as_post_execution_node()
                    .expect("must be PostExecutionNode");
                if let Some(statements) = post_node.statements() {
                    for child in statements.body().iter() {
                        self.collect_top_level_definitions_and_calls(
                            &child,
                            parse_result,
                            comments,
                            None,
                        );
                    }
                }
            }
            Node::AliasGlobalVariableNode { .. } => {
                let alias_node = node
                    .as_alias_global_variable_node()
                    .expect("must be AliasGlobalVariableNode");
                if let (Some(new_name), Some(old_name)) = (
                    Self::extract_alias_name(&alias_node.new_name()),
                    Self::extract_alias_name(&alias_node.old_name()),
                ) {
                    self.collect_global_variable_alias(&new_name, &old_name);
                }
            }
            Node::LocalVariableWriteNode { .. } => {
                let write_node = node
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type = self.infer_node_type(
                    "Object",
                    &write_node.value(),
                    parse_result,
                    &self.top_level_scope.clone(),
                );
                self.top_level_scope.set(&var_name, value_type);
            }
            _ => {
                let scope = self.top_level_scope.clone();
                self.collect_top_level_calls_with_scope(
                    "Object",
                    node,
                    parse_result,
                    false,
                    &scope,
                );
            }
        }
    }

    fn collect_top_level_calls(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        singleton_dispatch: bool,
    ) {
        self.collect_top_level_calls_with_scope(
            class_name,
            node,
            parse_result,
            singleton_dispatch,
            &Scope::default(),
        );
    }

    pub(in crate::inference) fn collect_top_level_calls_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        singleton_dispatch: bool,
        incoming_scope: &Scope,
    ) {
        if matches!(
            node,
            Node::GlobalVariableWriteNode { .. }
                | Node::GlobalVariableOrWriteNode { .. }
                | Node::GlobalVariableAndWriteNode { .. }
                | Node::GlobalVariableOperatorWriteNode { .. }
        ) {
            let scope = Scope::default();
            self.infer_node_type(class_name, node, parse_result, &scope);
            return;
        }
        if let Node::AliasGlobalVariableNode { .. } = node {
            let alias_node = node
                .as_alias_global_variable_node()
                .expect("must be AliasGlobalVariableNode");
            if let (Some(new_name), Some(old_name)) = (
                Self::extract_alias_name(&alias_node.new_name()),
                Self::extract_alias_name(&alias_node.old_name()),
            ) {
                self.collect_global_variable_alias(&new_name, &old_name);
            }
            return;
        }
        if let Node::BeginNode { .. } = node {
            let begin_node = node.as_begin_node().expect("must be BeginNode");
            if let Some(statements) = begin_node.statements() {
                for statement in statements.body().iter() {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        &statement,
                        parse_result,
                        singleton_dispatch,
                        incoming_scope,
                    );
                }
            }
            let mut rescue = begin_node.rescue_clause();
            while let Some(rescue_node) = rescue {
                if let Some(statements) = rescue_node.statements() {
                    for statement in statements.body().iter() {
                        self.collect_top_level_calls_with_scope(
                            class_name,
                            &statement,
                            parse_result,
                            singleton_dispatch,
                            incoming_scope,
                        );
                    }
                }
                rescue = rescue_node.subsequent();
            }
            if let Some(else_clause) = begin_node.else_clause()
                && let Some(statements) = else_clause.statements()
            {
                for statement in statements.body().iter() {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        &statement,
                        parse_result,
                        singleton_dispatch,
                        incoming_scope,
                    );
                }
            }
            if let Some(ensure_clause) = begin_node.ensure_clause()
                && let Some(statements) = ensure_clause.statements()
            {
                for statement in statements.body().iter() {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        &statement,
                        parse_result,
                        singleton_dispatch,
                        incoming_scope,
                    );
                }
            }
            return;
        }
        if let Node::CallNode { .. } = node {
            let call_node = node.as_call_node().expect("must be CallNode");
            let _trace_site = self.enter_trace_site(class_name, node, parse_result, incoming_scope);
            let method_name = String::from_utf8_lossy(call_node.name().as_slice());
            let scope = incoming_scope.clone();
            self.collect_block_surface(class_name, &call_node, parse_result);

            let direct_mixin_kind = match method_name.as_ref() {
                "include" => Some(MixinKind::Include),
                "extend" => Some(MixinKind::Extend),
                "prepend" => Some(MixinKind::Prepend),
                _ => None,
            };
            if let Some(kind) = direct_mixin_kind
                && self.collect_mixin(class_name, &call_node, parse_result, kind)
            {
                return;
            }
            if self.collect_static_mixin_dispatch(class_name, &call_node, parse_result, &scope) {
                return;
            }

            if call_node.receiver().is_none() {
                let CollectedCallArgs {
                    positional: arg_types,
                    keywords: kw_types,
                    keyword_rest_shape,
                    open_splat,
                } = self.collect_call_arg_types_scoped_with_rest_shape(
                    node,
                    parse_result,
                    class_name,
                    &scope,
                );
                let block = self.collect_call_site_block(
                    class_name,
                    method_name.as_ref(),
                    singleton_dispatch,
                    class_name,
                    &call_node,
                    parse_result,
                );
                self.record_inferred_call_site(
                    class_name,
                    CallSite {
                        method_name: method_name.into_owned().into(),
                        method_is_singleton: singleton_dispatch,
                        arg_types,
                        keyword_arg_types: kw_types
                            .into_iter()
                            .map(|(name, ty)| (name.into(), ty))
                            .collect(),
                        keyword_rest_shape,
                        block: block.map(Box::new),
                        caller_context: None,
                        open_splat,
                        self_call: true,
                    },
                );
            } else if let Some(receiver) = call_node.receiver() {
                if method_name == "new" {
                    let raw_target = self.resolve_constant_path(&receiver, parse_result);
                    let mut target_classes = Vec::new();
                    if raw_target != "Unknown" {
                        let target_class = if !raw_target.contains("::") {
                            match self.resolve_constant_type_in_scope(&raw_target, class_name) {
                                Type::Singleton(name) => name,
                                _ => Sym::new(raw_target),
                            }
                        } else {
                            Sym::new(raw_target)
                        };
                        if target_class != "Unknown" {
                            target_classes.push(target_class.to_string());
                        }
                    }
                    if target_classes.is_empty() {
                        let receiver_type =
                            self.infer_node_type(class_name, &receiver, parse_result, &scope);
                        target_classes = self.singleton_class_names(&receiver_type);
                    }
                    if !target_classes.is_empty() {
                        let (arg_types, kw_types) = self.collect_call_arg_types_with_kw(
                            node,
                            parse_result,
                            class_name,
                            &scope,
                        );
                        for target_class in target_classes {
                            let owner = self
                                .initialize_owner_class(&target_class)
                                .unwrap_or(target_class);
                            let block = self.collect_call_site_block(
                                &owner,
                                "initialize",
                                false,
                                class_name,
                                &call_node,
                                parse_result,
                            );
                            self.record_inferred_call_site(
                                &owner,
                                CallSite {
                                    method_name: "initialize".into(),
                                    method_is_singleton: false,
                                    arg_types: arg_types.clone(),
                                    keyword_arg_types: kw_types
                                        .iter()
                                        .map(|(name, ty)| (name.clone().into(), ty.clone()))
                                        .collect(),
                                    keyword_rest_shape: None,
                                    block: block.map(Box::new),
                                    caller_context: None,
                                    open_splat: None,
                                    self_call: false,
                                },
                            );
                        }
                    }
                }
                let receiver_type =
                    self.infer_node_type(class_name, &receiver, parse_result, &scope);
                if let Some(target_class) = self.type_to_class_name(&receiver_type) {
                    let CollectedCallArgs {
                        positional: arg_types,
                        keywords: kw_types,
                        open_splat,
                        ..
                    } = self.collect_call_args_with_kw_skip(
                        &call_node,
                        parse_result,
                        class_name,
                        &scope,
                        0,
                    );
                    let method_is_singleton =
                        Self::receiver_is_singleton_dispatch(&receiver, singleton_dispatch);
                    let block = self.collect_call_site_block(
                        &target_class,
                        method_name.as_ref(),
                        method_is_singleton,
                        class_name,
                        &call_node,
                        parse_result,
                    );
                    self.record_inferred_call_site(
                        &target_class,
                        CallSite {
                            method_name: method_name.into_owned().into(),
                            method_is_singleton,
                            arg_types,
                            keyword_arg_types: kw_types
                                .into_iter()
                                .map(|(name, ty)| (name.into(), ty))
                                .collect(),
                            keyword_rest_shape: None,
                            block: block.map(Box::new),
                            caller_context: None,
                            open_splat,
                            self_call: matches!(receiver, Node::SelfNode { .. }),
                        },
                    );
                }
                self.collect_top_level_calls(
                    class_name,
                    &receiver,
                    parse_result,
                    singleton_dispatch,
                );
            }
        }
    }
}
