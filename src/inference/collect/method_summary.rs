//! Summaries of method bodies used before the bodies are inferred.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn collect_plain_mixin_hook_mixins(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        param_infos: &[ParamInfo],
    ) {
        let hook_kind = match method_name {
            "included" => MixinKind::Include,
            "extended" => MixinKind::Extend,
            "prepended" => MixinKind::Prepend,
            _ => return,
        };
        if !is_singleton || !self.current_scope_is_module(class_name) {
            return;
        }
        let Some(base_param) = param_infos
            .iter()
            .find(|param| matches!(param.kind, ParamKind::Required | ParamKind::Optional))
            .map(|param| param.name.as_str())
            .filter(|name| !name.is_empty())
        else {
            return;
        };
        let Some(body) = def_node.body() else {
            return;
        };
        self.collect_plain_mixin_hook_mixins_from_node(
            class_name,
            &body,
            hook_kind,
            base_param,
            parse_result,
        );
    }

    fn collect_plain_mixin_hook_mixins_from_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        hook_kind: MixinKind,
        base_param: &str,
        parse_result: &ParseResult<'_>,
    ) {
        match node {
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                for stmt in statements.body().iter() {
                    self.collect_plain_mixin_hook_mixins_from_node(
                        class_name,
                        &stmt,
                        hook_kind.clone(),
                        base_param,
                        parse_result,
                    );
                }
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                self.collect_plain_mixin_hook_mixin_call(
                    class_name,
                    &call,
                    hook_kind,
                    base_param,
                    parse_result,
                );
            }
            Node::IfNode { .. }
            | Node::UnlessNode { .. }
            | Node::BeginNode { .. }
            | Node::CaseNode { .. }
            | Node::CaseMatchNode { .. } => {
                for statements in Self::class_body_branch_statement_nodes(node) {
                    self.collect_plain_mixin_hook_mixins_from_node(
                        class_name,
                        &statements.as_node(),
                        hook_kind.clone(),
                        base_param,
                        parse_result,
                    );
                }
            }
            _ => {}
        }
    }

    fn collect_plain_mixin_hook_mixin_call(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        hook_kind: MixinKind,
        base_param: &str,
        parse_result: &ParseResult<'_>,
    ) {
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        let kind = match method_name.as_ref() {
            "include" => MixinKind::Include,
            "extend" => MixinKind::Extend,
            "prepend" => MixinKind::Prepend,
            _ => return,
        };
        let Some(receiver) = call.receiver() else {
            return;
        };
        if !Self::node_is_local_variable_named(&receiver, base_param) {
            return;
        }
        let Some(args) = call.arguments() else {
            return;
        };
        for arg in args.arguments().iter() {
            let module_name = self.resolve_constant_path(&arg, parse_result);
            if module_name == "Unknown" {
                continue;
            }
            self.record_reference(&module_name);
            self.registry.add_mixin_hook_mixin(
                class_name,
                hook_kind.clone(),
                &module_name,
                kind.clone(),
            );
        }
    }

    fn node_is_local_variable_named(node: &Node<'_>, name: &str) -> bool {
        node.as_local_variable_read_node()
            .is_some_and(|read| String::from_utf8_lossy(read.name().as_slice()).as_ref() == name)
    }

    pub(in crate::inference) fn collect_initialize_param_passthroughs(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        param_infos: &[ParamInfo],
    ) -> HashMap<String, Vec<String>> {
        let mut passthroughs = HashMap::new();
        match body {
            Node::StatementsNode { .. } => {
                let statements = body.as_statements_node().expect("must be StatementsNode");
                for stmt in statements.body().iter() {
                    self.collect_initialize_param_passthroughs_from_node(
                        class_name,
                        &stmt,
                        parse_result,
                        scope,
                        param_infos,
                        &mut passthroughs,
                    );
                }
            }
            _ => self.collect_initialize_param_passthroughs_from_node(
                class_name,
                body,
                parse_result,
                scope,
                param_infos,
                &mut passthroughs,
            ),
        }
        passthroughs
    }

    fn collect_initialize_param_passthroughs_from_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        param_infos: &[ParamInfo],
        passthroughs: &mut HashMap<String, Vec<String>>,
    ) {
        match node {
            Node::InstanceVariableWriteNode { .. } => {
                let write = node
                    .as_instance_variable_write_node()
                    .expect("must be InstanceVariableWriteNode");
                let value_ty =
                    self.infer_node_type(class_name, &write.value(), parse_result, scope);
                if let Some(param_name) = Self::direct_initialize_param_name(param_infos, &value_ty)
                {
                    let target = String::from_utf8_lossy(write.name().as_slice()).to_string();
                    Self::push_initialize_passthrough(passthroughs, param_name, target);
                }
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let method_name = String::from_utf8_lossy(call.name().as_slice()).to_string();
                if method_name.ends_with('=')
                    && let Some(receiver) = call.receiver()
                    && matches!(receiver, Node::SelfNode { .. })
                    && let Some(args) = call.arguments()
                    && args.arguments().iter().count() == 1
                    && let Some(arg) = args.arguments().iter().next()
                {
                    let value_ty = self.infer_node_type(class_name, &arg, parse_result, scope);
                    if let Some(param_name) =
                        Self::direct_initialize_param_name(param_infos, &value_ty)
                    {
                        let target = method_name.trim_end_matches('=').to_string();
                        Self::push_initialize_passthrough(passthroughs, param_name, target);
                    }
                }
            }
            Node::SuperNode { .. } => {
                let super_node = node.as_super_node().expect("must be SuperNode");
                let Some(args) = super_node.arguments() else {
                    return;
                };
                for arg in args.arguments().iter() {
                    if let Node::KeywordHashNode { .. } = &arg {
                        let hash = arg.as_keyword_hash_node().expect("must be KeywordHashNode");
                        for elem in hash.elements().iter() {
                            if let Node::AssocNode { .. } = &elem {
                                let assoc = elem.as_assoc_node().expect("must be AssocNode");
                                let Some(target) =
                                    Self::node_to_symbol_or_label(&assoc.key(), parse_result)
                                else {
                                    continue;
                                };
                                let value_ty = self.infer_node_type(
                                    class_name,
                                    &assoc.value(),
                                    parse_result,
                                    scope,
                                );
                                if let Some(param_name) =
                                    Self::direct_initialize_param_name(param_infos, &value_ty)
                                {
                                    Self::push_initialize_passthrough(
                                        passthroughs,
                                        param_name,
                                        target,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn direct_initialize_param_name(param_infos: &[ParamInfo], value_ty: &Type) -> Option<String> {
        match value_ty {
            Type::ParamRef(index) => param_infos
                .iter()
                .filter(|info| {
                    matches!(
                        info.kind,
                        ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                    )
                })
                .nth(*index)
                .map(|info| info.name.clone()),
            Type::KeywordParamRef(name) => Some((name.clone()).to_string()),
            _ => None,
        }
    }

    fn push_initialize_passthrough(
        passthroughs: &mut HashMap<String, Vec<String>>,
        param_name: String,
        target: String,
    ) {
        let entry = passthroughs.entry(param_name).or_default();
        if !entry.contains(&target) {
            entry.push(target);
        }
    }

    pub(in crate::inference) fn scan_method_body_summary(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> BodyScanSummary {
        let (yields, block_param_written) =
            Self::method_body_scan_flags(body, scope.current_block_param_name.as_deref());
        let mut summary = BodyScanSummary {
            yields,
            block_param_written,
            ..BodyScanSummary::default()
        };
        self.scan_method_body_summary_node(class_name, body, parse_result, scope, &mut summary);
        summary
    }

    fn method_body_scan_flags(body: &Node<'_>, block_param_name: Option<&str>) -> (bool, bool) {
        struct BodyFlagsVisitor<'a> {
            block_param_name: Option<&'a [u8]>,
            yields: bool,
            block_param_written: bool,
        }

        impl BodyFlagsVisitor<'_> {
            fn visit_node(&mut self, node: Node<'_>) {
                if matches!(node, Node::YieldNode { .. }) {
                    self.yields = true;
                }
                let Some(name) = self.block_param_name else {
                    return;
                };
                self.block_param_written |= match node {
                    Node::LocalVariableWriteNode { .. } => node
                        .as_local_variable_write_node()
                        .is_some_and(|write| write.name().as_slice() == name),
                    Node::LocalVariableAndWriteNode { .. } => node
                        .as_local_variable_and_write_node()
                        .is_some_and(|write| write.name().as_slice() == name),
                    Node::LocalVariableOrWriteNode { .. } => node
                        .as_local_variable_or_write_node()
                        .is_some_and(|write| write.name().as_slice() == name),
                    Node::LocalVariableOperatorWriteNode { .. } => node
                        .as_local_variable_operator_write_node()
                        .is_some_and(|write| write.name().as_slice() == name),
                    _ => false,
                };
            }
        }

        impl<'pr> ruby_prism::Visit<'pr> for BodyFlagsVisitor<'_> {
            fn visit_branch_node_enter(&mut self, node: Node<'pr>) {
                self.visit_node(node);
            }

            fn visit_leaf_node_enter(&mut self, node: Node<'pr>) {
                self.visit_node(node);
            }

            fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}

            fn visit_class_node(&mut self, _node: &ruby_prism::ClassNode<'pr>) {}

            fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}

            fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}
        }

        let mut visitor = BodyFlagsVisitor {
            block_param_name: block_param_name.map(str::as_bytes),
            yields: false,
            block_param_written: false,
        };
        ruby_prism::Visit::visit(&mut visitor, body);
        (visitor.yields, visitor.block_param_written)
    }

    /// A loop body starts from the loop-entry scope, so a yield reads what the earlier statements
    /// of the iteration assigned and narrowed, not the entry value of its locals.
    fn scan_loop_body_summary(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        mut scope: Scope,
        summary: &mut BodyScanSummary,
    ) {
        for child in statements.body().iter() {
            self.scan_method_body_summary_node(class_name, &child, parse_result, &scope, summary);
            if summary.yields {
                self.process_statement(class_name, &child, parse_result, &mut scope);
            }
        }
    }

    fn locals_written_in(body: &Node<'_>) -> HashSet<String> {
        struct Writes(HashSet<String>);
        impl<'pr> ruby_prism::Visit<'pr> for Writes {
            fn visit_local_variable_write_node(
                &mut self,
                node: &ruby_prism::LocalVariableWriteNode<'pr>,
            ) {
                self.0
                    .insert(String::from_utf8_lossy(node.name().as_slice()).to_string());
                ruby_prism::visit_local_variable_write_node(self, node);
            }
            fn visit_local_variable_target_node(
                &mut self,
                node: &ruby_prism::LocalVariableTargetNode<'pr>,
            ) {
                self.0
                    .insert(String::from_utf8_lossy(node.name().as_slice()).to_string());
            }
            fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}
        }
        let mut writes = Writes(HashSet::new());
        ruby_prism::Visit::visit(&mut writes, body);
        writes.0
    }

    fn scan_method_body_summary_node(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        summary: &mut BodyScanSummary,
    ) {
        match body {
            Node::YieldNode { .. } => {
                summary.yields = true;
                let yield_node = body.as_yield_node().expect("must be YieldNode");
                let arg_types: Vec<Type> = yield_node
                    .arguments()
                    .map(|args| {
                        args.arguments()
                            .iter()
                            .map(|arg| {
                                // This scan skips earlier statements, so a local assigned before
                                // the yield is unknown here rather than nil.
                                if let Some(read) = arg.as_local_variable_read_node()
                                    && scope
                                        .get(&String::from_utf8_lossy(read.name().as_slice()))
                                        .is_none()
                                {
                                    return Type::Untyped;
                                }
                                self.infer_node_type(class_name, &arg, parse_result, scope)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if summary.yield_param_types.len() < arg_types.len() {
                    summary
                        .yield_param_types
                        .resize_with(arg_types.len(), Vec::new);
                }
                for (idx, ty) in arg_types.into_iter().enumerate() {
                    Type::merge_into_vec(&mut summary.yield_param_types[idx], ty);
                }
            }
            Node::CallNode { .. } => {
                let call_node = body.as_call_node().expect("must be CallNode");
                let method_name = String::from_utf8_lossy(call_node.name().as_slice());
                if matches!(method_name.as_ref(), "call" | "[]" | "yield")
                    && let Some(block_name) = scope.current_block_param_name.as_deref()
                    && let Some(receiver) = call_node.receiver()
                    && Self::receiver_matches_binding(&receiver, block_name)
                {
                    summary.yields = true;
                    let arg_types: Vec<Type> = call_node
                        .arguments()
                        .map(|args| {
                            args.arguments()
                                .iter()
                                .map(|arg| {
                                    self.infer_node_type(class_name, &arg, parse_result, scope)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if summary.yield_param_types.len() < arg_types.len() {
                        summary
                            .yield_param_types
                            .resize_with(arg_types.len(), Vec::new);
                    }
                    for (idx, ty) in arg_types.into_iter().enumerate() {
                        Type::merge_into_vec(&mut summary.yield_param_types[idx], ty);
                    }
                }

                if let Some(receiver) = call_node.receiver() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &receiver,
                        parse_result,
                        scope,
                        summary,
                    );
                }
                if let Some(args) = call_node.arguments() {
                    for arg in args.arguments().iter() {
                        self.scan_method_body_summary_node(
                            class_name,
                            &arg,
                            parse_result,
                            scope,
                            summary,
                        );
                    }
                }
                if let Some(block) = call_node.block().and_then(|block| block.as_block_node())
                    && let Some(block_body) = block.body()
                {
                    let mut block_scope = scope.fork_for_block();
                    // Earlier statements in the block are not processed here. A local the block
                    // assigns holds that value inside it, so the outer view loses the `nil` it
                    // gets from runs that skip the block.
                    for name in Self::locals_written_in(&block_body) {
                        let inside = match scope.get(&name).map(Type::project_non_nil) {
                            None | Some(Type::Bot) => Type::Untyped,
                            Some(ty) => ty,
                        };
                        block_scope.set(&name, inside);
                    }
                    if let Some(params) = block.parameters() {
                        let mut names = HashSet::new();
                        Self::collect_block_param_names(&params, &mut names);
                        if scope
                            .current_block_param_name
                            .as_ref()
                            .is_some_and(|name| names.contains(name))
                        {
                            block_scope.current_block_param_name = None;
                        }
                        for name in names {
                            block_scope.set(&name, Type::Untyped);
                        }
                        // Only a yield reads these bindings, so skip the receiver lookup otherwise.
                        if let Some(receiver) = call_node.receiver()
                            && Self::method_body_scan_flags(
                                &block_body,
                                block_scope.current_block_param_name.as_deref(),
                            )
                            .0
                        {
                            // This pre-scan does not apply the narrowing of enclosing branches, so
                            // its view of the receiver must not reach hover or coverage.
                            let observations = self.suspend_source_observations();
                            let receiver_type =
                                self.infer_node_type(class_name, &receiver, parse_result, scope);
                            let method_name = String::from_utf8_lossy(call_node.name().as_slice());
                            let param_count = Self::block_positional_param_count(&block);
                            let rbs_block_seed = self.rbs_block_seed_for_side_effects(
                                class_name,
                                &receiver_type,
                                method_name.as_ref(),
                                &call_node,
                                param_count,
                                parse_result,
                                scope,
                            );
                            if let Some(param_types) = self
                                .receiver_call_block_param_types(
                                    class_name,
                                    &call_node,
                                    &receiver,
                                    &receiver_type,
                                    method_name.as_ref(),
                                    param_count,
                                    rbs_block_seed.as_ref(),
                                    parse_result,
                                    scope,
                                )
                                .filter(|types| types.iter().any(|ty| *ty != Type::Untyped))
                                .or_else(|| {
                                    Self::deferred_receiver_element_block_param_types(
                                        &receiver_type,
                                        method_name.as_ref(),
                                        param_count,
                                    )
                                })
                            {
                                self.bind_call_block_param_types(
                                    class_name,
                                    &params,
                                    &param_types,
                                    parse_result,
                                    &mut block_scope,
                                );
                            }
                            self.resume_source_observations(observations);
                        }
                    }
                    self.scan_method_body_summary_node(
                        class_name,
                        &block_body,
                        parse_result,
                        &block_scope,
                        summary,
                    );
                }
            }
            Node::StatementsNode { .. } => {
                let statements = body.as_statements_node().expect("must be StatementsNode");
                for child in statements.body().iter() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &child,
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
            Node::AndNode { .. } => {
                let and_node = body.as_and_node().expect("must be AndNode");
                for child in [and_node.left(), and_node.right()] {
                    self.scan_method_body_summary_node(
                        class_name,
                        &child,
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
            Node::OrNode { .. } => {
                let or_node = body.as_or_node().expect("must be OrNode");
                for child in [or_node.left(), or_node.right()] {
                    self.scan_method_body_summary_node(
                        class_name,
                        &child,
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
            Node::WhileNode { .. } => {
                let while_node = body.as_while_node().expect("must be WhileNode");
                let predicate = while_node.predicate();
                self.scan_method_body_summary_node(
                    class_name,
                    &predicate,
                    parse_result,
                    scope,
                    summary,
                );
                let loop_entry_scope = self
                    .active_loop_entry_scopes
                    .as_ref()
                    .and_then(|scopes| scopes.get(&predicate.location().start_offset()));
                let mut body_scope = loop_entry_scope.cloned().unwrap_or_else(|| scope.clone());
                if loop_entry_scope.is_none()
                    && let Node::LocalVariableWriteNode { .. } = &predicate
                {
                    let write = predicate
                        .as_local_variable_write_node()
                        .expect("must be LocalVariableWriteNode");
                    let value_type =
                        self.infer_node_type(class_name, &write.value(), parse_result, scope);
                    let Some(value_type) = Self::truthy_only(&value_type) else {
                        return;
                    };
                    let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                    body_scope.set(&name, value_type);
                }
                if let Some(statements) = while_node.statements() {
                    self.scan_loop_body_summary(
                        class_name,
                        &statements,
                        parse_result,
                        body_scope,
                        summary,
                    );
                }
            }
            Node::UntilNode { .. } => {
                let until_node = body.as_until_node().expect("must be UntilNode");
                let predicate = until_node.predicate();
                self.scan_method_body_summary_node(
                    class_name,
                    &predicate,
                    parse_result,
                    scope,
                    summary,
                );
                let loop_entry_scope = self
                    .active_loop_entry_scopes
                    .as_ref()
                    .and_then(|scopes| scopes.get(&predicate.location().start_offset()));
                let mut body_scope = loop_entry_scope.cloned().unwrap_or_else(|| scope.clone());
                if loop_entry_scope.is_none()
                    && let Node::LocalVariableWriteNode { .. } = &predicate
                {
                    let write = predicate
                        .as_local_variable_write_node()
                        .expect("must be LocalVariableWriteNode");
                    let value_type =
                        self.infer_node_type(class_name, &write.value(), parse_result, scope);
                    let Some(value_type) = Self::falsy_only(&value_type) else {
                        return;
                    };
                    let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                    body_scope.set(&name, value_type);
                }
                if let Some(statements) = until_node.statements() {
                    self.scan_loop_body_summary(
                        class_name,
                        &statements,
                        parse_result,
                        body_scope,
                        summary,
                    );
                }
            }
            Node::IfNode { .. } => {
                let if_node = body.as_if_node().expect("must be IfNode");
                self.scan_method_body_summary_node(
                    class_name,
                    &if_node.predicate(),
                    parse_result,
                    scope,
                    summary,
                );
                if let Some(statements) = if_node.statements() {
                    for child in statements.body().iter() {
                        self.scan_method_body_summary_node(
                            class_name,
                            &child,
                            parse_result,
                            scope,
                            summary,
                        );
                    }
                }
                if let Some(subsequent) = if_node.subsequent() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &subsequent,
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
            Node::UnlessNode { .. } => {
                let unless_node = body.as_unless_node().expect("must be UnlessNode");
                self.scan_method_body_summary_node(
                    class_name,
                    &unless_node.predicate(),
                    parse_result,
                    scope,
                    summary,
                );
                if let Some(statements) = unless_node.statements() {
                    for child in statements.body().iter() {
                        self.scan_method_body_summary_node(
                            class_name,
                            &child,
                            parse_result,
                            scope,
                            summary,
                        );
                    }
                }
                if let Some(else_clause) = unless_node.else_clause()
                    && let Some(statements) = else_clause.statements()
                {
                    for child in statements.body().iter() {
                        self.scan_method_body_summary_node(
                            class_name,
                            &child,
                            parse_result,
                            scope,
                            summary,
                        );
                    }
                }
            }
            Node::BeginNode { .. } => {
                let begin_node = body.as_begin_node().expect("must be BeginNode");
                if let Some(statements) = begin_node.statements() {
                    for child in statements.body().iter() {
                        self.scan_method_body_summary_node(
                            class_name,
                            &child,
                            parse_result,
                            scope,
                            summary,
                        );
                    }
                }
            }
            Node::RescueNode { .. } => {
                let rescue_node = body.as_rescue_node().expect("must be RescueNode");
                if let Some(statements) = rescue_node.statements() {
                    for child in statements.body().iter() {
                        self.scan_method_body_summary_node(
                            class_name,
                            &child,
                            parse_result,
                            scope,
                            summary,
                        );
                    }
                }
            }
            Node::CaseNode { .. } => {
                let case_node = body.as_case_node().expect("must be CaseNode");
                if let Some(predicate) = case_node.predicate() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &predicate,
                        parse_result,
                        scope,
                        summary,
                    );
                }
                for condition in case_node.conditions().iter() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &condition,
                        parse_result,
                        scope,
                        summary,
                    );
                }
                if let Some(else_clause) = case_node.else_clause()
                    && let Some(statements) = else_clause.statements()
                {
                    self.scan_method_body_summary_node(
                        class_name,
                        &statements.as_node(),
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
            // A yield in the block passed to `super` yields to this method's block.
            Node::SuperNode { .. } | Node::ForwardingSuperNode { .. } => {
                let (arguments, block) = match body {
                    Node::SuperNode { .. } => {
                        let super_node = body.as_super_node().expect("must be SuperNode");
                        (super_node.arguments(), super_node.block())
                    }
                    _ => {
                        let super_node = body
                            .as_forwarding_super_node()
                            .expect("must be ForwardingSuperNode");
                        (None, super_node.block().map(|block| block.as_node()))
                    }
                };
                for argument in arguments.iter().flat_map(|args| args.arguments().iter()) {
                    self.scan_method_body_summary_node(
                        class_name,
                        &argument,
                        parse_result,
                        scope,
                        summary,
                    );
                }
                if let Some(block) = block.and_then(|block| block.as_block_node())
                    && let Some(block_body) = block.body()
                {
                    let mut block_scope = scope.fork_for_block();
                    for name in Self::locals_written_in(&block_body) {
                        block_scope.set(&name, Type::Untyped);
                    }
                    if let Some(params) = block.parameters() {
                        let mut names = HashSet::new();
                        Self::collect_block_param_names(&params, &mut names);
                        for name in names {
                            block_scope.set(&name, Type::Untyped);
                        }
                    }
                    self.scan_method_body_summary_node(
                        class_name,
                        &block_body,
                        parse_result,
                        &block_scope,
                        summary,
                    );
                }
            }
            Node::WhenNode { .. } => {
                let when_node = body.as_when_node().expect("must be WhenNode");
                for condition in when_node.conditions().iter() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &condition,
                        parse_result,
                        scope,
                        summary,
                    );
                }
                if let Some(statements) = when_node.statements() {
                    self.scan_method_body_summary_node(
                        class_name,
                        &statements.as_node(),
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
            _ => {
                for child in Self::yield_scan_children(body) {
                    self.scan_method_body_summary_node(
                        class_name,
                        &child,
                        parse_result,
                        scope,
                        summary,
                    );
                }
            }
        }
    }

    pub(in crate::inference) fn source_slice_may_contain(
        source: &[u8],
        start: usize,
        end: usize,
        needle: &[u8],
    ) -> bool {
        if needle.is_empty() || start >= end || start >= source.len() {
            return false;
        }
        let end = end.min(source.len());
        source[start..end]
            .windows(needle.len())
            .any(|window| window == needle)
    }

    pub(in crate::inference) fn source_slice_contains_explicit_empty_super(
        source: &[u8],
        start: usize,
        end: usize,
    ) -> bool {
        if start >= end || start >= source.len() {
            return false;
        }
        let end = end.min(source.len());
        let keyword = b"super";
        for offset in start..end {
            let Some(window) = source.get(offset..offset.saturating_add(keyword.len())) else {
                break;
            };
            if window != keyword
                || offset
                    .checked_sub(1)
                    .and_then(|previous| source.get(previous))
                    .is_some_and(|previous| Self::is_ruby_identifier_byte(*previous))
            {
                continue;
            }
            let mut cursor = offset + keyword.len();
            while cursor < end && source[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if source.get(cursor) != Some(&b'(') {
                continue;
            }
            cursor += 1;
            while cursor < end && source[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if source.get(cursor) == Some(&b')') {
                return true;
            }
        }
        false
    }

    pub(in crate::inference) fn source_slice_may_contain_constant_reference(
        source: &[u8],
        start: usize,
        end: usize,
    ) -> bool {
        if start >= end || start >= source.len() {
            return false;
        }
        let end = end.min(source.len());
        let slice = &source[start..end];
        if slice.windows(2).any(|window| window == b"::") {
            return true;
        }
        slice.iter().enumerate().any(|(idx, byte)| {
            byte.is_ascii_uppercase()
                && idx
                    .checked_sub(1)
                    .and_then(|prev| slice.get(prev))
                    .is_none_or(|prev| !Self::is_ruby_identifier_byte(*prev))
        })
    }

    pub(in crate::inference) fn source_slice_may_contain_late_constant_reference(
        source: &[u8],
        start: usize,
        end: usize,
        names: &[String],
        unknown_lookup_change: bool,
    ) -> bool {
        if unknown_lookup_change
            && Self::source_slice_may_contain_constant_reference(source, start, end)
        {
            return true;
        }
        names
            .iter()
            .any(|name| Self::source_slice_may_contain_constant_name(source, start, end, name))
    }

    pub(in crate::inference) fn source_slice_may_contain_constant_name(
        source: &[u8],
        start: usize,
        end: usize,
        name: &str,
    ) -> bool {
        if name.is_empty() || start >= end || start >= source.len() {
            return false;
        }
        let end = end.min(source.len());
        let needle = name.as_bytes();
        // A method name counts only as a call on `self`, not on another receiver, a symbol or
        // a variable (`@methods`).
        let is_method_name = needle
            .first()
            .is_some_and(|first| first.is_ascii_lowercase() || *first == b'_');
        source[start..end]
            .windows(needle.len())
            .enumerate()
            .any(|(idx, window)| {
                let absolute = start + idx;
                let prev = absolute.checked_sub(1).and_then(|prev| source.get(prev));
                window == needle
                    && prev.is_none_or(|prev| !Self::is_ruby_identifier_byte(*prev))
                    && source
                        .get(absolute + needle.len())
                        .is_none_or(|next| !Self::is_ruby_identifier_byte(*next))
                    && (!is_method_name
                        || match prev {
                            Some(b'.') => {
                                absolute >= 5 && &source[absolute - 5..absolute] == b"self."
                            }
                            Some(b':' | b'@' | b'$') => false,
                            _ => true,
                        })
            })
    }

    pub(in crate::inference) fn is_ruby_identifier_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }
}
