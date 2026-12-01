//! Statements that write a variable, a constant, or through a call or an index, and update the scope.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn process_instance_variable_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_instance_variable_write_node()
            .expect("must be InstanceVariableWriteNode");
        let value_type = self.infer_node_type(class_name, node, parse_result, scope);
        self.record_assigned_short_circuit_control(
            class_name,
            &write_node.value(),
            parse_result,
            scope,
        );
        self.record_ivar_write(class_name, &write_node, value_type, scope);
    }

    pub(in crate::inference) fn process_local_variable_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_local_variable_or_write_node()
            .expect("must be LocalVariableOrWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let existing = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
        let result_type = Self::infer_or_write_result(&existing, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &result_type);
        scope.set(&var_name, result_type);
    }

    pub(in crate::inference) fn process_local_variable_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_local_variable_and_write_node()
            .expect("must be LocalVariableAndWriteNode");
        let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let current_type = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let result_type = Self::infer_and_write_result(&current_type, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &result_type);
        scope.set(&var_name, result_type);
    }

    pub(in crate::inference) fn process_local_variable_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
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
        let result_type =
            self.infer_operator_write_result(&current_type, &operator_name, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &var_name, &result_type);
        scope.set(&var_name, result_type);
    }

    pub(in crate::inference) fn process_instance_variable_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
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
        let result_type =
            self.infer_operator_write_result(&current_type, &operator_name, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &result_type);
        scope.invalidate_self_facts_for_ivar_write(&ivar_name);
        if Self::can_track_ivar_write_locally(&write_node.value(), &result_type) {
            scope.set_self_fact(&ivar_name, result_type.clone());
        }
        if scope.singleton_dispatch {
            self.record_singleton_ivar(class_name, &ivar_name, result_type);
        } else {
            let result_type = Self::ivar_value_outside_initialize(scope, result_type);
            self.registry
                .add_ivar_type(class_name, &ivar_name, result_type);
        }
    }

    pub(in crate::inference) fn process_constant_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_or_write_node()
            .expect("must be ConstantOrWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_name_write_result(
            class_name,
            &const_name,
            &write_node.value(),
            "or",
            None,
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_constant_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_and_write_node()
            .expect("must be ConstantAndWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_name_write_result(
            class_name,
            &const_name,
            &write_node.value(),
            "and",
            None,
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_constant_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_operator_write_node()
            .expect("must be ConstantOperatorWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_name_write_result(
            class_name,
            &const_name,
            &write_node.value(),
            "operator",
            Some(&operator_name),
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_constant_path_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_path_write_node()
            .expect("must be ConstantPathWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "assign",
            None,
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_constant_path_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_path_or_write_node()
            .expect("must be ConstantPathOrWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "or",
            None,
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_constant_path_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_path_and_write_node()
            .expect("must be ConstantPathAndWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "and",
            None,
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_constant_path_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_path_operator_write_node()
            .expect("must be ConstantPathOperatorWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "operator",
            Some(&operator_name),
            loc,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_instance_variable_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_instance_variable_or_write_node()
            .expect("must be InstanceVariableOrWriteNode");
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let current_type = self
            .current_ivar_type(class_name, scope, &ivar_name)
            .unwrap_or(Type::Nil);
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let result_type = Self::infer_or_write_result(&current_type, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &result_type);
        scope.invalidate_self_facts_for_ivar_write(&ivar_name);
        if Self::can_track_ivar_write_locally(&write_node.value(), &result_type) {
            scope.set_self_fact(&ivar_name, result_type.clone());
        }
        if scope.singleton_dispatch {
            self.record_singleton_ivar(class_name, &ivar_name, result_type);
        } else {
            let result_type = Self::ivar_value_outside_initialize(scope, result_type);
            self.registry
                .add_ivar_type(class_name, &ivar_name, result_type);
        }
    }

    pub(in crate::inference) fn process_instance_variable_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_instance_variable_and_write_node()
            .expect("must be InstanceVariableAndWriteNode");
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let current_type = self
            .current_ivar_type(class_name, scope, &ivar_name)
            .unwrap_or(Type::Nil);
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let result_type = Self::infer_and_write_result(&current_type, &value_type);
        self.push_variable_write_hover(class_name, scope, node, &ivar_name, &result_type);
        scope.invalidate_self_facts_for_ivar_write(&ivar_name);
        if Self::can_track_ivar_write_locally(&write_node.value(), &result_type) {
            scope.set_self_fact(&ivar_name, result_type.clone());
        }
        if scope.singleton_dispatch {
            self.record_singleton_ivar(class_name, &ivar_name, result_type);
        } else {
            let result_type = Self::ivar_value_outside_initialize(scope, result_type);
            self.registry
                .add_ivar_type(class_name, &ivar_name, result_type);
        }
    }

    pub(in crate::inference) fn process_global_variable_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_global_variable_write_node()
            .expect("must be GlobalVariableWriteNode");
        let name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write_node.value(),
            "assign",
            None,
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
    }

    pub(in crate::inference) fn process_global_variable_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_global_variable_or_write_node()
            .expect("must be GlobalVariableOrWriteNode");
        let name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write_node.value(),
            "or",
            None,
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
    }

    pub(in crate::inference) fn process_global_variable_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_global_variable_and_write_node()
            .expect("must be GlobalVariableAndWriteNode");
        let name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write_node.value(),
            "and",
            None,
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
    }

    pub(in crate::inference) fn process_global_variable_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_global_variable_operator_write_node()
            .expect("must be GlobalVariableOperatorWriteNode");
        let name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let result = self.infer_global_write_result(
            class_name,
            &name,
            &write_node.value(),
            "operator",
            Some(&operator_name),
            parse_result,
            scope,
        );
        self.push_variable_write_hover(class_name, scope, node, &name, &result);
    }

    pub(in crate::inference) fn process_constant_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_constant_write_node()
            .expect("must be ConstantWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, node, parse_result, scope);
        let loc = Some(offset_to_location(
            parse_result.source(),
            write_node.location().start_offset(),
        ));
        let alias =
            self.constant_write_alias(class_name, &write_node.value(), &value_type, parse_result);
        self.set_constant_value(class_name, &const_name, value_type, loc, alias);
    }

    pub(in crate::inference) fn process_match_required_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let match_node = node
            .as_match_required_node()
            .expect("must be MatchRequiredNode");
        let subject_type =
            self.infer_node_type(class_name, &match_node.value(), parse_result, scope);
        let narrowed = self.extract_pattern_narrowing(
            class_name,
            &match_node.pattern(),
            parse_result,
            Some(&subject_type),
            scope,
        );
        let binding_type = Self::pattern_binding_type(Some(&subject_type), narrowed.as_ref());
        self.bind_pattern_locals(&match_node.pattern(), &binding_type, scope);
        if let Some(NarrowSubject::Local(name)) =
            Self::extract_narrow_subject_in_scope(&match_node.value(), scope)
            && let Some(subject_type) = scope
                .get(&name)
                .map(|ty| self.resolve_narrowing_input_type(class_name, scope, ty))
            && let Some((Some(matched_type), _)) = self.partition_case_pattern(
                class_name,
                &match_node.pattern(),
                Some(&subject_type),
                scope,
            )
        {
            scope.set(&name, matched_type);
        }
    }

    pub(in crate::inference) fn process_match_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let match_node = node.as_match_write_node().expect("must be MatchWriteNode");
        let _ = self.infer_node_type(
            class_name,
            &match_node.call().as_node(),
            parse_result,
            scope,
        );
        for target in match_node.targets().iter() {
            self.assign_multi_target(
                class_name,
                &target,
                Self::nilable_string_type(),
                parse_result,
                scope,
            );
        }
    }

    pub(in crate::inference) fn process_call_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_call_or_write_node()
            .expect("must be CallOrWriteNode");
        let read_name = String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
        let result_type = self.infer_call_write_result(
            class_name,
            write_node.receiver(),
            &read_name,
            &write_node.value(),
            "or",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        );
        // `uri.query ||= ""` leaves the reader truthy until something changes it.
        if !write_node.is_safe_navigation()
            && let Some(receiver) = write_node.receiver()
            && let Some(local) = receiver.as_local_variable_read_node()
            && let Some(truthy) = Self::truthy_only(&result_type)
            && self.is_attribute_reader_call(class_name, &receiver, &read_name, parse_result, scope)
        {
            let key = format!(
                "{}.{}",
                String::from_utf8_lossy(local.name().as_slice()),
                read_name
            );
            scope.set_self_fact(&key, truthy);
        }
    }

    pub(in crate::inference) fn process_call_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_call_and_write_node()
            .expect("must be CallAndWriteNode");
        let read_name = String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
        self.infer_call_write_result(
            class_name,
            write_node.receiver(),
            &read_name,
            &write_node.value(),
            "and",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_call_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_call_operator_write_node()
            .expect("must be CallOperatorWriteNode");
        let read_name = String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        self.infer_call_write_result(
            class_name,
            write_node.receiver(),
            &read_name,
            &write_node.value(),
            "operator",
            Some(&operator_name),
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_index_or_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_index_or_write_node()
            .expect("must be IndexOrWriteNode");
        let result_type = self.infer_index_write_result(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            &write_node.value(),
            "or",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        );
        if let (Some(receiver), Some(arguments)) = (write_node.receiver(), write_node.arguments())
            && let Some(key_node) = arguments.arguments().iter().next()
        {
            let receiver = Self::unwrap_index_write_receiver(receiver);
            self.mark_initialized_record_key(class_name, &receiver, &key_node, parse_result, scope);
            self.record_hash_key_write(class_name, &receiver, &key_node, parse_result, scope);
        }
        self.apply_index_write_side_effect(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            result_type,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_index_and_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_index_and_write_node()
            .expect("must be IndexAndWriteNode");
        let result_type = self.infer_index_write_result(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            &write_node.value(),
            "and",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        );
        self.apply_index_write_side_effect(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            result_type,
            parse_result,
            scope,
        );
    }

    pub(in crate::inference) fn process_index_operator_write_statement(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let write_node = node
            .as_index_operator_write_node()
            .expect("must be IndexOperatorWriteNode");
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let result_type = self.infer_index_write_result(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            &write_node.value(),
            "operator",
            Some(&operator_name),
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        );
        if let (Some(receiver), Some(arguments)) = (write_node.receiver(), write_node.arguments())
            && let Some(key_node) = arguments.arguments().iter().next()
        {
            self.record_hash_key_write(
                class_name,
                &Self::unwrap_index_write_receiver(receiver),
                &key_node,
                parse_result,
                scope,
            );
        }
        self.apply_index_write_side_effect(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            result_type,
            parse_result,
            scope,
        );
    }
}
