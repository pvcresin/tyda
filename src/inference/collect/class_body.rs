//! Collecting definitions inside class and module bodies.

use crate::inference::*;

/// State that one statement of a class body leaves for the statements after it.
struct ClassBodyWalk {
    in_singleton_class: bool,
    singleton_depth: u8,
    in_conditional: bool,
    pending_sigs: Vec<String>,
    deferred_active_model_initializers: Vec<usize>,
    module_function_mode: bool,
    current_visibility: Option<Visibility>,
    class_body_scope: Scope,
}

#[derive(Default)]
struct InstanceVariableWriteCollector {
    names: HashSet<String>,
}

impl<'pr> ruby_prism::Visit<'pr> for InstanceVariableWriteCollector {
    fn visit_instance_variable_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableWriteNode<'pr>,
    ) {
        self.names
            .insert(String::from_utf8_lossy(node.name().as_slice()).to_string());
        ruby_prism::visit_instance_variable_write_node(self, node);
    }

    fn visit_instance_variable_operator_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableOperatorWriteNode<'pr>,
    ) {
        self.names
            .insert(String::from_utf8_lossy(node.name().as_slice()).to_string());
        ruby_prism::visit_instance_variable_operator_write_node(self, node);
    }

    fn visit_instance_variable_or_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableOrWriteNode<'pr>,
    ) {
        self.names
            .insert(String::from_utf8_lossy(node.name().as_slice()).to_string());
        ruby_prism::visit_instance_variable_or_write_node(self, node);
    }

    fn visit_instance_variable_and_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableAndWriteNode<'pr>,
    ) {
        self.names
            .insert(String::from_utf8_lossy(node.name().as_slice()).to_string());
        ruby_prism::visit_instance_variable_and_write_node(self, node);
    }
}

#[derive(Clone, Copy)]
struct YieldedBlockDefinitionContext {
    in_singleton_class: bool,
    current_visibility: Option<Visibility>,
    module_function_mode: bool,
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn collect_class_body(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) {
        self.collect_class_body_inner(
            class_name,
            body,
            parse_result,
            comments,
            ClassBodyCollectionOptions::new(false, Scope::default()),
        );
    }

    fn collect_class_body_conditional_branches(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        in_singleton_class: bool,
        branch_scope: &Scope,
    ) {
        for stmts in Self::class_body_branch_statement_nodes(node) {
            let body = stmts.as_node();
            self.collect_class_body_inner(
                class_name,
                &body,
                parse_result,
                comments,
                ClassBodyCollectionOptions::new(in_singleton_class, branch_scope.clone())
                    .in_conditional(),
            );
        }
    }

    fn collect_yielded_block_method_definitions(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        context: YieldedBlockDefinitionContext,
    ) {
        if call_node
            .receiver()
            .is_some_and(|receiver| !matches!(receiver, Node::SelfNode { .. }))
        {
            return;
        }
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let Some((owner, method_is_singleton)) = self
            .registry
            .resolve_method_call_owners(class_name, &method_name, true)
            .into_iter()
            .next()
        else {
            return;
        };
        let Some(method) =
            self.registry
                .lookup_method_def(&owner, &method_name, method_is_singleton)
        else {
            return;
        };
        if method.origin.is_rbs_file_source() || method.origin.is_synthetic_dsl() {
            return;
        }
        if !self
            .registry
            .lookup_method_block_meta(&owner, &method_name, method_is_singleton)
            .is_some_and(|meta| meta.yields)
        {
            return;
        }
        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return;
        };
        let Some(body) = block.body() else {
            return;
        };

