//! Refreshing collected defaults and returns once a class body is complete.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(crate) fn refresh_program_methods_after_collection(
        &mut self,
        program: &ruby_prism::ProgramNode<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let statements = program.statements();
        if !self.pending_constant_writes.is_empty() {
            let mut offsets: Vec<usize> = self.pending_constant_writes.keys().copied().collect();
            offsets.sort_unstable();
            self.refresh_pending_constant_writes_in("Object", &statements, parse_result, &offsets);
            self.pending_constant_writes = FxHashMap::default();
            self.pending_constant_names = FxHashSet::default();
        }
        self.refresh_class_body_method_defaults(
            "Object",
            &statements,
            parse_result,
            false,
            &[],
            false,
        );
    }

    /// Re-infers pending constant writes in source order, so a constant that reads
    /// an earlier pending constant sees its refreshed value.
    fn refresh_pending_constant_writes_in(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        offsets: &[usize],
    ) {
        for node in statements.body().iter() {
            let loc = node.location();
            let first = offsets.partition_point(|&offset| offset < loc.start_offset());
            if offsets
                .get(first)
                .is_none_or(|&offset| offset >= loc.end_offset())
            {
                continue;
            }
            match &node {
                Node::ConstantWriteNode { .. } | Node::MultiWriteNode { .. } => {
                    self.refresh_pending_constant_write(class_name, &node, parse_result);
                }
                Node::IfNode { .. }
                | Node::UnlessNode { .. }
                | Node::BeginNode { .. }
                | Node::CaseNode { .. }
                | Node::CaseMatchNode { .. } => {
                    for stmts in Self::class_body_branch_statement_nodes(&node) {
                        self.refresh_pending_constant_writes_in(
                            class_name,
                            &stmts,
                            parse_result,
                            offsets,
                        );
                    }
                }
                Node::ClassNode { .. } | Node::ModuleNode { .. } => {
                    let (constant_path, body) = if let Some(class_node) = node.as_class_node() {
                        (class_node.constant_path(), class_node.body())
                    } else {
                        let module_node = node.as_module_node().expect("must be ModuleNode");
                        (module_node.constant_path(), module_node.body())
                    };
                    let nested_name = self.resolve_nested_definition_name(
                        class_name,
                        &constant_path,
                        parse_result,
                    );
                    if let Some(body) = body
                        && let Some(stmts) = body.as_statements_node()
                    {
                        self.refresh_pending_constant_writes_in(
                            &nested_name,
                            &stmts,
                            parse_result,
                            offsets,
                        );
                    }
                }
                Node::CallNode { .. } => {
                    let call_node = node.as_call_node().expect("must be CallNode");
                    if let Some((owner, block, false)) = self.static_eval_block_info(
                        class_name,
                        &call_node,
                        parse_result,
                        false,
                        true,
                    ) && let Some(body) = block.body()
                        && let Some(stmts) = body.as_statements_node()
                    {
                        self.refresh_pending_constant_writes_in(
                            &owner,
                            &stmts,
                            parse_result,
                            offsets,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    pub(in crate::inference) fn refresh_class_body_method_defaults(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        in_singleton_class: bool,
        inherited_late_constant_names: &[String],
        inherited_late_constant_unknown: bool,
    ) {
        let body_nodes: Vec<_> = statements.body().iter().collect();
        let mut late_constant_names = inherited_late_constant_names.to_vec();
        let mut late_constant_unknown = inherited_late_constant_unknown;
        let late_ivars: Vec<String> = self
            .late_ivar_reads
            .iter()
            .filter(|(owner, _)| owner == class_name)
            .map(|(_, name)| name.clone())
            .collect();
        for name in late_ivars {
            Self::push_unique_late_constant_name(&mut late_constant_names, name);
        }

        for node in body_nodes.into_iter().rev() {
            match &node {
                Node::DefNode { .. } => {
                    let def_node = node.as_def_node().expect("must be DefNode");
                    self.refresh_method_default_types(
                        class_name,
                        &def_node,
                        parse_result,
                        in_singleton_class,
                        &late_constant_names,
                        late_constant_unknown,
                    );
                    // A call before this def resolved to the core method of the same name.
                    if let Some(name) =
                        self.def_shadowing_core_method(class_name, &def_node, in_singleton_class)
                    {
                        Self::push_unique_late_constant_name(&mut late_constant_names, name);
                    }
                }
                Node::IfNode { .. }
                | Node::UnlessNode { .. }
                | Node::BeginNode { .. }
                | Node::CaseNode { .. }
                | Node::CaseMatchNode { .. }
                | Node::ClassNode { .. }
                | Node::ModuleNode { .. }
                | Node::SingletonClassNode { .. }
                | Node::CallNode { .. } => {
                    self.refresh_class_body_method_defaults_in_node(
                        class_name,
                        &node,
                        parse_result,
                        in_singleton_class,
                        &late_constant_names,
                        late_constant_unknown,
                    );
                }
                _ => {}
            }

            for name in self.class_body_node_late_constant_names(&node, parse_result) {
                Self::push_unique_late_constant_name(&mut late_constant_names, name);
            }
            for name in
                self.attr_reader_names_shadowing_core_methods(class_name, &node, in_singleton_class)
            {
                Self::push_unique_late_constant_name(&mut late_constant_names, name);
            }
            if Self::class_body_node_may_change_unknown_constant_lookup(&node) {
                late_constant_unknown = true;
            }
        }
    }

    pub(in crate::inference) fn note_pending_constant_write(
        &mut self,
        node: &Node<'_>,
        unresolved_before: usize,
        scope: &Scope,
    ) {
        if self.unresolved_constant_reads <= unresolved_before {
            return;
        }
        self.pending_constant_writes
            .insert(node.location().start_offset(), scope.clone());
        if let Some(write_node) = node.as_constant_write_node() {
            self.pending_constant_names
                .insert(String::from_utf8_lossy(write_node.name().as_slice()).to_string());
        } else if let Some(multi_write) = node.as_multi_write_node() {
            for target in multi_write.lefts().iter().chain(multi_write.rest()) {
                let target = target
                    .as_splat_node()
                    .and_then(|splat| splat.expression())
                    .unwrap_or(target);
                if let Some(constant) = target.as_constant_target_node() {
                    self.pending_constant_names
                        .insert(String::from_utf8_lossy(constant.name().as_slice()).to_string());
                }
            }
        }
    }

    /// A constant written from a constant defined later in the same file is inferred
    /// again after collection, with the scope seen at the write.
    fn refresh_pending_constant_write(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let Some(mut scope) = self
            .pending_constant_writes
            .remove(&node.location().start_offset())
        else {
            return;
        };
        let top_level = class_name == "Object";
        let Some(write_node) = node.as_constant_write_node() else {
            let _ = self.process_multi_write(class_name, node, parse_result, &mut scope);
            return;
        };
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type =
            self.infer_node_type(class_name, &write_node.value(), parse_result, &scope);
        let value_type = self.forward_namespace_alias_type(
            &const_name,
            &write_node.value(),
            parse_result,
            value_type,
        );
        if top_level {
            self.constants
                .insert(const_name.clone(), value_type.clone());
        } else {
            self.insert_class_body_constant(class_name, &const_name, value_type.clone());
        }
        let start = write_node.location().start_offset();
        let alias =
            self.constant_write_alias(class_name, &write_node.value(), &value_type, parse_result);
        self.registry.set_constant_entry(
            class_name,
            &const_name,
            value_type.clone(),
            Some(offset_to_location(parse_result.source(), start)),
            self.file_path.as_deref(),
            alias,
        );
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end: start + write_node.name().as_slice().len(),
            name: const_name,
            target: HoverTarget::Value(value_type),
            class_context: class_name.to_string(),
            method_context: None,
            method_context_singleton_dispatch: None,
        });
    }

    /// Readers from `attr_reader` / `attr_accessor` that replace a core method of the same name.
    fn attr_reader_names_shadowing_core_methods(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        in_singleton_class: bool,
    ) -> Vec<String> {
        let Some(call) = node.as_call_node() else {
            return Vec::new();
        };
        if call.receiver().is_some()
            || !matches!(call.name().as_slice(), b"attr_reader" | b"attr_accessor")
        {
            return Vec::new();
        }
        let Some(arguments) = call.arguments() else {
            return Vec::new();
        };
        let names: Vec<String> = arguments
            .arguments()
            .iter()
            .filter_map(|argument| Self::extract_symbol_literal_name(&argument))
            .collect();
        names
            .into_iter()
            .filter(|name| self.core_method_is_shadowed(class_name, name, in_singleton_class))
            .collect()
    }

    /// Whether a source method `name` on `class_name` replaces a method declared in RBS for an
    /// ancestor (`Object` / `Kernel` for a plain class, `Class` for a singleton method).
    fn core_method_is_shadowed(&self, class_name: &str, name: &str, is_singleton: bool) -> bool {
        let ancestor = if is_singleton {
            "Class"
        } else {
            self.registry.get_superclass(class_name).unwrap_or("Object")
        };
        // No call resolved to an ancestor method when the ancestor was never loaded.
        if self.registry.class_data_for(ancestor).is_none() {
            return false;
        }
        self.registry
            .resolve_method_call_owners(ancestor, name, false)
            .iter()
            .any(|(owner, owner_is_singleton)| {
                self.registry
                    .lookup_method_def(owner, name, *owner_is_singleton)
                    .is_some_and(|method| method.origin.is_rbs_file_source())
            })
    }

    /// The name of a def that replaces a method every object has from `Object` or `Kernel`
    /// (`Class` for a singleton def).
    fn def_shadowing_core_method(
        &mut self,
        class_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        in_singleton_class: bool,
    ) -> Option<String> {
        let name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
        let is_singleton = in_singleton_class
            || def_node
                .receiver()
                .is_some_and(|receiver| matches!(receiver, Node::SelfNode { .. }));
        self.core_method_is_shadowed(class_name, &name, is_singleton)
            .then_some(name)
    }

    fn push_unique_late_constant_name(names: &mut Vec<String>, name: String) {
        if !name.is_empty() && !names.iter().any(|existing| existing == &name) {
            names.push(name);
        }
    }

    fn class_body_node_late_constant_names(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Vec<String> {
        match node {
            Node::IfNode { .. }
            | Node::UnlessNode { .. }
            | Node::ElseNode { .. }
            | Node::BeginNode { .. }
            | Node::RescueNode { .. }
            | Node::EnsureNode { .. }
            | Node::CaseNode { .. }
            | Node::CaseMatchNode { .. }
            | Node::WhenNode { .. }
            | Node::InNode { .. } => {
                let mut names = Vec::new();
                for stmts in Self::class_body_branch_statement_nodes(node) {
                    names.extend(
                        self.class_body_statements_late_constant_names(&stmts, parse_result),
                    );
                }
                names
            }
            Node::ClassNode { .. } => {
                let class_node = node.as_class_node().expect("must be ClassNode");
                Self::constant_path_lookup_names(
                    &self.resolve_constant_path(&class_node.constant_path(), parse_result),
                )
            }
            Node::ModuleNode { .. } => {
                let module_node = node.as_module_node().expect("must be ModuleNode");
                Self::constant_path_lookup_names(
                    &self.resolve_constant_path(&module_node.constant_path(), parse_result),
                )
            }
            Node::SingletonClassNode { .. } => {
                let sc_node = node
                    .as_singleton_class_node()
                    .expect("must be SingletonClassNode");
                sc_node
                    .body()
                    .and_then(|body| body.as_statements_node())
                    .map(|stmts| {
                        stmts
                            .body()
                            .iter()
                            .flat_map(|child| {
                                self.class_body_node_late_constant_names(&child, parse_result)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            Node::ConstantWriteNode { .. } => {
                let write = node
                    .as_constant_write_node()
                    .expect("must be ConstantWriteNode");
                vec![String::from_utf8_lossy(write.name().as_slice()).to_string()]
            }
            Node::ConstantOrWriteNode { .. } => {
                let write = node
                    .as_constant_or_write_node()
                    .expect("must be ConstantOrWriteNode");
                vec![String::from_utf8_lossy(write.name().as_slice()).to_string()]
            }
            Node::ConstantAndWriteNode { .. } => {
                let write = node
                    .as_constant_and_write_node()
                    .expect("must be ConstantAndWriteNode");
                vec![String::from_utf8_lossy(write.name().as_slice()).to_string()]
            }
            Node::ConstantOperatorWriteNode { .. } => {
                let write = node
                    .as_constant_operator_write_node()
                    .expect("must be ConstantOperatorWriteNode");
                vec![String::from_utf8_lossy(write.name().as_slice()).to_string()]
            }
            Node::ConstantPathWriteNode { .. } => {
                let write = node
                    .as_constant_path_write_node()
                    .expect("must be ConstantPathWriteNode");
                Self::constant_path_lookup_names(
                    &self.resolve_constant_path(&write.target().as_node(), parse_result),
                )
            }
            Node::ConstantPathOrWriteNode { .. } => {
                let write = node
                    .as_constant_path_or_write_node()
                    .expect("must be ConstantPathOrWriteNode");
                Self::constant_path_lookup_names(
                    &self.resolve_constant_path(&write.target().as_node(), parse_result),
                )
            }
            Node::ConstantPathAndWriteNode { .. } => {
                let write = node
                    .as_constant_path_and_write_node()
                    .expect("must be ConstantPathAndWriteNode");
                Self::constant_path_lookup_names(
                    &self.resolve_constant_path(&write.target().as_node(), parse_result),
                )
            }
            Node::ConstantPathOperatorWriteNode { .. } => {
                let write = node
                    .as_constant_path_operator_write_node()
                    .expect("must be ConstantPathOperatorWriteNode");
                Self::constant_path_lookup_names(
                    &self.resolve_constant_path(&write.target().as_node(), parse_result),
                )
            }
            Node::ShareableConstantNode { .. } => {
                let shareable = node
                    .as_shareable_constant_node()
                    .expect("must be ShareableConstantNode");
                self.class_body_node_late_constant_names(&shareable.write(), parse_result)
            }
            Node::MultiWriteNode { .. } => {
                let multi = node.as_multi_write_node().expect("must be MultiWriteNode");
                Self::multi_write_late_constant_names(&multi)
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                self.static_const_set_parts(&call)
                    .and_then(|(_, name_node, _)| Self::extract_static_const_set_name(&name_node))
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn multi_write_late_constant_names(multi: &ruby_prism::MultiWriteNode<'_>) -> Vec<String> {
        let mut names = Vec::new();
        for target in multi.lefts().iter() {
            Self::push_multi_target_late_constant_names(&target, &mut names);
        }
        if let Some(rest) = multi.rest() {
            Self::push_multi_target_late_constant_names(&rest, &mut names);
        }
        for target in multi.rights().iter() {
            Self::push_multi_target_late_constant_names(&target, &mut names);
        }
        names
    }

    fn push_multi_target_late_constant_names(target: &Node<'_>, names: &mut Vec<String>) {
        match target {
            Node::ConstantTargetNode { .. } => {
                let target_node = target
                    .as_constant_target_node()
                    .expect("must be ConstantTargetNode");
                Self::push_unique_late_constant_name(
                    names,
                    String::from_utf8_lossy(target_node.name().as_slice()).to_string(),
                );
            }
            Node::ConstantPathTargetNode { .. } => {
                for name in Self::constant_path_lookup_names(&String::from_utf8_lossy(
                    target.location().as_slice(),
                )) {
                    Self::push_unique_late_constant_name(names, name);
                }
            }
            Node::MultiTargetNode { .. } => {
                let multi = target
                    .as_multi_target_node()
                    .expect("must be MultiTargetNode");
                for child in multi.lefts().iter() {
                    Self::push_multi_target_late_constant_names(&child, names);
                }
                if let Some(rest) = multi.rest() {
                    Self::push_multi_target_late_constant_names(&rest, names);
                }
                for child in multi.rights().iter() {
                    Self::push_multi_target_late_constant_names(&child, names);
                }
            }
            Node::SplatNode { .. } => {
                let splat = target.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    Self::push_multi_target_late_constant_names(&expr, names);
                }
            }
            _ => {}
        }
    }

    fn class_body_statements_late_constant_names(
        &mut self,
        stmts: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Vec<String> {
        stmts
            .body()
            .iter()
            .flat_map(|child| self.class_body_node_late_constant_names(&child, parse_result))
            .collect()
    }

    fn constant_path_lookup_names(path: &str) -> Vec<String> {
        path.trim_scope_prefix()
            .split("::")
            .filter(|part| !part.is_empty() && part.as_bytes()[0].is_ascii_uppercase())
            .map(ToString::to_string)
            .collect()
    }

    fn class_body_node_may_change_unknown_constant_lookup(node: &Node<'_>) -> bool {
        match node {
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                matches!(
                    String::from_utf8_lossy(call.name().as_slice()).as_ref(),
                    "include" | "prepend"
                )
            }
            Node::IfNode { .. }
            | Node::UnlessNode { .. }
            | Node::ElseNode { .. }
            | Node::BeginNode { .. }
            | Node::RescueNode { .. }
            | Node::EnsureNode { .. }
            | Node::CaseNode { .. }
            | Node::CaseMatchNode { .. }
            | Node::WhenNode { .. }
            | Node::InNode { .. } => Self::class_body_branch_statement_nodes(node)
                .into_iter()
                .any(|stmts| {
                    Self::class_body_statements_may_change_unknown_constant_lookup(&stmts)
                }),
            _ => false,
        }
    }

    fn class_body_statements_may_change_unknown_constant_lookup(
        stmts: &ruby_prism::StatementsNode<'_>,
    ) -> bool {
        stmts
            .body()
            .iter()
            .any(|child| Self::class_body_node_may_change_unknown_constant_lookup(&child))
    }

    fn refresh_class_body_method_defaults_in_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        in_singleton_class: bool,
        inherited_late_constant_names: &[String],
        inherited_late_constant_unknown: bool,
    ) {
        match node {
            Node::IfNode { .. }
            | Node::UnlessNode { .. }
            | Node::ElseNode { .. }
            | Node::BeginNode { .. }
            | Node::RescueNode { .. }
            | Node::EnsureNode { .. }
            | Node::CaseNode { .. }
            | Node::CaseMatchNode { .. }
            | Node::WhenNode { .. }
            | Node::InNode { .. } => {
                for stmts in Self::class_body_branch_statement_nodes(node) {
                    self.refresh_class_body_method_defaults(
                        class_name,
                        &stmts,
                        parse_result,
                        in_singleton_class,
                        inherited_late_constant_names,
                        inherited_late_constant_unknown,
                    );
                }
            }
            _ => {}
        }

        if let Some(class_node) = node.as_class_node() {
            let nested_name = self.resolve_nested_definition_name(
                class_name,
                &class_node.constant_path(),
                parse_result,
            );
            if let Some(body) = class_node.body()
                && let Some(stmts) = body.as_statements_node()
            {
                self.refresh_class_body_method_defaults(
                    &nested_name,
                    &stmts,
                    parse_result,
                    false,
                    inherited_late_constant_names,
                    inherited_late_constant_unknown,
                );
            }
        } else if let Some(module_node) = node.as_module_node() {
            let nested_name = self.resolve_nested_definition_name(
                class_name,
                &module_node.constant_path(),
                parse_result,
            );
            if let Some(body) = module_node.body()
                && let Some(stmts) = body.as_statements_node()
            {
                self.refresh_class_body_method_defaults(
                    &nested_name,
                    &stmts,
                    parse_result,
                    false,
                    inherited_late_constant_names,
                    inherited_late_constant_unknown,
                );
            }
        } else if let Some(sc_node) = node.as_singleton_class_node() {
            let owner =
                self.resolve_singleton_class_owner(class_name, &sc_node.expression(), parse_result);
            if let Some(owner) = owner
                && let Some(body) = sc_node.body()
                && let Some(stmts) = body.as_statements_node()
            {
                self.refresh_class_body_method_defaults(
                    &owner,
                    &stmts,
                    parse_result,
                    true,
                    inherited_late_constant_names,
                    inherited_late_constant_unknown,
                );
            }
        } else if let Some(call_node) = node.as_call_node()
            && let Some((owner, block, target_in_singleton_class)) = self.static_eval_block_info(
                class_name,
                &call_node,
                parse_result,
                in_singleton_class,
                true,
            )
            && let Some(body) = block.body()
            && let Some(stmts) = body.as_statements_node()
        {
            self.refresh_class_body_method_defaults(
                &owner,
                &stmts,
                parse_result,
                target_in_singleton_class,
                inherited_late_constant_names,
                inherited_late_constant_unknown,
            );
        }
    }

    fn refresh_method_default_types(
        &mut self,
        class_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        force_singleton: bool,
        late_constant_names: &[String],
        late_constant_unknown: bool,
    ) {
        if self
            .replay_bodies
            .as_ref()
            .is_some_and(|(offsets, _)| !offsets.contains(&def_node.location().start_offset()))
        {
            return;
        }
        let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
        let is_singleton = force_singleton
            || def_node
                .receiver()
                .is_some_and(|r| matches!(r, Node::SelfNode { .. }));
        let mut scope = Scope {
            method_name: Some(method_name.clone()),
            singleton_dispatch: is_singleton,
            method_context_singleton_dispatch: Some(is_singleton),
            ..Default::default()
        };
        scope.active_refinements =
            self.active_refinement_set_at(def_node.location().start_offset());
        let mut positional_idx = 0;
        let mut param_info_idx = 0;

        if let Some(params) = def_node.parameters() {
            for param in params.requireds().iter() {
                if let Node::RequiredParameterNode { .. } = &param {
                    let req = param
                        .as_required_parameter_node()
                        .expect("must be RequiredParameterNode");
                    let name = String::from_utf8_lossy(req.name().as_slice()).to_string();
                    scope.set(&name, Type::ParamRef(positional_idx));
                    positional_idx += 1;
                    param_info_idx += 1;
                }
            }
            for param in params.optionals().iter() {
                if let Node::OptionalParameterNode { .. } = &param {
                    let opt = param
                        .as_optional_parameter_node()
                        .expect("must be OptionalParameterNode");
                    let name = String::from_utf8_lossy(opt.name().as_slice()).to_string();
                    let default_type = if opt.value().as_forwarding_super_node().is_some() {
                        self.stash_bare_super_target_returns(
                            class_name,
                            &method_name,
                            is_singleton,
                        );
                        Type::Untyped
                    } else {
                        self.infer_node_type(class_name, &opt.value(), parse_result, &scope)
                    };
                    if default_type != Type::Untyped {
                        self.registry.update_method_param_default_type_variant(
                            class_name,
                            &method_name,
                            is_singleton,
                            param_info_idx,
                            default_type,
                        );
                    }
                    scope.set(&name, Type::ParamRef(positional_idx));
                    positional_idx += 1;
                    param_info_idx += 1;
                }
            }
            if let Some(rest) = params.rest()
                && let Node::RestParameterNode { .. } = &rest
            {
                let rest_node = rest
                    .as_rest_parameter_node()
                    .expect("must be RestParameterNode");
                if let Some(name) = rest_node
                    .name()
                    .map(|name| String::from_utf8_lossy(name.as_slice()).to_string())
                {
                    scope.set(&name, Type::ParamRef(positional_idx));
                }
                positional_idx += 1;
                param_info_idx += 1;
            }
            for param in params.posts().iter() {
                if let Node::RequiredParameterNode { .. } = &param {
                    let req = param
                        .as_required_parameter_node()
                        .expect("must be RequiredParameterNode");
                    let name = String::from_utf8_lossy(req.name().as_slice()).to_string();
                    scope.set(&name, Type::ParamRef(positional_idx));
                    positional_idx += 1;
                    param_info_idx += 1;
                }
            }
            for param in params.keywords().iter() {
                match &param {
                    Node::RequiredKeywordParameterNode { .. } => {
                        let kw = param
                            .as_required_keyword_parameter_node()
                            .expect("must be RequiredKeywordParameterNode");
                        let name = String::from_utf8_lossy(kw.name().as_slice()).to_string();
                        scope.set(&name, Type::KeywordParamRef(Sym::new(&name)));
                        param_info_idx += 1;
                    }
                    Node::OptionalKeywordParameterNode { .. } => {
                        let kw = param
                            .as_optional_keyword_parameter_node()
                            .expect("must be OptionalKeywordParameterNode");
                        let name = String::from_utf8_lossy(kw.name().as_slice()).to_string();
                        let default_type = if kw.value().as_forwarding_super_node().is_some() {
                            self.stash_bare_super_target_returns(
                                class_name,
                                &method_name,
                                is_singleton,
                            );
                            Type::Untyped
                        } else {
                            self.infer_node_type(class_name, &kw.value(), parse_result, &scope)
                        };
                        if default_type != Type::Untyped {
                            self.registry.update_method_param_default_type_variant(
                                class_name,
                                &method_name,
                                is_singleton,
                                param_info_idx,
                                default_type,
                            );
                        }
                        scope.set(&name, Type::KeywordParamRef(Sym::new(&name)));
                        param_info_idx += 1;
                    }
                    _ => {}
                }
            }
        }

        self.refresh_method_return_type_after_class_body(
            class_name,
            &method_name,
            is_singleton,
            def_node,
            parse_result,
            scope,
            late_constant_names,
            late_constant_unknown,
        );
    }

    /// A bare `super` default sees parameters bound so far: earlier values, `nil` for itself and
    /// later optionals, and only caller-supplied later keywords.
    pub(in crate::inference) fn refresh_bare_super_defaults(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        def_node: &ruby_prism::DefNode<'_>,
    ) {
        let Some(params) = def_node.parameters() else {
            return;
        };
        let Some(method) = self
            .registry
            .lookup_method_def(class_name, method_name, is_singleton)
            .cloned()
        else {
            return;
        };
        let call_sites: Vec<CallSite> = self
            .registry
            .get_call_sites(class_name)
            .iter()
            .filter(|site| {
                site.method_name.as_ref() == method_name && site.method_is_singleton == is_singleton
            })
            .cloned()
            .chain(
                self.registry
                    .module_call_sites_from_includers(class_name, method_name),
            )
            .collect();
        let site_refs: Vec<&CallSite> = call_sites.iter().collect();
        let supplied =
            Self::resolve_param_types_from_grouped_call_sites(&method.param_infos, &site_refs);
        let supplied_keyword = |name: &str| -> Option<Type> {
            let types: Vec<Type> = call_sites
                .iter()
                .filter_map(|site| {
                    site.keyword_arg_types
                        .iter()
                        .find(|(keyword, _)| keyword.as_ref() == name)
                        .map(|(_, ty)| ty.clone())
                })
                .collect();
            (!types.is_empty()).then(|| Type::merge_param_arg_vec(types))
        };
        let positional_infos: Vec<&ParamInfo> = method
            .param_infos
            .iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        let value_of = |param: &ParamInfo, index: usize| -> Type {
            let bound = supplied.get(index).cloned().unwrap_or(Type::Untyped);
            match &param.default_type {
                Some(default) if bound == Type::Untyped => default.clone(),
                Some(default) => bound.union_with(default.clone()),
                None => bound,
            }
        };
        let optional_nodes: Vec<(String, Node<'_>)> = params
            .optionals()
            .iter()
            .filter_map(|param| {
                let node = param.as_optional_parameter_node()?;
                Some((
                    String::from_utf8_lossy(node.name().as_slice()).to_string(),
                    node.value(),
                ))
            })
            .collect();
        for (name, value) in &optional_nodes {
            if value
                .as_forwarding_super_node()
                .is_none_or(|node| node.block().is_some())
            {
                continue;
            }
            let Some(current) = positional_infos
                .iter()
                .position(|param| param.name == *name)
            else {
                continue;
            };
            let positional = positional_infos
                .iter()
                .enumerate()
                .filter_map(|(index, param)| match param.kind {
                    ParamKind::Rest => None,
                    ParamKind::Optional if index >= current => Some(Type::Nil),
                    _ => Some(value_of(param, index)),
                })
                .collect();
            let keywords = method
                .param_infos
                .iter()
                .filter_map(|param| {
                    matches!(
                        param.kind,
                        ParamKind::KeywordRequired | ParamKind::KeywordOptional
                    )
                    .then(|| {
                        supplied_keyword(&param.name).map(|supplied| (param.name.clone(), supplied))
                    })
                    .flatten()
                })
                .collect();
            self.update_bare_super_default(
                class_name,
                method_name,
                is_singleton,
                name,
                SuperCallArguments::Bound {
                    positional,
                    keywords,
                },
            );
        }
        let mut keyword_seen_current = false;
        for keyword in params.keywords().iter() {
            let Some(node) = keyword.as_optional_keyword_parameter_node() else {
                continue;
            };
            let name = String::from_utf8_lossy(node.name().as_slice())
                .trim_end_matches(':')
                .to_string();
            let is_bare_super = node
                .value()
                .as_forwarding_super_node()
                .is_some_and(|super_node| super_node.block().is_none());
            if !is_bare_super {
                continue;
            }
            let rest_scope = Scope {
                method_name: Some(method_name.to_string()),
                singleton_dispatch: is_singleton,
                ..Default::default()
            };
            let mut positional = Vec::with_capacity(positional_infos.len());
            for (index, param) in positional_infos.iter().enumerate() {
                if param.kind == ParamKind::Rest {
                    positional.extend(
                        self.current_rest_call_site_types(class_name, &rest_scope, &param.name)
                            .unwrap_or_default(),
                    );
                } else {
                    positional.push(value_of(param, index));
                }
            }
            let mut keywords = HashMap::new();
            for param in &method.param_infos {
                if !matches!(
                    param.kind,
                    ParamKind::KeywordRequired | ParamKind::KeywordOptional
                ) {
                    continue;
                }
                if param.name == name {
                    keyword_seen_current = true;
                    keywords.insert(param.name.clone(), Type::Nil);
                } else if keyword_seen_current {
                    if let Some(supplied) = supplied_keyword(&param.name) {
                        keywords.insert(param.name.clone(), supplied);
                    }
                } else if let Some(default) =
                    supplied_keyword(&param.name).or_else(|| param.default_type.clone())
                {
                    keywords.insert(param.name.clone(), default);
                }
            }
            keyword_seen_current = false;
            for param in &method.param_infos {
                if param.kind == ParamKind::DoubleRest {
                    keywords.extend(self.current_keyword_rest_call_site_types(
                        class_name,
                        &rest_scope,
                        &param.name,
                    ));
                }
            }
            self.update_bare_super_default(
                class_name,
                method_name,
                is_singleton,
                &name,
                SuperCallArguments::Bound {
                    positional,
                    keywords,
                },
            );
        }
    }

    /// Later passes bake parameter defaults into returns, but a bare `super` default needs the
    /// target's return as a function of its parameters.
    fn stash_bare_super_target_returns(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        let Some(targets) = self.super_call_targets(class_name, method_name, is_singleton) else {
            return;
        };
        for (owner, target_singleton) in targets {
            if let Some(raw_return) = self
                .registry
                .lookup_method_def(&owner, method_name, target_singleton)
                .map(|method| method.raw_return_type.clone())
            {
                self.bare_super_target_returns
                    .entry((owner, method_name.to_string(), target_singleton))
                    .or_insert(raw_return);
            }
        }
    }

    fn update_bare_super_default(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        param_name: &str,
        arguments: SuperCallArguments,
    ) {
        let Some(param_index) = self
            .registry
            .lookup_method_def(class_name, method_name, is_singleton)
            .and_then(|method| {
                method
                    .param_infos
                    .iter()
                    .position(|param| param.name == param_name)
            })
        else {
            return;
        };
        let Some(targets) = self.super_call_targets(class_name, method_name, is_singleton) else {
            return;
        };
        let returns: Vec<Type> = targets
            .iter()
            .filter_map(|(owner, target_singleton)| {
                let raw_return = self
                    .bare_super_target_returns
                    .get(&(owner.clone(), method_name.to_string(), *target_singleton))
                    .cloned();
                self.super_target_return_with_raw(
                    owner,
                    method_name,
                    *target_singleton,
                    &arguments,
                    raw_return,
                )
            })
            .collect();
        if returns.is_empty() {
            return;
        }
        let SuperCallArguments::Bound {
            positional,
            keywords,
        } = arguments
        else {
            return;
        };
        let keyword_arg_types: KeywordArgTypes = keywords
            .into_iter()
            .map(|(name, ty)| (name.into(), ty))
            .collect();
        for (owner, target_singleton) in &targets {
            let keyword_rest_shape = self.super_keyword_rest_shape(
                owner,
                method_name,
                *target_singleton,
                &keyword_arg_types,
            );
            self.record_inferred_call_site(
                owner,
                CallSite {
                    method_name: method_name.into(),
                    method_is_singleton: *target_singleton,
                    arg_types: positional.clone(),
                    keyword_arg_types: keyword_arg_types.clone(),
                    keyword_rest_shape,
                    block: None,
                    caller_context: None,
                    open_splat: None,
                    self_call: false,
                },
            );
        }
        self.registry.update_method_param_default_type_variant(
            class_name,
            method_name,
            is_singleton,
            param_index,
            Type::from_type_vec_preserve_untyped(returns),
        );
    }

    pub(in crate::inference) fn infer_param_default_type(
        &mut self,
        class_name: &str,
        value: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        if value.as_forwarding_super_node().is_some() {
            return Type::Untyped;
        }
        self.infer_node_type(class_name, value, parse_result, scope)
    }

    pub(in crate::inference) fn optional_param_default_node<'b>(
        def_node: &ruby_prism::DefNode<'b>,
        name: &str,
    ) -> Option<Node<'b>> {
        def_node.parameters()?.optionals().iter().find_map(|param| {
            let opt = param.as_optional_parameter_node()?;
            (opt.name().as_slice() == name.as_bytes()).then(|| opt.value())
        })
    }

    pub(in crate::inference) fn def_has_bare_super_default(
        def_node: &ruby_prism::DefNode<'_>,
    ) -> bool {
        def_node.parameters().is_some_and(|params| {
            params.optionals().iter().any(|param| {
                param
                    .as_optional_parameter_node()
                    .is_some_and(|node| node.value().as_forwarding_super_node().is_some())
            }) || params.keywords().iter().any(|param| {
                param
                    .as_optional_keyword_parameter_node()
                    .is_some_and(|node| node.value().as_forwarding_super_node().is_some())
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_method_return_type_after_class_body(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        mut scope: Scope,
        late_constant_names: &[String],
        late_constant_unknown: bool,
    ) {
        let method_info = {
            let methods = self.registry.get_methods(class_name);
            methods
                .iter()
                .find(|m| m.name == method_name && m.is_singleton == is_singleton)
                .cloned()
        };
        let Some(method_info) = method_info else {
            return;
        };
        if method_info.rbs_annotated
            || method_info.origin.is_sig()
            || method_info.origin.is_rbs_inline()
        {
            return;
        }
        let Some(body) = def_node.body() else {
            return;
        };
        let calls_source_predicate = self
            .source_predicate_callers
            .contains(&def_node.location().start_offset());
        if !calls_source_predicate
            && !Self::source_slice_may_contain_late_constant_reference(
                parse_result.source(),
                body.location().start_offset(),
                body.location().end_offset(),
                late_constant_names,
                late_constant_unknown,
            )
        {
            return;
        }

        let previous_predicate_narrowing = std::mem::replace(
            &mut self.source_predicate_narrowing_enabled,
            calls_source_predicate,
        );
        let implicit_return =
            self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
        self.source_predicate_narrowing_enabled = previous_predicate_narrowing;
        let new_return_type = if scope.return_types.is_empty() {
            implicit_return
        } else {
            let mut all_types = scope.return_types;
            all_types.push(implicit_return);
            Self::merge_reachable_types(all_types)
        };
        // A call to a later method that replaces a core method was answered by the core
        // method, so the new return replaces the old one even when it is less precise.
        let calls_shadowing_method = late_constant_names.iter().any(|name| {
            name.starts_with(|first: char| first.is_ascii_lowercase() || first == '_')
                && Self::source_slice_may_contain_constant_name(
                    parse_result.source(),
                    body.location().start_offset(),
                    body.location().end_offset(),
                    name,
                )
        });
        if method_name == "initialize"
            || (new_return_type == Type::Untyped && !calls_shadowing_method)
            || Self::type_contains_pattern_ref(&new_return_type)
        {
            return;
        }
        if !calls_shadowing_method
            && !Self::type_needs_backward_propagation(&method_info.raw_return_type)
            && !Self::is_concrete(&new_return_type)
        {
            return;
        }
        self.registry.update_method_return_type_variant(
            class_name,
            method_name,
            is_singleton,
            new_return_type,
        );
    }

    fn source_slice_may_contain_late_constant_reference(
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
}
