//! Local, instance, class, and global variables, and regexp match references.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_back_reference_read_node(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Type {
        let loc = node.location();
        let name =
            String::from_utf8_lossy(&parse_result.source()[loc.start_offset()..loc.end_offset()])
                .into_owned();
        self.current_global_variable_type(&name)
            .unwrap_or_else(Self::nilable_string_type)
    }

    pub(in crate::inference) fn infer_numbered_reference_read_node(
        &mut self,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let number = node
            .as_numbered_reference_read_node()
            .map_or(0, |reference| reference.number());
        let offset = node.location().start_offset();
        let block_captures = self
            .regexp_block_captures
            .iter()
            .filter(|(start, end, _)| *start <= offset && offset < *end)
            .min_by_key(|(start, end, _)| end - start)
            .map(|(_, _, mask)| *mask);
        let (matched, required) = match block_captures {
            Some(Some(mask)) => (true, mask),
            Some(None) => (false, 0),
            None => (scope.regexp_match_captures, scope.regexp_required_captures),
        };
        if matched && (1..=64).contains(&number) && required & (1 << (number - 1)) != 0 {
            Type::String
        } else if matched {
            Self::nilable_string_type()
        } else {
            Type::Untyped
        }
    }

    pub(in crate::inference) fn infer_local_variable_read_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let read_node = node
            .as_local_variable_read_node()
            .expect("must be LocalVariableReadNode");
        let var_name = String::from_utf8_lossy(read_node.name().as_slice()).to_string();
        let ty = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: var_name.clone(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        if let Some(loc) = scope.definition_location(&var_name) {
            self.push_source_definition_snapshot(
                node.location().start_offset(),
                node.location().end_offset(),
                loc,
            );
        }
        ty
    }

    pub(in crate::inference) fn infer_it_local_variable_read_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let ty = if self.supports_it_parameter() {
            scope.get("it").cloned().unwrap_or(Type::Untyped)
        } else {
            Type::Untyped
        };
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: "it".to_string(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        if let Some(loc) = scope.definition_location("it") {
            self.push_source_definition_snapshot(
                node.location().start_offset(),
                node.location().end_offset(),
                loc,
            );
        }
        ty
    }

    pub(in crate::inference) fn infer_local_variable_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_local_variable_write_node()
            .expect("must be LocalVariableWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &value_type);
        value_type
    }

    pub(in crate::inference) fn infer_instance_variable_read_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let read_node = node
            .as_instance_variable_read_node()
            .expect("must be InstanceVariableReadNode");
        let ivar_name = String::from_utf8_lossy(read_node.name().as_slice()).to_string();
        let settled_ivar = self
            .read_settled_ivars
            .then(|| self.registry.lookup_ivar_type(class_name, &ivar_name))
            .flatten()
            .filter(|ty| !scope.singleton_dispatch && Self::is_concrete(ty))
            .map(Type::widen_tuple_to_array);
        let result = if let Some(fact) = scope.self_facts.get(&ivar_name) {
            fact.clone()
        } else if let Some(settled_ivar) = settled_ivar {
            settled_ivar
        } else if scope.singleton_dispatch {
            self.singleton_ivars
                .get(&(class_name.to_string(), ivar_name.clone()))
                .map(|types| Type::from_type_vec_preserve_untyped(types.clone()))
                .or_else(|| {
                    self.registry
                        .lookup_singleton_ivar_type(class_name, &ivar_name)
                })
                .unwrap_or_else(|| Type::IvarRef(Sym::new(&ivar_name)))
        } else {
            Type::IvarRef(Sym::new(&ivar_name))
        };
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: ivar_name.clone(),
            target: HoverTarget::Value(result.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        result
    }

    pub(in crate::inference) fn infer_instance_variable_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_instance_variable_write_node()
            .expect("must be InstanceVariableWriteNode");
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &value_type);
        value_type
    }

    pub(in crate::inference) fn infer_local_variable_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_local_variable_or_write_node()
            .expect("must be LocalVariableOrWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let existing = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
        let result = Self::infer_or_write_result(&existing, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &result);
        result
    }

    pub(in crate::inference) fn infer_local_variable_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_local_variable_and_write_node()
            .expect("must be LocalVariableAndWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let current_type = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let result = Self::infer_and_write_result(&current_type, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &result);
        result
    }

    pub(in crate::inference) fn infer_local_variable_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_local_variable_operator_write_node()
            .expect("must be LocalVariableOperatorWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let current_type = scope.get(&var_name).cloned().unwrap_or(Type::Untyped);
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let result = self.infer_operator_write_result(&current_type, &operator_name, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &result);
        result
    }

    pub(in crate::inference) fn infer_instance_variable_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_instance_variable_operator_write_node()
            .expect("must be InstanceVariableOperatorWriteNode");
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let current_type = self
            .current_ivar_type(class_name, scope, &ivar_name)
            .unwrap_or(Type::Untyped);
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let result = self.infer_operator_write_result(&current_type, &operator_name, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &result);
        result
    }

    pub(in crate::inference) fn infer_instance_variable_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_instance_variable_or_write_node()
            .expect("must be InstanceVariableOrWriteNode");
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let resolved = self
            .current_ivar_type(class_name, scope, &ivar_name)
            .unwrap_or(Type::Nil);
        let resolved = Self::infer_or_write_result(&resolved, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &resolved);
        resolved
    }

    pub(in crate::inference) fn infer_instance_variable_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_instance_variable_and_write_node()
            .expect("must be InstanceVariableAndWriteNode");
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let resolved = self
            .current_ivar_type(class_name, scope, &ivar_name)
            .unwrap_or(Type::Nil);
        let resolved = Self::infer_and_write_result(&resolved, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &resolved);
        resolved
    }

    pub(in crate::inference) fn infer_class_variable_read_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let read = node
            .as_class_variable_read_node()
            .expect("must be ClassVariableReadNode");
        let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
        let ty = self
            .current_class_variable_type(class_name, &name)
            .unwrap_or(Type::Untyped);
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: name.clone(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        ty
    }

    pub(in crate::inference) fn infer_class_variable_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_class_variable_write_node()
            .expect("must be ClassVariableWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let value_ty = self.infer_node_type(class_name, &write.value(), parse_result, scope);
        self.record_class_variable(class_name, &name, value_ty.clone());
        self.push_variable_write_hover(class_name, scope, node, &name, &value_ty);
        value_ty
    }

    pub(in crate::inference) fn infer_class_variable_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_class_variable_or_write_node()
            .expect("must be ClassVariableOrWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let value_ty = self.infer_node_type(class_name, &write.value(), parse_result, scope);
        self.record_class_variable(class_name, &name, value_ty.clone());
        let existing = self
            .current_class_variable_type(class_name, &name)
            .unwrap_or(Type::Nil);
        let result = Self::infer_or_write_result(&existing, &value_ty);
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
        result
    }

    pub(in crate::inference) fn infer_class_variable_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_class_variable_and_write_node()
            .expect("must be ClassVariableAndWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let value_ty = self.infer_node_type(class_name, &write.value(), parse_result, scope);
        self.record_class_variable(class_name, &name, value_ty.clone());
        let existing = self
            .current_class_variable_type(class_name, &name)
            .unwrap_or(Type::Nil);
        let result = Self::infer_and_write_result(&existing, &value_ty);
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
        result
    }

    pub(in crate::inference) fn infer_class_variable_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_class_variable_operator_write_node()
            .expect("must be ClassVariableOperatorWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let value_ty = self.infer_node_type(class_name, &write.value(), parse_result, scope);
        let operator_name = self.operator_name_from_range(
            parse_result,
            write.binary_operator_loc().start_offset(),
            write.binary_operator_loc().end_offset(),
        );
        let current_ty = self
            .current_class_variable_type(class_name, &name)
            .unwrap_or(Type::Untyped);
        let result_ty = self.infer_operator_write_result(&current_ty, &operator_name, &value_ty);
        self.record_class_variable(class_name, &name, result_ty.clone());
        self.push_variable_write_hover(class_name, scope, node, &name, &result_ty);
        result_ty
    }

    pub(in crate::inference) fn infer_global_variable_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_global_variable_write_node()
            .expect("must be GlobalVariableWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write.value(),
            "assign",
            None,
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
        result
    }

    pub(in crate::inference) fn infer_global_variable_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_global_variable_or_write_node()
            .expect("must be GlobalVariableOrWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write.value(),
            "or",
            None,
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
        result
    }

    pub(in crate::inference) fn infer_global_variable_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_global_variable_and_write_node()
            .expect("must be GlobalVariableAndWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write.value(),
            "and",
            None,
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
        result
    }

    pub(in crate::inference) fn infer_global_variable_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write = node
            .as_global_variable_operator_write_node()
            .expect("must be GlobalVariableOperatorWriteNode");
        let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
        let operator_name = self.operator_name_from_range(
            parse_result,
            write.binary_operator_loc().start_offset(),
            write.binary_operator_loc().end_offset(),
        );
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write.value(),
            "operator",
            Some(&operator_name),
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
        result
    }

    pub(in crate::inference) fn infer_global_variable_read_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let read = node
            .as_global_variable_read_node()
            .expect("must be GlobalVariableReadNode");
        let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
        let ty = self.current_global_variable_type(&name).unwrap_or_else(|| {
            match name.as_str() {
                "$0" | "$PROGRAM_NAME" => Type::String,
                // A read that has neither a method-local flow value nor a registry program-wide value yet becomes a deferred ref, and picks up a write from elsewhere via the later global resolution (an order-independent cross-method read).
                _ => Type::GlobalVariableRef(Sym::new(&name)),
            }
        });
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: name.clone(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        ty
    }
}