        self.collect_method_definitions_from_yielded_block(
            class_name,
            &body,
            parse_result,
            comments,
            context,
        );
    }

    fn collect_method_definitions_from_yielded_block(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        context: YieldedBlockDefinitionContext,
    ) {
        match node {
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                for child in statements.body().iter() {
                    self.collect_method_definitions_from_yielded_block(
                        class_name,
                        &child,
                        parse_result,
                        comments,
                        context,
                    );
                }
            }
            Node::DefNode { .. } => {
                let def_node = node.as_def_node().expect("must be DefNode");
                let (method_owner, cvar_owner) = self.const_receiver_method_owner(
                    class_name,
                    &def_node,
                    parse_result,
                    context.in_singleton_class,
                );
                self.collect_method_def_with_singleton(
                    &method_owner,
                    node,
                    parse_result,
                    comments,
                    MethodCollectionOptions {
                        sig_sources: None,
                        annotation_anchor_offset: None,
                        force_singleton: context.in_singleton_class
                            || def_node.receiver().is_some(),
                        singleton_class_constants: context.in_singleton_class,
                        cvar_owner,
                    },
                );
                let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
                let mirror_as_module_function = !context.in_singleton_class
                    && context.module_function_mode
                    && self.current_scope_is_module(&method_owner);
                if mirror_as_module_function {
                    self.mirror_instance_method_as_singleton(&method_owner, &method_name);
                }
                // A bare `private` section leaves `def self.x` public.
                if !mirror_as_module_function
                    && def_node.receiver().is_none()
                    && let Some(visibility) = context.current_visibility
                {
                    self.registry.set_method_visibility(
                        &method_owner,
                        &method_name,
                        context.in_singleton_class,
                        Some(visibility),
                    );
                }
            }
            Node::IfNode { .. }
            | Node::UnlessNode { .. }
            | Node::BeginNode { .. }
            | Node::CaseNode { .. }
            | Node::CaseMatchNode { .. } => {
                for statements in Self::class_body_branch_statement_nodes(node) {
                    let branch = statements.as_node();
                    self.collect_method_definitions_from_yielded_block(
                        class_name,
                        &branch,
                        parse_result,
                        comments,
                        context,
                    );
                }
            }
            Node::SingletonClassNode { .. } => {
                let singleton_class = node
                    .as_singleton_class_node()
                    .expect("must be SingletonClassNode");
                if let Some(body) = singleton_class.body() {
                    self.collect_method_definitions_from_yielded_block(
                        class_name,
                        &body,
                        parse_result,
                        comments,
                        YieldedBlockDefinitionContext {
                            in_singleton_class: true,
                            ..context
                        },
                    );
                }
            }
            Node::CallNode { .. } => {
                let call_node = node.as_call_node().expect("must be CallNode");
                self.collect_yielded_block_method_definitions(
                    class_name,
                    &call_node,
                    parse_result,
                    comments,
                    context,
                );
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn class_body_branch_statement_nodes<'b>(
        node: &Node<'b>,
    ) -> Vec<ruby_prism::StatementsNode<'b>> {
        let mut statements = Vec::new();
        Self::push_class_body_branch_statement_nodes(node, &mut statements);
        statements
    }

    fn collect_class_instance_ivar_writes(
        statements: &ruby_prism::StatementsNode<'_>,
    ) -> HashMap<String, HashSet<String>> {
        let mut writes_by_method = HashMap::new();
        Self::collect_class_instance_ivar_writes_in_statements(statements, &mut writes_by_method);
        writes_by_method
    }

    fn collect_class_instance_ivar_writes_in_statements(
        statements: &ruby_prism::StatementsNode<'_>,
        writes_by_method: &mut HashMap<String, HashSet<String>>,
    ) {
        for node in statements.body().iter() {
            let def_node = match &node {
                Node::DefNode { .. } => node.as_def_node(),
                Node::CallNode { .. } => node
                    .as_call_node()
                    .and_then(|call| Self::wrapped_method_def_argument(&call))
                    .and_then(|def| def.as_def_node()),
                _ => None,
            };
            if let Some(def_node) = def_node {
                if def_node.receiver().is_none()
                    && let Some(body) = def_node.body()
                {
                    let method_name =
                        String::from_utf8_lossy(def_node.name().as_slice()).to_string();
                    let mut collector = InstanceVariableWriteCollector::default();
                    ruby_prism::Visit::visit(&mut collector, &body);
                    writes_by_method
                        .entry(method_name)
                        .or_default()
                        .extend(collector.names);
                }
                continue;
            }

            for branch in Self::class_body_branch_statement_nodes(&node) {
                Self::collect_class_instance_ivar_writes_in_statements(&branch, writes_by_method);
            }
        }
    }

    fn push_class_body_branch_statement_nodes<'b>(
        node: &Node<'b>,
        statements: &mut Vec<ruby_prism::StatementsNode<'b>>,
    ) {
        if let Some(if_node) = node.as_if_node() {
            if let Some(stmts) = if_node.statements() {
                statements.push(stmts);
            }
            if let Some(subsequent) = if_node.subsequent() {
                Self::push_class_body_branch_statement_nodes(&subsequent, statements);
            }
        } else if let Some(unless_node) = node.as_unless_node() {
            if let Some(stmts) = unless_node.statements() {
                statements.push(stmts);
            }
            if let Some(else_clause) = unless_node.else_clause()
                && let Some(stmts) = else_clause.statements()
            {
                statements.push(stmts);
            }
        } else if let Some(else_node) = node.as_else_node() {
            if let Some(stmts) = else_node.statements() {
                statements.push(stmts);
            }
        } else if let Some(begin_node) = node.as_begin_node() {
            if let Some(stmts) = begin_node.statements() {
                statements.push(stmts);
            }
            if let Some(rescue_clause) = begin_node.rescue_clause() {
                Self::push_class_body_rescue_statements(&rescue_clause, statements);
            }
            if let Some(else_clause) = begin_node.else_clause()
                && let Some(stmts) = else_clause.statements()
            {
                statements.push(stmts);
            }
            if let Some(ensure_clause) = begin_node.ensure_clause()
                && let Some(stmts) = ensure_clause.statements()
            {
                statements.push(stmts);
            }
        } else if let Some(case_node) = node.as_case_node() {
            for condition in case_node.conditions().iter() {
                if let Some(when_node) = condition.as_when_node()
                    && let Some(stmts) = when_node.statements()
                {
                    statements.push(stmts);
                }
            }
            if let Some(else_clause) = case_node.else_clause()
                && let Some(stmts) = else_clause.statements()
            {
                statements.push(stmts);
            }
        } else if let Some(case_node) = node.as_case_match_node() {
            for condition in case_node.conditions().iter() {
                if let Some(in_node) = condition.as_in_node()
                    && let Some(stmts) = in_node.statements()
                {
                    statements.push(stmts);
                }
            }
            if let Some(else_clause) = case_node.else_clause()
                && let Some(stmts) = else_clause.statements()
            {
                statements.push(stmts);
            }
        }
    }

    fn push_class_body_rescue_statements<'b>(
        rescue_node: &ruby_prism::RescueNode<'b>,
        statements: &mut Vec<ruby_prism::StatementsNode<'b>>,
    ) {
        if let Some(stmts) = rescue_node.statements() {
            statements.push(stmts);
        }
        if let Some(subsequent) = rescue_node.subsequent() {
            Self::push_class_body_rescue_statements(&subsequent, statements);
        }
    }

    pub(in crate::inference) fn collect_class_body_inner(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        options: ClassBodyCollectionOptions,
    ) {
        self.registry.mark_user_defined(class_name);
        if options.singleton_depth <= 1 {
            self.summarize_class_body_defs(class_name, body, options.in_singleton_class);
        }
        let class_ivar_writes = body
            .as_statements_node()
            .map(|statements| Self::collect_class_instance_ivar_writes(&statements))
            .unwrap_or_default();
        let class_writes = self
            .class_instance_ivar_writes
            .entry(class_name.to_string())
            .or_default();
        for (method_name, writes) in class_ivar_writes {
            class_writes.entry(method_name).or_default().extend(writes);
        }
        if let Node::StatementsNode { .. } = body {
            let statements = body.as_statements_node().expect("must be StatementsNode");
            let mut walk = ClassBodyWalk {
                in_singleton_class: options.in_singleton_class,
                singleton_depth: options.singleton_depth,
                in_conditional: options.conditional,
                pending_sigs: Vec::new(),
                deferred_active_model_initializers: Vec::new(),
                module_function_mode: false,
                current_visibility: None,
                class_body_scope: options.class_body_scope,
            };
            for (node_idx, node) in statements.body().iter().enumerate() {
                match &node {
                    Node::DefNode { .. } => self.collect_class_body_def(
                        class_name,
                        &node,
                        node_idx,
                        parse_result,
                        comments,
                        &mut walk,
                    ),
                    Node::ClassNode { .. } => self.collect_class_body_class(
                        class_name,
                        &node,
                        parse_result,
                        comments,
                        &mut walk,
                    ),
                    Node::ModuleNode { .. } => self.collect_class_body_module(
                        class_name,
                        &node,
                        parse_result,
                        comments,
                        &mut walk,
                    ),
                    Node::SingletonClassNode { .. } => self.collect_class_body_singleton_class(
                        class_name,
                        &node,
                        parse_result,
                        comments,
                        &mut walk,
                    ),
                    Node::CallNode { .. } => self.collect_class_body_call_node(
                        class_name,
                        &node,
                        node_idx,
                        parse_result,
                        comments,
                        &mut walk,
                    ),
                    Node::AliasGlobalVariableNode { .. } => {
                        walk.pending_sigs.clear();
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
                    Node::AliasMethodNode { .. } => self.collect_class_body_alias_method(
                        class_name,
                        &node,
                        parse_result,
                        &mut walk,
                    ),
                    Node::UndefNode { .. } => {
                        walk.pending_sigs.clear();
                        // `undef foo if cond` inside a conditional may leave the method intact, so don't remove it.
                        // Only an unconditional `undef foo` reliably removes it at runtime, so we drop it in that case.
                        if !walk.in_conditional {
                            let undef_node = node.as_undef_node().expect("must be UndefNode");
                            for name_node in undef_node.names().iter() {
                                if let Some(name) = Self::extract_alias_name(&name_node) {
                                    self.registry.undef_method_variant(
                                        class_name,
                                        &name,
                                        walk.in_singleton_class,
                                    );
                                }
                            }
                        }
                    }
                    Node::ShareableConstantNode { .. } => {
                        walk.pending_sigs.clear();
                        let shareable = node
                            .as_shareable_constant_node()
                            .expect("must be ShareableConstantNode");
                        let _ = self.infer_node_type(
                            class_name,
                            &shareable.write(),
                            parse_result,
                            &walk.class_body_scope,
                        );
                    }
                    Node::ConstantWriteNode { .. } => self.collect_class_body_constant_write(
                        class_name,
                        &node,
                        parse_result,
                        comments,
                        &mut walk,
                    ),
                    Node::ConstantOrWriteNode { .. }
                        if self.collect_struct_or_write_constant(
                            class_name,
                            &node,
                            parse_result,
                            comments,
                        ) =>
                    {
                        walk.pending_sigs.clear();
                    }
                    Node::ConstantOrWriteNode { .. }
                    | Node::ConstantAndWriteNode { .. }
                    | Node::ConstantOperatorWriteNode { .. }
                    | Node::ConstantPathWriteNode { .. }
                    | Node::ConstantPathOrWriteNode { .. }
                    | Node::ConstantPathAndWriteNode { .. }
                    | Node::ConstantPathOperatorWriteNode { .. } => {
                        walk.pending_sigs.clear();
                        let _ = self.infer_node_type(
                            class_name,
                            &node,
                            parse_result,
                            &walk.class_body_scope,
                        );
                    }
                    Node::MultiWriteNode { .. } => {
                        walk.pending_sigs.clear();
                        let unresolved_before = self.unresolved_constant_reads;
                        let scope_before = walk.class_body_scope.clone();
                        let _ = self.process_multi_write(
                            class_name,
                            &node,
                            parse_result,
                            &mut walk.class_body_scope,
                        );
                        if !walk.in_singleton_class && self.nesting_owner(class_name) == class_name
                        {
                            self.note_pending_constant_write(
                                &node,
                                unresolved_before,
                                &scope_before,
                            );
                        }
                    }
                    Node::InstanceVariableWriteNode { .. }
                    | Node::InstanceVariableOrWriteNode { .. }
                    | Node::InstanceVariableAndWriteNode { .. }
                    | Node::InstanceVariableOperatorWriteNode { .. } => {
                        walk.pending_sigs.clear();
                        if !walk.in_singleton_class {
                            self.collect_class_body_singleton_ivar_write(
                                class_name,
                                &node,
                                parse_result,
                                &walk.class_body_scope,
                            );
                        }
                    }
                    Node::ClassVariableWriteNode { .. }
                    | Node::ClassVariableOrWriteNode { .. }
                    | Node::ClassVariableAndWriteNode { .. }
                    | Node::ClassVariableOperatorWriteNode { .. } => {
                        walk.pending_sigs.clear();
                        self.infer_node_type(
                            class_name,
                            &node,
                            parse_result,
                            &walk.class_body_scope,
                        );
                    }
                    Node::LocalVariableWriteNode { .. } => self
                        .collect_class_body_local_variable_write(
                            class_name,
                            &node,
                            parse_result,
                            &mut walk,
                        ),
                    Node::IfNode { .. }
                    | Node::UnlessNode { .. }
                    | Node::BeginNode { .. }
                    | Node::CaseNode { .. }
                    | Node::CaseMatchNode { .. } => {
                        self.collect_class_body_conditional_branches(
                            class_name,
                            &node,
                            parse_result,
                            comments,
                            walk.in_singleton_class,
                            &walk.class_body_scope,
                        );
                    }
                    _ => {
                        walk.pending_sigs.clear();
                        self.collect_top_level_calls_with_scope(
                            class_name,
                            &node,
                            parse_result,
                            true,
                            &walk.class_body_scope,
                        );
                    }
                }
            }
            let body_nodes: Vec<_> = statements.body().iter().collect();
            for init_idx in walk.deferred_active_model_initializers {
                if let Some(init_node) = body_nodes.get(init_idx) {
                    self.refine_active_model_initializer_attributes(
                        class_name,
                        init_node,
                        parse_result,
                    );
                }
            }
            self.refresh_class_body_method_defaults(
                class_name,
                &statements,
                parse_result,
                walk.in_singleton_class,
                &[],
                false,
            );
            self.registry.qualify_late_nested_ivar_types(class_name);
        }
    }

    /// A method definition in a class body, with its pending signature and visibility.
    fn collect_class_body_def(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        node_idx: usize,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        walk: &mut ClassBodyWalk,
    ) {
        if walk.singleton_depth > 1 {
            walk.pending_sigs.clear();
            return;
        }
        let sigs = if walk.pending_sigs.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut walk.pending_sigs))
        };
        let def_node = node.as_def_node().expect("must be DefNode");
        if def_node
            .receiver()
            .is_some_and(|receiver| receiver.as_local_variable_read_node().is_some())
        {
            self.register_local_singleton_method(
                class_name,
                &def_node,
                parse_result,
                &mut walk.class_body_scope,
            );
            walk.pending_sigs.clear();
            return;
        }
        let (method_owner, cvar_owner) = self.const_receiver_method_owner(
            class_name,
            &def_node,
            parse_result,
            walk.in_singleton_class,
        );
        self.collect_method_def_with_singleton(
            &method_owner,
            node,
            parse_result,
            comments,
            MethodCollectionOptions {
                sig_sources: sigs,
                annotation_anchor_offset: None,
                force_singleton: walk.in_singleton_class || def_node.receiver().is_some(),
                singleton_class_constants: walk.in_singleton_class,
                cvar_owner,
            },
        );
        self.collect_nested_method_defs(
            class_name,
            &def_node,
            parse_result,
            comments,
            walk.in_singleton_class,
        );
        let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
        let mirror_as_module_function = !walk.in_singleton_class
            && walk.module_function_mode
            && self.current_scope_is_module(&method_owner);
        if mirror_as_module_function {
            self.mirror_instance_method_as_singleton(&method_owner, &method_name);
        }
        if !walk.in_singleton_class && def_node.receiver().is_none() {
            self.record_source_predicate_effect(
                &method_owner,
                &def_node,
                parse_result,
                walk.in_conditional,
            );
        }
        if !mirror_as_module_function
            && def_node.receiver().is_none()
            && let Some(visibility) = walk.current_visibility
        {
            self.registry.set_method_visibility(
                &method_owner,
                &method_name,
                walk.in_singleton_class,
                Some(visibility),
            );
        }
        if !walk.in_singleton_class
            && method_name == "initialize"
            && self.is_active_model_serializers_model_class(class_name)
        {
            walk.deferred_active_model_initializers.push(node_idx);
        }
    }

    /// A nested class in a class body.
    fn collect_class_body_class(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        walk: &mut ClassBodyWalk,
    ) {
        walk.pending_sigs.clear();
        let class_node = node.as_class_node().expect("must be ClassNode");
        let full_name = self.resolve_nested_definition_name(
            class_name,
            &class_node.constant_path(),
            parse_result,
        );
        self.record_definition(&full_name);
        let nested_loc =
            offset_to_location(parse_result.source(), class_node.location().start_offset());
        self.record_source_class_definition(&full_name, nested_loc);
        if let Some(ref fp) = self.file_path {
            self.registry.set_file_path(&full_name, fp);
        }
        self.push_class_or_module_definition_hover(&class_node.constant_path(), &full_name);
        if let Some(superclass) = class_node.superclass() {
            if Self::is_struct_new_call(&superclass, parse_result) {
                let call = superclass.as_call_node().expect("must be CallNode");
                self.collect_struct_new_members(&full_name, &call, parse_result, comments, true);
            } else if self.supports_data_define()
                && Self::is_data_define_call(&superclass, parse_result)
            {
                let call = superclass.as_call_node().expect("must be CallNode");
                self.collect_struct_new_members(&full_name, &call, parse_result, comments, false);
            } else {
                let superclass_name = self.resolve_constant_path(&superclass, parse_result);
                if superclass_name != "Unknown" {
                    let superclass_is_absolute = superclass_name.starts_with("::");
                    let superclass_name = self
                        .follow_namespace_alias(&superclass_name, class_name)
                        .unwrap_or(superclass_name);
                    self.set_source_superclass(
                        &full_name,
                        &superclass_name,
                        superclass_is_absolute,
                    );
                    self.push_class_or_module_definition_hover(&superclass, &superclass_name);
                } else {
                    self.registry.mark_superclass_unknown(&full_name);
                }
            }
        }
        let inherits_active_job = self.register_rails_framework_methods(&full_name, nested_loc);
        self.dsl_plugin_register_on_class(&full_name, nested_loc);
        self.extract_sorbet_class_modifiers(&full_name, node, parse_result, comments);
        self.extract_class_type_params(&full_name, node, parse_result, comments);
        if let Some(body) = class_node.body() {
            let enclosing = self.nesting_owner(class_name).to_string();
            self.with_definition_nesting(&enclosing, &full_name, |engine| {
                engine.with_cleared_cref(|engine| {
                    engine.collect_class_body(&full_name, &body, parse_result, comments);
                });
            });
        }
        self.register_active_job_helpers(&full_name, nested_loc, inherits_active_job);
    }

    /// A nested module in a class body.
    fn collect_class_body_module(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        walk: &mut ClassBodyWalk,
    ) {
        walk.pending_sigs.clear();
        let module_node = node.as_module_node().expect("must be ModuleNode");
        let full_name = self.resolve_nested_definition_name(
            class_name,
            &module_node.constant_path(),
            parse_result,
        );
        self.record_definition(&full_name);
        let nested_loc =
            offset_to_location(parse_result.source(), module_node.location().start_offset());
        self.record_source_class_definition(&full_name, nested_loc);
        if let Some(ref fp) = self.file_path {
            self.registry.set_file_path(&full_name, fp);
        }
        self.registry.set_is_module(&full_name, true);
        self.push_class_or_module_definition_hover(&module_node.constant_path(), &full_name);
        self.extract_sorbet_class_modifiers(&full_name, node, parse_result, comments);
        self.extract_class_type_params(&full_name, node, parse_result, comments);
        if let Some(body) = module_node.body() {
            let enclosing = self.nesting_owner(class_name).to_string();
            self.with_definition_nesting(&enclosing, &full_name, |engine| {
                engine.with_cleared_cref(|engine| {
                    engine.collect_class_body(&full_name, &body, parse_result, comments);
                });
            });
        }
    }

    /// A `class << self` block in a class body.
    fn collect_class_body_singleton_class(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        walk: &mut ClassBodyWalk,
    ) {
        walk.pending_sigs.clear();
        let sc_node = node
            .as_singleton_class_node()
            .expect("must be SingletonClassNode");
        self.extract_class_type_params(class_name, node, parse_result, comments);
        let expr = sc_node.expression();
        let owner = match expr {
            Node::SelfNode { .. } => Some(class_name.to_string()),
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                let raw = self.resolve_constant_path(&expr, parse_result);
                match self.resolve_constant_type_in_scope(&raw, class_name) {
                    Type::Singleton(owner) => Some(owner.to_string()),
                    _ => {
                        let owner = raw.trim_scope_prefix();
                        self.ensure_class_available(owner);
                        Self::is_real_class_data(&self.registry, owner).then(|| owner.to_string())
                    }
                }
            }
            _ => None,
        };
        if let Some(owner) = owner
            && let Some(body) = sc_node.body()
        {
            let next_depth = walk.singleton_depth + 1;
            self.collect_class_body_inner(
                &owner,
                &body,
                parse_result,
                comments,
                ClassBodyCollectionOptions::new(true, Scope::default())
                    .with_singleton_depth(next_depth),
            );
        }
    }

    /// An `alias` in a class body.
    fn collect_class_body_alias_method(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        walk: &mut ClassBodyWalk,
    ) {
        walk.pending_sigs.clear();
        let alias_node = node
            .as_alias_method_node()
            .expect("must be AliasMethodNode");
        let new_name_node = alias_node.new_name();
        let old_name_node = alias_node.old_name();
        let new_name = Self::extract_alias_name(&new_name_node);
        let old_name = Self::extract_alias_name(&old_name_node);
        if let (Some(new), Some(old)) = (new_name, old_name) {
            let loc =
                offset_to_location(parse_result.source(), alias_node.location().start_offset());
            self.collect_static_alias_definition(
                class_name,
                new,
                old,
                walk.in_singleton_class,
                loc,
            );
        }
    }

    /// A constant assignment in a class body, including Struct and Data definitions.
    fn collect_class_body_constant_write(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        walk: &mut ClassBodyWalk,
    ) {
        walk.pending_sigs.clear();
        let write_node = node
            .as_constant_write_node()
            .expect("must be ConstantWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let const_owner = self.nesting_owner(class_name).to_string();
        let const_loc =
            offset_to_location(parse_result.source(), write_node.location().start_offset());
        self.push_source_definition_snapshot(
            write_node.location().start_offset(),
            write_node.location().start_offset() + write_node.name().as_slice().len(),
            const_loc,
        );

        if self.collect_struct_class_constant(
            class_name,
            &const_name,
            &write_node.value(),
            const_loc,
            parse_result,
            comments,
        ) {
        } else if self.is_type_member_call(&write_node.value(), parse_result) {
            self.registry
                .add_class_type_param(class_name, const_name.clone());
            let (modifiers, upper_bound) = Self::type_member_decl(&write_node.value());
            if modifiers != rbs_sys::TypeParamModifiers::default() {
                self.registry
                    .set_class_type_param_modifiers(class_name, &const_name, modifiers);
            }
            if let Some(bound) = upper_bound {
                self.registry
                    .add_class_type_param_bound(class_name, &const_name, bound);
            }
            self.insert_class_body_constant(class_name, &const_name, Type::Untyped);
        } else if self.collect_dynamic_namespace_constant(
            &const_owner,
            &const_name,
            &write_node.value(),
            parse_result,
            comments,
            walk.class_body_scope.clone(),
        ) {
        } else if let Some(alias_type) =
            self.try_extract_type_alias(&write_node.value(), parse_result)
        {
            let const_owner = self.nesting_owner(class_name).to_string();
            self.insert_class_body_constant(&const_owner, &const_name, alias_type);
        } else {
            let unresolved_before = self.unresolved_constant_reads;
            let value_type = self.infer_node_type(
                class_name,
                &write_node.value(),
                parse_result,
                &walk.class_body_scope,
            );
            if !walk.in_singleton_class && self.nesting_owner(class_name) == class_name {
                self.note_pending_constant_write(node, unresolved_before, &walk.class_body_scope);
            }
            let value_type = self.forward_namespace_alias_type(
                &const_name,
                &write_node.value(),
                parse_result,
                value_type,
            );
            if walk.in_singleton_class {
                self.singleton_constants.insert(
                    (class_name.to_string(), const_name.clone()),
                    value_type.clone(),
                );
            } else {
                let const_owner = self.nesting_owner(class_name).to_string();
                self.insert_class_body_constant(&const_owner, &const_name, value_type.clone());
                self.cache_constant_name_sequence(
                    &const_owner,
                    &const_name,
                    &write_node.value(),
                    parse_result,
                );
                let alias = self.constant_write_alias(
                    class_name,
                    &write_node.value(),
                    &value_type,
                    parse_result,
                );
                self.registry.set_constant_entry(
                    &const_owner,
                    &const_name,
                    value_type.clone(),
                    Some(const_loc),
                    self.file_path.as_deref(),
                    alias,
                );
            }
            self.push_hover_snapshot(HoverSnapshot {
                start: write_node.location().start_offset(),
                end: write_node.location().start_offset() + write_node.name().as_slice().len(),
                name: const_name,
                target: HoverTarget::Value(value_type),
                class_context: class_name.to_string(),
                method_context: None,
                method_context_singleton_dispatch: None,
            });
        }
    }

    /// A local variable assignment in a class body.
    fn collect_class_body_local_variable_write(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        walk: &mut ClassBodyWalk,
    ) {
        walk.pending_sigs.clear();
        let write_node = node
            .as_local_variable_write_node()
            .expect("must be LocalVariableWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type =
            self.infer_node_type(class_name, node, parse_result, &walk.class_body_scope);
        let loc = offset_to_location(parse_result.source(), write_node.location().start_offset());
        if let Some((target, ty)) = self.resolve_alias_assignment_source(
            class_name,
            &write_node.value(),
            parse_result,
            &walk.class_body_scope,
        ) {
            walk.class_body_scope
                .set_alias_with_definition(&var_name, target, ty, loc);
        } else {
            walk.class_body_scope
                .set_with_definition(&var_name, value_type.clone(), loc);
        }
        self.push_hover_snapshot(HoverSnapshot {
            start: write_node.location().start_offset(),
            end: write_node.location().start_offset() + write_node.name().as_slice().len(),
            name: var_name,
            target: HoverTarget::Value(value_type),
            class_context: class_name.to_string(),
            method_context: None,
            method_context_singleton_dispatch: None,
        });
        self.push_source_definition_snapshot(
            write_node.location().start_offset(),
            write_node.location().start_offset() + write_node.name().as_slice().len(),
            loc,
        );
    }

    /// A call statement in a class body: DSL calls, visibility changes, mixins, and
    /// metaprogramming that define methods.
    #[allow(clippy::too_many_arguments)]
    fn collect_class_body_call_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        node_idx: usize,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        walk: &mut ClassBodyWalk,
    ) {
        let call_node = node.as_call_node().expect("must be CallNode");
        if self.collect_refinement_call(class_name, &call_node, parse_result) {
            walk.pending_sigs.clear();
            return;
        }
        if let Some((_, _, block)) = Self::dynamic_namespace_call_info(node, parse_result)
            && let Some(block) = block
            && let Some(body) = block.body()
        {
            walk.pending_sigs.clear();
            let nesting = self.nesting_owner(class_name).to_string();
            let prev_cref = self.current_cref.replace(nesting);
            self.collect_class_body_inner(
                class_name,
                &body,
                parse_result,
                comments,
                ClassBodyCollectionOptions::new(
                    walk.in_singleton_class,
                    walk.class_body_scope.clone(),
                )
                .with_singleton_depth(walk.singleton_depth),
            );
            self.current_cref = prev_cref;
            return;
        }
        if let Some(wrapped_def) = Self::wrapped_method_def_argument(&call_node) {
            let wrapper_method_name = String::from_utf8_lossy(call_node.name().as_slice());
            let sigs = if walk.pending_sigs.is_empty() {
                None
            } else {
                Some(std::mem::take(&mut walk.pending_sigs))
            };
            self.collect_method_def_with_singleton(
                class_name,
                &wrapped_def,
                parse_result,
                comments,
                MethodCollectionOptions {
                    sig_sources: sigs,
                    annotation_anchor_offset: Some(call_node.location().start_offset()),
                    force_singleton: walk.in_singleton_class,
                    singleton_class_constants: walk.in_singleton_class,
                    cvar_owner: None,
                },
            );
            let def_node = wrapped_def.as_def_node().expect("must be DefNode");
            let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
            let module_function_wrapper = wrapper_method_name == "module_function";
            let mirror_as_module_function = !walk.in_singleton_class
                && (walk.module_function_mode || module_function_wrapper)
                && self.current_scope_is_module(class_name);
            if mirror_as_module_function {
                self.mirror_instance_method_as_singleton(class_name, &method_name);
            }
            if !mirror_as_module_function {
                let wrapper_visibility = match wrapper_method_name.as_ref() {
                    "private" | "private_class_method" => Some(Some(Visibility::Private)),
                    "protected" => Some(Some(Visibility::Protected)),
                    "public" | "public_class_method" => Some(None),
                    _ => None,
                };
                if let Some(visibility) = wrapper_visibility {
                    let is_singleton = walk.in_singleton_class || def_node.receiver().is_some();
                    self.registry.set_method_visibility(
                        class_name,
                        &method_name,
                        is_singleton,
                        visibility,
                    );
                } else if let Some(visibility) = walk.current_visibility {
                    let is_singleton = walk.in_singleton_class || def_node.receiver().is_some();
                    self.registry.set_method_visibility(
                        class_name,
                        &method_name,
                        is_singleton,
                        Some(visibility),
                    );
                }
            }
            if !walk.in_singleton_class
                && method_name == "initialize"
                && self.is_active_model_serializers_model_class(class_name)
            {
                walk.deferred_active_model_initializers.push(node_idx);
            }
            return;
        }
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if self.collect_wrapped_class_body_call(
            class_name,
            method_name.as_ref(),
            &call_node,
            parse_result,
            comments,
            walk.in_singleton_class,
        ) {
            walk.pending_sigs.clear();
            return;
        }
        if let Some(sent_method_name) = self.static_send_target_method_name(
            class_name,
            &call_node,
            parse_result,
            &walk.class_body_scope,
        ) {
            match sent_method_name.as_str() {
                "alias_method" => {
                    walk.pending_sigs.clear();
                    if let Some(target) = self.class_body_send_definition_target(
                        class_name,
                        &call_node,
                        parse_result,
                        walk.in_singleton_class,
                    ) {
                        self.collect_alias_method_scoped(
                            &target.owner,
                            &call_node,
                            parse_result,
                            target.in_singleton_class,
                            1,
                            &walk.class_body_scope,
                        );
                        return;
                    }
                }
                "define_method" => {
                    walk.pending_sigs.clear();
                    if let Some(target) = self.class_body_send_definition_target(
                        class_name,
                        &call_node,
                        parse_result,
                        walk.in_singleton_class,
                    ) {
                        self.collect_define_method_scoped(
                            &target.owner,
                            &call_node,
                            parse_result,
                            comments,
                            target.in_singleton_class,
                            1,
                            &walk.class_body_scope,
                        );
                        return;
                    }
                }
                "define_singleton_method" => {
                    walk.pending_sigs.clear();
                    let receiver_is_current_scope = call_node
                        .receiver()
                        .as_ref()
                        .is_none_or(|node| matches!(node, Node::SelfNode { .. }));
                    if !(walk.in_singleton_class && receiver_is_current_scope)
                        && let Some(owner) = self.resolve_static_definition_receiver_owner(
                            class_name,
                            call_node.receiver().as_ref(),
                            parse_result,
                        )
                    {
                        self.collect_define_method_scoped(
                            &owner,
                            &call_node,
                            parse_result,
                            comments,
                            true,
                            1,
                            &walk.class_body_scope,
                        );
                        return;
                    }
                }
                "module_function"
                    if !walk.in_singleton_class && self.current_scope_is_module(class_name) =>
                {
                    walk.pending_sigs.clear();
                    let arg_count = call_node
                        .arguments()
                        .map(|args| args.arguments().iter().skip(1).count())
                        .unwrap_or(0);
                    if arg_count == 0 {
                        walk.module_function_mode = true;
                    } else {
                        self.collect_module_function_scoped(
                            class_name,
                            &call_node,
                            parse_result,
                            1,
                            &walk.class_body_scope,
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
        match method_name.as_ref() {
            "sig" if call_node.block().is_some() => {
                if let Some(sig_source) = extract_sig_source(node) {
                    walk.pending_sigs.push(sig_source);
                }
            }
            "attr_reader" | "attr_accessor" => {
                walk.pending_sigs.clear();
                if let Some(target) = self.class_body_definition_target(
                    class_name,
                    &call_node,
                    parse_result,
                    walk.in_singleton_class,
                ) {
                    self.collect_attr_methods(
                        &target.owner,
                        &call_node,
                        true,
                        method_name == "attr_accessor",
                        parse_result,
                        comments,
                        target.in_singleton_class,
                    );
                    if walk.current_visibility.is_some() {
                        self.apply_attr_visibility(
                            &target.owner,
                            &call_node,
                            true,
                            method_name == "attr_accessor",
                            target.in_singleton_class,
                            walk.current_visibility,
                        );
                    }
                } else {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "attr_writer" => {
                walk.pending_sigs.clear();
                if let Some(target) = self.class_body_definition_target(
                    class_name,
                    &call_node,
                    parse_result,
                    walk.in_singleton_class,
                ) {
                    self.collect_attr_methods(
                        &target.owner,
                        &call_node,
                        false,
                        true,
                        parse_result,
                        comments,
                        target.in_singleton_class,
                    );
                    if walk.current_visibility.is_some() {
                        self.apply_attr_visibility(
                            &target.owner,
                            &call_node,
                            false,
                            true,
                            target.in_singleton_class,
                            walk.current_visibility,
                        );
                    }
                } else {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "attr" => {
                walk.pending_sigs.clear();
                if let Some(target) = self.class_body_definition_target(
                    class_name,
                    &call_node,
                    parse_result,
                    walk.in_singleton_class,
                ) {
                    let generate_writer = Self::attr_generates_writer(&call_node);
                    self.collect_attr_methods(
                        &target.owner,
                        &call_node,
                        true,
                        generate_writer,
                        parse_result,
                        comments,
                        target.in_singleton_class,
                    );
                    if walk.current_visibility.is_some() {
                        self.apply_attr_visibility(
                            &target.owner,
                            &call_node,
                            true,
                            generate_writer,
                            target.in_singleton_class,
                            walk.current_visibility,
                        );
                    }
                } else {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "include" if walk.singleton_depth > 1 => walk.pending_sigs.clear(),
            "include" => {
                walk.pending_sigs.clear();
                let kind = if walk.in_singleton_class {
                    MixinKind::Extend
                } else {
                    MixinKind::Include
                };
                if !self.collect_mixin_scoped(
                    class_name,
                    &call_node,
                    parse_result,
                    kind,
                    0,
                    &walk.class_body_scope,
                ) {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "prepend" if walk.singleton_depth > 1 => walk.pending_sigs.clear(),
            "prepend" => {
                walk.pending_sigs.clear();
                let kind = if walk.in_singleton_class {
                    MixinKind::Extend
                } else {
                    MixinKind::Prepend
                };
                if !self.collect_mixin_scoped(
                    class_name,
                    &call_node,
                    parse_result,
                    kind,
                    0,
                    &walk.class_body_scope,
                ) {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "extend" => {
                walk.pending_sigs.clear();
                if !self.collect_mixin_scoped(
                    class_name,
                    &call_node,
                    parse_result,
                    MixinKind::Extend,
                    0,
                    &walk.class_body_scope,
                ) {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "mixes_in_class_methods" | "requires_ancestor" => {
                walk.pending_sigs.clear();
            }
            "enums" if call_node.block().is_some() => {
                walk.pending_sigs.clear();
                self.collect_enum_values(class_name, &call_node);
            }
            "type_member" | "type_template" => {
                walk.pending_sigs.clear();
            }
            "module_function" => {
                walk.pending_sigs.clear();
                if self.current_scope_is_module(class_name) {
                    let arg_count = call_node
                        .arguments()
                        .map(|args| args.arguments().iter().count())
                        .unwrap_or(0);
                    if arg_count == 0 {
                        walk.module_function_mode = true;
                    } else if self.collect_module_function_define_method(
                        class_name,
                        &call_node,
                        parse_result,
                        comments,
                    ) {
                    } else {
                        self.collect_module_function_scoped(
                            class_name,
                            &call_node,
                            parse_result,
                            0,
                            &walk.class_body_scope,
                        );
                    }
                }
            }
            "private" | "protected" | "public" => {
                walk.pending_sigs.clear();
                let visibility = match method_name.as_ref() {
                    "private" => Some(Visibility::Private),
                    "protected" => Some(Visibility::Protected),
                    _ => None,
                };
                let names = Self::visibility_symbol_arguments(&call_node);
                if names.is_empty() {
                    walk.current_visibility = visibility;
                } else {
                    for name in names {
                        self.registry
                            .set_method_visibility(class_name, &name, false, visibility);
                    }
                }
            }
            "private_class_method" | "public_class_method" => {
                walk.pending_sigs.clear();
                let visibility =
                    (method_name == "private_class_method").then_some(Visibility::Private);
                let names = Self::visibility_symbol_arguments(&call_node);
                for name in names {
                    self.registry
                        .set_method_visibility(class_name, &name, true, visibility);
                }
            }
            "prop" | "const" => {
                let sig = if walk.pending_sigs.is_empty() {
                    None
                } else {
                    Some(walk.pending_sigs.last().cloned().unwrap_or_default())
                };
                walk.pending_sigs.clear();
                self.collect_struct_prop(
                    class_name,
                    &call_node,
                    method_name.as_ref(),
                    parse_result,
                    sig,
                );
            }
            "const_set" | "send" | "public_send"
                if self.static_const_set_parts(&call_node).is_some() =>
            {
                walk.pending_sigs.clear();
                if !self.collect_static_const_set(
                    class_name,
                    &call_node,
                    parse_result,
                    comments,
                    &walk.class_body_scope,
                ) {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "class_eval" | "module_eval" | "instance_eval" => {
                walk.pending_sigs.clear();
                if !self.collect_static_eval_block(
                    class_name,
                    &call_node,
                    parse_result,
                    comments,
                    StaticEvalCollectionOptions {
                        in_singleton_class: walk.in_singleton_class,
                        class_body_scope: &walk.class_body_scope,
                        allow_implicit_receiver: true,
                    },
                ) {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            _ if self.dsl_plugin_class_body_call(
                class_name,
                method_name.as_ref(),
                &call_node,
                parse_result,
                comments,
            ) =>
            {
                walk.pending_sigs.clear();
            }
            "alias_method" => {
                walk.pending_sigs.clear();
                if let Some(target) = self.class_body_definition_target(
                    class_name,
                    &call_node,
                    parse_result,
                    walk.in_singleton_class,
                ) {
                    self.collect_alias_method_scoped(
                        &target.owner,
                        &call_node,
                        parse_result,
                        target.in_singleton_class,
                        0,
                        &walk.class_body_scope,
                    );
                } else {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "define_method" => {
                walk.pending_sigs.clear();
                if let Some(target) = self.class_body_definition_target(
                    class_name,
                    &call_node,
                    parse_result,
                    walk.in_singleton_class,
                ) {
                    self.collect_define_method_scoped(
                        &target.owner,
                        &call_node,
                        parse_result,
                        comments,
                        target.in_singleton_class,
                        0,
                        &walk.class_body_scope,
                    );
                } else {
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "define_singleton_method" => {
                walk.pending_sigs.clear();
                if !self.collect_static_define_singleton_method(
                    class_name,
                    &call_node,
                    parse_result,
                    comments,
                    walk.in_singleton_class,
                    true,
                ) {
                    self.register_local_singleton_iterator_override(
                        class_name,
                        &call_node,
                        parse_result,
                        &mut walk.class_body_scope,
                    );
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                }
            }
            "def_delegator"
            | "def_delegators"
            | "def_instance_delegator"
            | "def_instance_delegators" => {
                walk.pending_sigs.clear();
                self.collect_forwardable(
                    class_name,
                    &call_node,
                    method_name.as_ref(),
                    parse_result,
                    walk.in_singleton_class,
                );
            }
            "with_options" if call_node.block().is_some() => {
                walk.pending_sigs.clear();
                let opts = Self::extract_association_options(&call_node, parse_result);
                self.with_options_stack.push(opts);
                if let Some(block_raw) = call_node.block()
                    && let Some(block) = block_raw.as_block_node()
                    && let Some(body) = block.body()
                {
                    self.collect_class_body_inner(
                        class_name,
                        &body,
                        parse_result,
                        comments,
                        ClassBodyCollectionOptions::new(
                            walk.in_singleton_class,
                            walk.class_body_scope.clone(),
                        ),
                    );
                }
                self.with_options_stack.pop();
            }
            _ => {
                walk.pending_sigs.clear();
                if call_node.receiver().is_none() && !walk.in_singleton_class {
                    self.expand_define_method_macros(
                        class_name,
                        &call_node,
                        parse_result,
                        &walk.class_body_scope,
                    );
                }
                let static_mixin_collected = self.collect_static_mixin_dispatch(
                    class_name,
                    &call_node,
                    parse_result,
                    &walk.class_body_scope,
                );
                let iterator_collected = !static_mixin_collected
                    && self.collect_iterator_define_methods(
                        class_name,
                        &call_node,
                        parse_result,
                        comments,
                        &walk.class_body_scope,
                        walk.in_singleton_class,
                        &mut walk.current_visibility,
                    );
                if !static_mixin_collected && !iterator_collected {
                    if let Some(block) = call_node.block() {
                        self.mark_unnamed_define_methods(class_name, &block);
                    }
                    self.collect_top_level_calls_with_scope(
                        class_name,
                        node,
                        parse_result,
                        true,
                        &walk.class_body_scope,
                    );
                    if call_node.block().is_some() {
                        self.collect_yielded_block_method_definitions(
                            class_name,
                            &call_node,
                            parse_result,
                            comments,
                            YieldedBlockDefinitionContext {
                                in_singleton_class: walk.in_singleton_class,
                                current_visibility: walk.current_visibility,
                                module_function_mode: walk.module_function_mode,
                            },
                        );
                    }
                }
                if !static_mixin_collected && call_node.block().is_some() {
                    self.process_call_block_side_effects(
                        class_name,
                        &call_node,
                        parse_result,
                        &mut walk.class_body_scope,
                    );
                }
                if self.record_hover_snapshots && call_node.receiver().is_some() {
                    let mut scope = walk.class_body_scope.clone();
                    scope.singleton_dispatch = true;
                    self.infer_node_for_hover_isolated(class_name, node, parse_result, &scope);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_struct_prop(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        prop_kind: &str,
        parse_result: &ParseResult<'_>,
        sig_source: Option<String>,
    ) {
        let prop_loc =
            offset_to_location(parse_result.source(), call_node.location().start_offset());
        if let Some(args) = call_node.arguments() {
            let arg_list: Vec<Node<'_>> = args.arguments().iter().collect();
            if arg_list.is_empty() {
                return;
            }

            let prop_name = match &arg_list[0] {
                Node::SymbolNode { .. } => {
                    let sym = arg_list[0].as_symbol_node().expect("must be SymbolNode");
                    String::from_utf8_lossy(sym.unescaped()).to_string()
                }
                _ => return,
            };

            // The raw type of the type argument. Only queue it for lexical scope resolution later if it contains a nominal reference (`Class` / a nominal inside a composite type) — builtins are collapsed, and `Unknown` / sig-derived types are excluded.
            let mut scoped_raw_type: Option<Type> = None;
            let prop_type = if arg_list.len() >= 2 {
                match &arg_list[1] {
                    Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                        let type_name = self.resolve_constant_path(&arg_list[1], parse_result);
                        if type_name != "Unknown" {
                            let ty = Self::class_name_to_type(&type_name);
                            // A nominal class (one that wasn't collapsed to a builtin) should resolve in the lexical scope of the class enclosing the declaration. At collection time there may be a forward reference to a nested definition that doesn't exist yet, so hold on to the raw name and write it back at finalize.
                            if matches!(ty, Type::Class(_)) {
                                scoped_raw_type = Some(ty.clone());
                            }
                            ty
                        } else {
                            Type::Untyped
                        }
                    }
                    // A composite Sorbet type (e.g. `T::Array[Memcache]` / `T.nilable(Memcache)` / `T.any(...)`). Nominals inside type arguments / union members also remain as raw names in the structure, so finalize resolves them via lexical scope by walking the Type structure.
                    _ => {
                        if let Some(ty) =
                            self.resolve_sorbet_type_node(class_name, &arg_list[1], parse_result)
                        {
                            if TypeRegistry::type_contains_scoped_nominal_ref(&ty) {
                                scoped_raw_type = Some(ty.clone());
                            }
                            ty
                        } else {
                            Type::Untyped
                        }
                    }
                }
            } else if let Some(ref sig_src) = sig_source {
                sig_source_return_type(sig_src).unwrap_or(Type::Untyped)
            } else {
                Type::Untyped
            };

            let ivar_name = format!("@{prop_name}");
            let annotated = prop_type != Type::Untyped;

            self.registry.add_method_def(
                class_name,
                MethodDef {
                    name: Sym::new(&prop_name),
                    param_infos: Vec::new(),
                    raw_return_type: prop_type.clone(),
                    sorbet_modifier_comments: Vec::new(),
                    rbs_annotated: annotated,
                    origin: MethodOrigin::RubySource,
                    attr_ivar: Some(ivar_name.clone()),
                    is_singleton: false,
                    rbs_method_types: Default::default(),
                    extra_overloads: Vec::new(),
                    loc: Some(prop_loc),
                },
            );

            let writer_name = if prop_kind == "prop" {
                let writer = format!("{prop_name}=");
                self.registry.add_method_def(
                    class_name,
                    MethodDef {
                        name: Sym::new(&writer),
                        param_infos: vec![ParamInfo {
                            name: prop_name.clone(),
                            kind: ParamKind::Required,
                            default_type: None,
                        }],
                        raw_return_type: prop_type,
                        sorbet_modifier_comments: Vec::new(),
                        rbs_annotated: annotated,
                        origin: MethodOrigin::RubySource,
                        attr_ivar: Some(ivar_name),
                        is_singleton: false,
                        rbs_method_types: Default::default(),
                        extra_overloads: Vec::new(),
                        loc: Some(prop_loc),
                    },
                );
                Some(writer)
            } else {
                None
            };

            // Only defer the reader / writer return type for lexical resolution in the declaration scope (the `class_name` enclosing the prop) if the type contains a nominal reference.
            // finalize (`finalize_pending_scoped_type_refs`) writes it back via `resolve_scoped_class_ref` on the completed class graph after all merging.
            if let Some(raw_type) = scoped_raw_type {
                self.registry
                    .push_pending_scoped_type_ref(PendingScopedTypeRef {
                        owner_class: class_name.to_string(),
                        method_name: prop_name,
                        is_singleton: false,
                        declaration_scope: class_name.to_string(),
                        raw_type: raw_type.clone(),
                    });
                if let Some(writer) = writer_name {
                    self.registry
                        .push_pending_scoped_type_ref(PendingScopedTypeRef {
                            owner_class: class_name.to_string(),
                            method_name: writer,
                            is_singleton: false,
                            declaration_scope: class_name.to_string(),
                            raw_type,
                        });
                }
            }
        }
    }

    fn wrapped_method_def_argument<'b>(call_node: &ruby_prism::CallNode<'b>) -> Option<Node<'b>> {
        let args = call_node.arguments()?;
        let mut arguments = args.arguments().iter();
        let wrapped = arguments.next()?;
        if arguments.next().is_some() || !matches!(wrapped, Node::DefNode { .. }) {
            return None;
        }
        Some(wrapped)
    }

    fn collect_wrapped_class_body_call(
        &mut self,
        class_name: &str,
        wrapper_method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        in_singleton_class: bool,
    ) -> bool {
        let Some(wrapped) = Self::wrapped_call_argument(call_node) else {
            return false;
        };
        let wrapped_call = wrapped.as_call_node().expect("must be CallNode");
        let wrapped_method_name = String::from_utf8_lossy(wrapped_call.name().as_slice());

        if matches!(wrapper_method_name, "private" | "protected" | "public") {
            let wrapper_visibility = match wrapper_method_name {
                "private" => Some(Visibility::Private),
                "protected" => Some(Visibility::Protected),
                _ => None,
            };
            match wrapped_method_name.as_ref() {
                "attr_reader" | "attr_accessor" => {
                    self.collect_attr_methods(
                        class_name,
                        &wrapped_call,
                        true,
                        wrapped_method_name == "attr_accessor",
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    self.apply_attr_visibility(
                        class_name,
                        &wrapped_call,
                        true,
                        wrapped_method_name == "attr_accessor",
                        in_singleton_class,
                        wrapper_visibility,
                    );
                    true
                }
                "attr_writer" => {
                    self.collect_attr_methods(
                        class_name,
                        &wrapped_call,
                        false,
                        true,
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    self.apply_attr_visibility(
                        class_name,
                        &wrapped_call,
                        false,
                        true,
                        in_singleton_class,
                        wrapper_visibility,
                    );
                    true
                }
                "attr" => {
                    let generate_writer = Self::attr_generates_writer(&wrapped_call);
                    self.collect_attr_methods(
                        class_name,
                        &wrapped_call,
                        true,
                        generate_writer,
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    self.apply_attr_visibility(
                        class_name,
                        &wrapped_call,
                        true,
                        generate_writer,
                        in_singleton_class,
                        wrapper_visibility,
                    );
                    true
                }
                "define_method" => {
                    self.collect_define_method(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    true
                }
                "alias_method" => {
                    self.collect_alias_method(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        in_singleton_class,
                    );
                    true
                }
                _ => false,
            }
        } else if wrapper_method_name == "module_function"
            && !in_singleton_class
            && self.current_scope_is_module(class_name)
        {
            match wrapped_method_name.as_ref() {
                "define_method" => {
                    let Some(defined_names) = self.define_method_static_names(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        &Scope::default(),
                    ) else {
                        return false;
                    };
                    self.collect_define_method(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        comments,
                        false,
                    );
                    for defined_name in defined_names {
                        self.mirror_instance_method_as_singleton(class_name, &defined_name);
                    }
                    true
                }
                "alias_method" => {
                    let method_names = Self::extract_symbol_args(&wrapped_call);
                    let Some(new_name) = method_names.first() else {
                        return false;
                    };
                    self.collect_alias_method(class_name, &wrapped_call, parse_result, false);
                    self.mirror_instance_method_as_singleton(class_name, new_name);
                    true
                }
                _ => false,
            }
        } else {
            false
        }
    }

    fn refine_active_model_initializer_attributes(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let def_node = node.as_def_node().expect("must be DefNode");
        let Some(body) = def_node.body() else {
            return;
        };

        let mut scope = Scope {
            method_name: Some("initialize".to_string()),
            singleton_dispatch: false,
            method_context_singleton_dispatch: Some(false),
            ..Default::default()
        };
        scope.active_refinements =
            self.active_refinement_set_at(def_node.location().start_offset());
        let (_, param_infos) = self.collect_param_info(&def_node, class_name, parse_result);
        let method_loc =
            offset_to_location(parse_result.source(), def_node.location().start_offset());
        let param_definition_locations =
            Self::method_param_definition_locations(&def_node, parse_result.source(), method_loc);
        let mut pos_idx = 0;
        for pi in &param_infos {
            match pi.kind {
                ParamKind::Required | ParamKind::Optional => {
                    if !pi.name.is_empty() {
                        scope.set(&pi.name, Type::ParamRef(pos_idx));
                    }
                    pos_idx += 1;
                }
                ParamKind::Rest => {
                    if !pi.name.is_empty() {
                        scope.set(
                            &pi.name,
                            Type::Array(Some(Box::new(Type::ParamRef(pos_idx)))),
                        );
                    }
                    pos_idx += 1;
                }
                ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                    if !pi.name.is_empty() {
                        scope.set(&pi.name, Type::KeywordParamRef(Sym::new(&pi.name)));
                    }
                }
                ParamKind::DoubleRest if !pi.name.is_empty() => {
                    scope.set(
                        &pi.name,
                        Type::Hash(Some(Box::new(Type::Symbol)), Some(Box::new(Type::Untyped))),
                    );
                }
                _ => {}
            }
        }
        for (name, loc) in param_definition_locations {
            if scope.get(&name).is_some() {
                scope.set_definition(&name, loc);
            }
        }

        self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
        let method_loc =
            offset_to_location(parse_result.source(), def_node.location().start_offset());
        self.refine_active_model_attributes_from_initialize(
            class_name,
            &body,
            parse_result,
            &scope,
            method_loc,
        );
    }

    fn collect_class_body_singleton_ivar_write(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        class_body_scope: &Scope,
    ) -> bool {
        let Some(ivar_name) = Self::instance_variable_write_name(node) else {
            return false;
        };
        let mut singleton_scope = class_body_scope.clone();
        singleton_scope.singleton_dispatch = true;
        self.process_statement(class_name, node, parse_result, &mut singleton_scope);
        if let Some(ty) = self.current_ivar_type(class_name, &singleton_scope, &ivar_name)
            && !matches!(ty, Type::IvarRef(_))
        {
            self.record_class_body_singleton_ivar(class_name, &ivar_name, ty);
        }
        true
    }
}
