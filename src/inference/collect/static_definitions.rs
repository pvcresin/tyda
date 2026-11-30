//! Definitions made by static metaprogramming (`const_set`, `define_method`, `class_eval`).

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn collect_static_const_set(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        scope: &Scope,
    ) -> bool {
        let Some((receiver, name_node, value_node)) = self.static_const_set_parts(call_node) else {
            return false;
        };
        let Some(const_name) = Self::extract_static_const_set_name(&name_node) else {
            return false;
        };
        let Some(owner) =
            self.resolve_static_const_set_owner(class_name, receiver.as_ref(), parse_result)
        else {
            return false;
        };

        let loc = Self::literal_name_location(parse_result.source(), &name_node, &const_name);
        let value_type = self
            .collect_static_generated_constant(
                &owner,
                &const_name,
                &value_node,
                parse_result,
                comments,
                scope.clone(),
            )
            .unwrap_or_else(|| {
                let value_type = self.infer_node_type(&owner, &value_node, parse_result, scope);
                let alias =
                    self.constant_write_alias(&owner, &value_node, &value_type, parse_result);
                self.set_constant_value(&owner, &const_name, value_type.clone(), Some(loc), alias);
                value_type
            });

        let (start, end) =
            Self::literal_name_offsets(parse_result.source(), &name_node, &const_name);
        self.push_source_definition_snapshot(start, end, loc);
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end,
            name: const_name,
            target: HoverTarget::Value(value_type),
            class_context: owner,
            method_context: None,
            method_context_singleton_dispatch: None,
        });

        true
    }

    fn collect_static_generated_constant(
        &mut self,
        owner: &str,
        const_name: &str,
        value_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        class_body_scope: Scope,
    ) -> Option<Type> {
        let full_name = Self::qualified_constant_name(owner, const_name);
        let generated_type = Type::Singleton(Sym::new(&full_name));
        let class_loc =
            offset_to_location(parse_result.source(), value_node.location().start_offset());

        if Self::is_struct_new_call(value_node, parse_result) {
            let call = value_node.as_call_node().expect("must be CallNode");
            self.collect_struct_new_members(&full_name, &call, parse_result, comments, true);
            self.registry
                .record_source_definition(&full_name, class_loc);
            if let Some(ref fp) = self.file_path {
                self.registry.set_file_path(&full_name, fp);
            }
            self.insert_class_body_constant(owner, const_name, generated_type.clone());
            return Some(generated_type);
        }

        if self.supports_data_define() && Self::is_data_define_call(value_node, parse_result) {
            let call = value_node.as_call_node().expect("must be CallNode");
            self.collect_struct_new_members(&full_name, &call, parse_result, comments, false);
            self.registry
                .record_source_definition(&full_name, class_loc);
            if let Some(ref fp) = self.file_path {
                self.registry.set_file_path(&full_name, fp);
            }
            self.insert_class_body_constant(owner, const_name, generated_type.clone());
            return Some(generated_type);
        }

        if self.collect_dynamic_namespace_constant(
            owner,
            const_name,
            value_node,
            parse_result,
            comments,
            class_body_scope,
        ) {
            return Some(generated_type);
        }

        None
    }

    fn instance_variable_write_name(node: &Node<'_>) -> Option<String> {
        match node {
            Node::InstanceVariableWriteNode { .. } => {
                let write = node
                    .as_instance_variable_write_node()
                    .expect("must be InstanceVariableWriteNode");
                Some(String::from_utf8_lossy(write.name().as_slice()).to_string())
            }
            Node::InstanceVariableOrWriteNode { .. } => {
                let write = node
                    .as_instance_variable_or_write_node()
                    .expect("must be InstanceVariableOrWriteNode");
                Some(String::from_utf8_lossy(write.name().as_slice()).to_string())
            }
            Node::InstanceVariableAndWriteNode { .. } => {
                let write = node
                    .as_instance_variable_and_write_node()
                    .expect("must be InstanceVariableAndWriteNode");
                Some(String::from_utf8_lossy(write.name().as_slice()).to_string())
            }
            Node::InstanceVariableOperatorWriteNode { .. } => {
                let write = node
                    .as_instance_variable_operator_write_node()
                    .expect("must be InstanceVariableOperatorWriteNode");
                Some(String::from_utf8_lossy(write.name().as_slice()).to_string())
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn collect_class_body_singleton_ivar_write(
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

    pub(in crate::inference) fn static_const_set_parts<'b>(
        &self,
        call_node: &ruby_prism::CallNode<'b>,
    ) -> Option<(Option<Node<'b>>, Node<'b>, Node<'b>)> {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let args = call_node.arguments()?;
        let mut arg_iter = args.arguments().iter();

        match method_name.as_ref() {
            "const_set" => {
                let name_node = arg_iter.next()?;
                let value_node = arg_iter.next()?;
                Some((call_node.receiver(), name_node, value_node))
            }
            "send" | "public_send" => {
                let dispatched = arg_iter.next()?;
                if Self::extract_symbol_literal_name(&dispatched).as_deref() != Some("const_set") {
                    return None;
                }
                let name_node = arg_iter.next()?;
                let value_node = arg_iter.next()?;
                Some((call_node.receiver(), name_node, value_node))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn extract_static_const_set_name(
        name_node: &Node<'_>,
    ) -> Option<String> {
        let name = Self::extract_symbol_literal_name(name_node)?;
        Self::is_static_constant_name(&name).then_some(name)
    }

    fn is_static_constant_name(name: &str) -> bool {
        let mut chars = name.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_uppercase() && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    }

    pub(in crate::inference) fn is_static_constant_lookup_name(name: &str) -> bool {
        let bare = name.strip_prefix("::").unwrap_or(name);
        !bare.is_empty()
            && bare
                .split("::")
                .all(|part| !part.is_empty() && Self::is_static_constant_name(part))
    }

    fn resolve_static_const_set_owner(
        &mut self,
        class_name: &str,
        receiver: Option<&Node<'_>>,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        match receiver {
            None | Some(Node::SelfNode { .. }) => Some(class_name.to_string()),
            Some(receiver @ (Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. })) => {
                let raw = self.resolve_constant_path(receiver, parse_result);
                if raw == "Unknown" {
                    return None;
                }
                match self.resolve_constant_type_in_scope(&raw, class_name) {
                    Type::Singleton(owner) => Some(owner.to_string()),
                    _ => {
                        let absolute = raw.starts_with("::");
                        let owner = raw.trim_scope_prefix();
                        Some(self.resolve_constant_assignment_owner(class_name, owner, absolute))
                    }
                }
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_static_definition_receiver_owner(
        &mut self,
        class_name: &str,
        receiver: Option<&Node<'_>>,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        match receiver {
            None | Some(Node::SelfNode { .. }) => Some(class_name.to_string()),
            Some(receiver @ (Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. })) => {
                let raw = self.resolve_constant_path(receiver, parse_result);
                if raw == "Unknown" {
                    return None;
                }
                match self.resolve_constant_type_in_scope(&raw, class_name) {
                    Type::Singleton(owner) | Type::Class(owner) => Some(owner.to_string()),
                    _ => {
                        let absolute = raw.starts_with("::");
                        let owner = raw.trim_scope_prefix();
                        let owner =
                            self.resolve_constant_assignment_owner(class_name, owner, absolute);
                        self.ensure_class_available(&owner);
                        Self::is_real_class_data(&self.registry, &owner).then_some(owner)
                    }
                }
            }
            _ => None,
        }
    }

    fn resolve_static_definition_target(
        &mut self,
        class_name: &str,
        receiver: Option<&Node<'_>>,
        parse_result: &ParseResult<'_>,
    ) -> Option<StaticDefinitionTarget> {
        if let Some(receiver) = receiver
            && let Some(owner) =
                self.static_singleton_class_receiver_owner(class_name, receiver, parse_result)
        {
            return Some(StaticDefinitionTarget {
                owner,
                in_singleton_class: true,
            });
        }

        let owner =
            self.resolve_static_definition_receiver_owner(class_name, receiver, parse_result)?;
        Some(StaticDefinitionTarget {
            owner,
            in_singleton_class: false,
        })
    }

    pub(in crate::inference) fn static_singleton_class_receiver_owner(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        let call_node = receiver.as_call_node()?;
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if method_name != "singleton_class"
            || Self::call_has_arguments(&call_node)
            || call_node.block().is_some()
        {
            return None;
        }
        let nested_receiver = call_node.receiver();
        self.resolve_static_definition_receiver_owner(
            class_name,
            nested_receiver.as_ref(),
            parse_result,
        )
    }

    pub(in crate::inference) fn class_body_definition_target(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        default_in_singleton_class: bool,
    ) -> Option<StaticDefinitionTarget> {
        let receiver = call_node.receiver();
        if receiver
            .as_ref()
            .is_none_or(|node| matches!(node, Node::SelfNode { .. }))
        {
            return Some(StaticDefinitionTarget {
                owner: class_name.to_string(),
                in_singleton_class: default_in_singleton_class,
            });
        }

        let target =
            self.resolve_static_definition_target(class_name, receiver.as_ref(), parse_result)?;
        Some(target)
    }

    pub(in crate::inference) fn class_body_send_definition_target(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        default_in_singleton_class: bool,
    ) -> Option<StaticDefinitionTarget> {
        let receiver = call_node.receiver();
        if receiver
            .as_ref()
            .is_none_or(|node| matches!(node, Node::SelfNode { .. }))
        {
            return Some(StaticDefinitionTarget {
                owner: class_name.to_string(),
                in_singleton_class: default_in_singleton_class,
            });
        }

        if let Some(receiver) = receiver.as_ref()
            && let Some(owner) =
                self.static_singleton_class_receiver_owner(class_name, receiver, parse_result)
        {
            return Some(StaticDefinitionTarget {
                owner,
                in_singleton_class: true,
            });
        }

        let owner = self
            .resolve_static_definition_receiver_owner(class_name, receiver.as_ref(), parse_result)
            .or_else(|| {
                let receiver = receiver.as_ref().filter(|node| {
                    matches!(
                        node,
                        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                    )
                })?;
                let raw = self.resolve_constant_path(receiver, parse_result);
                if raw == "Unknown" {
                    return None;
                }
                let absolute = raw.starts_with("::");
                let owner = raw.trim_scope_prefix();
                Some(self.resolve_constant_assignment_owner(class_name, owner, absolute))
            })?;
        self.ensure_class_available(&owner);
        Some(StaticDefinitionTarget {
            owner,
            in_singleton_class: false,
        })
    }

    pub(in crate::inference) fn static_send_target_method_name(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<String> {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if !matches!(method_name.as_ref(), "send" | "public_send" | "__send__") {
            return None;
        }
        let args = call_node.arguments()?;
        let first_arg = args.arguments().iter().next()?;
        let target_methods =
            self.static_dispatch_names_from_arg(class_name, &first_arg, parse_result, scope)?;
        if target_methods.len() != 1 {
            return None;
        }
        target_methods.into_iter().next()
    }

    fn explicit_singleton_class_definition_target(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<StaticDefinitionTarget> {
        let receiver = call_node.receiver()?;
        let target =
            self.resolve_static_definition_target(class_name, Some(&receiver), parse_result)?;
        target.in_singleton_class.then_some(target)
    }

    /// `Foo.define_method(:name) { ... }` (public since Ruby 2.5) adds an instance method to `Foo`.
    pub(in crate::inference) fn collect_static_class_define_method(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) -> bool {
        if call_node.name().as_slice() != b"define_method" {
            return false;
        }
        let Some(receiver) = call_node.receiver() else {
            return false;
        };
        if !matches!(
            receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return false;
        }
        let Some(target) =
            self.resolve_static_definition_target(class_name, Some(&receiver), parse_result)
        else {
            return false;
        };
        if target.in_singleton_class {
            return false;
        }
        self.collect_define_method(&target.owner, call_node, parse_result, comments, false);
        true
    }

    pub(in crate::inference) fn collect_static_singleton_class_definition_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) -> bool {
        let Some(target) =
            self.explicit_singleton_class_definition_target(class_name, call_node, parse_result)
        else {
            return false;
        };

        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        match method_name.as_ref() {
            "attr_reader" | "attr_accessor" => {
                self.collect_attr_methods(
                    &target.owner,
                    call_node,
                    true,
                    method_name == "attr_accessor",
                    parse_result,
                    comments,
                    true,
                );
                true
            }
            "attr_writer" => {
                self.collect_attr_methods(
                    &target.owner,
                    call_node,
                    false,
                    true,
                    parse_result,
                    comments,
                    true,
                );
                true
            }
            "attr" => {
                self.collect_attr_methods(
                    &target.owner,
                    call_node,
                    true,
                    Self::attr_generates_writer(call_node),
                    parse_result,
                    comments,
                    true,
                );
                true
            }
            "alias_method" => {
                self.collect_alias_method(&target.owner, call_node, parse_result, true);
                true
            }
            "define_method" => {
                self.collect_define_method(&target.owner, call_node, parse_result, comments, true);
                true
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn dynamic_namespace_call_info<'b>(
        node: &Node<'b>,
        parse_result: &ParseResult<'b>,
    ) -> Option<(
        DynamicNamespaceKind,
        Option<String>,
        Option<ruby_prism::BlockNode<'b>>,
    )> {
        let Node::CallNode { .. } = node else {
            return None;
        };
        let call = node.as_call_node().expect("must be CallNode");
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        if method_name != "new" {
            return None;
        }

        let receiver = call.receiver()?;
        let kind = match Self::resolve_constant_path_static(&receiver, parse_result).as_str() {
            "Class" => DynamicNamespaceKind::Class,
            "Module" => DynamicNamespaceKind::Module,
            _ => return None,
        };

        let superclass = if kind == DynamicNamespaceKind::Class {
            Self::class_new_superclass_name(node, parse_result)
        } else {
            None
        };
        let block = call.block().and_then(|block| block.as_block_node());

        if kind == DynamicNamespaceKind::Module || block.is_some() || superclass.is_some() {
            Some((kind, superclass, block))
        } else {
            None
        }
    }

    fn class_new_has_explicit_superclass_argument(node: &Node<'_>) -> bool {
        node.as_call_node()
            .and_then(|call| call.arguments())
            .is_some_and(|arguments| arguments.arguments().iter().next().is_some())
    }

    pub(in crate::inference) fn collect_dynamic_namespace_constant(
        &mut self,
        class_name: &str,
        const_name: &str,
        value_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        class_body_scope: Scope,
    ) -> bool {
        let Some((kind, superclass, block)) =
            Self::dynamic_namespace_call_info(value_node, parse_result)
        else {
            return false;
        };
        let superclass_is_unknown = kind == DynamicNamespaceKind::Class
            && superclass.is_none()
            && Self::class_new_has_explicit_superclass_argument(value_node);

        let full_name = if class_name == "Object" {
            const_name.to_string()
        } else {
            crate::sym::join_scope(class_name, const_name)
        };
        self.record_definition(&full_name);
        let const_loc =
            offset_to_location(parse_result.source(), value_node.location().start_offset());
        self.registry
            .record_source_definition(&full_name, const_loc);
        if let Some(ref fp) = self.file_path {
            self.registry.set_file_path(&full_name, fp);
        }
        if kind == DynamicNamespaceKind::Module {
            self.registry.set_is_module(&full_name, true);
        }
        if let Some(superclass) = superclass {
            let absolute = superclass.starts_with("::");
            let superclass = self.resolve_constant_assignment_owner(
                class_name,
                superclass.trim_scope_prefix(),
                absolute,
            );
            self.record_reference(&superclass);
            self.set_source_superclass(&full_name, &superclass, superclass.starts_with("::"));
        } else if superclass_is_unknown {
            self.registry.mark_superclass_unknown(&full_name);
        }
        self.insert_class_body_constant(
            class_name,
            const_name,
            Type::Singleton(Sym::new(&full_name)),
        );

        if let Some(block) = block
            && let Some(body) = block.body()
        {
            let nesting = self
                .current_cref
                .clone()
                .unwrap_or_else(|| class_name.to_string());
            let prev_cref = self.current_cref.replace(nesting);
            self.collect_class_body_inner(
                &full_name,
                &body,
                parse_result,
                comments,
                ClassBodyCollectionOptions::new(false, class_body_scope),
            );
            self.current_cref = prev_cref;
        }

        true
    }

    fn call_has_arguments(call_node: &ruby_prism::CallNode<'_>) -> bool {
        call_node
            .arguments()
            .is_some_and(|args| args.arguments().iter().next().is_some())
    }

    pub(in crate::inference) fn attr_generates_writer(
        call_node: &ruby_prism::CallNode<'_>,
    ) -> bool {
        let Some(args) = call_node.arguments() else {
            return false;
        };
        let arg_list: Vec<_> = args.arguments().iter().collect();
        matches!(arg_list.as_slice(), [_, second] if matches!(second, Node::TrueNode { .. }))
    }

    pub(in crate::inference) fn static_eval_block_info<'b>(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'b>,
        parse_result: &ParseResult<'b>,
        in_singleton_class: bool,
        allow_implicit_receiver: bool,
    ) -> Option<(String, ruby_prism::BlockNode<'b>, bool)> {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if !matches!(
            method_name.as_ref(),
            "class_eval" | "module_eval" | "instance_eval"
        ) {
            return None;
        }
        if Self::call_has_arguments(call_node) {
            return None;
        }
        let block = call_node.block().and_then(|block| block.as_block_node())?;
        let receiver = call_node.receiver();
        let receiver_is_current_scope = receiver
            .as_ref()
            .is_none_or(|node| matches!(node, Node::SelfNode { .. }));
        if receiver_is_current_scope && !allow_implicit_receiver {
            return None;
        }
        let target =
            self.resolve_static_definition_target(class_name, receiver.as_ref(), parse_result)?;
        if target.in_singleton_class && method_name == "instance_eval" {
            return None;
        }
        let target_in_singleton_class = target.in_singleton_class
            || method_name == "instance_eval"
            || (receiver_is_current_scope && in_singleton_class);
        Some((target.owner, block, target_in_singleton_class))
    }

    pub(in crate::inference) fn collect_static_eval_block(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        options: StaticEvalCollectionOptions<'_>,
    ) -> bool {
        let Some((owner, block, target_in_singleton_class)) = self.static_eval_block_info(
            class_name,
            call_node,
            parse_result,
            options.in_singleton_class,
            options.allow_implicit_receiver,
        ) else {
            return false;
        };
        if let Some(body) = block.body() {
            self.collect_class_body_inner(
                &owner,
                &body,
                parse_result,
                comments,
                ClassBodyCollectionOptions::new(
                    target_in_singleton_class,
                    options.class_body_scope.fork_for_branch(),
                ),
            );
        }
        true
    }

    pub(in crate::inference) fn collect_static_define_singleton_method(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        in_singleton_class: bool,
        allow_implicit_receiver: bool,
    ) -> bool {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if method_name != "define_singleton_method" {
            return false;
        }
        let receiver = call_node.receiver();
        let receiver_is_current_scope = receiver
            .as_ref()
            .is_none_or(|node| matches!(node, Node::SelfNode { .. }));
        if receiver_is_current_scope && !allow_implicit_receiver {
            return false;
        }
        if in_singleton_class && receiver_is_current_scope {
            return false;
        }
        let Some(owner) = self.resolve_static_definition_receiver_owner(
            class_name,
            receiver.as_ref(),
            parse_result,
        ) else {
            return false;
        };
        self.collect_define_method(&owner, call_node, parse_result, comments, true);
        true
    }
}
