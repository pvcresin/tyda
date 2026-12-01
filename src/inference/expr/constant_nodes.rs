//! Constant reads and writes, including paths and operator writes.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_constant_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_operator_write_node()
            .expect("must be ConstantOperatorWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        let result = self.infer_constant_name_write_result(
            class_name,
            &const_name,
            &write_node.value(),
            "operator",
            Some(&operator_name),
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        );
        let start = node.location().start_offset();
        let end = start + const_name.len();
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end,
            name: const_name,
            target: HoverTarget::Value(result.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        result
    }

    pub(in crate::inference) fn infer_constant_read_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> Type {
        let const_node = node
            .as_constant_read_node()
            .expect("must be ConstantReadNode");
        let name = String::from_utf8_lossy(const_node.name().as_slice()).to_string();
        let ty = self.resolve_constant_type_in_scope(&name, class_name);
        if ty == Type::Untyped || self.pending_constant_names.contains(&name) {
            self.unresolved_constant_reads += 1;
        }
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: name.clone(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        self.push_constant_definition_snapshot(
            node.location().start_offset(),
            node.location().end_offset(),
            &name,
            class_name,
            &ty,
        );
        ty
    }

    pub(in crate::inference) fn infer_constant_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_write_node()
            .expect("must be ConstantWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let value_type = self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
        let alias =
            self.constant_write_alias(class_name, &write_node.value(), &value_type, parse_result);
        self.set_constant_value(
            class_name,
            &const_name,
            value_type.clone(),
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            alias,
        );
        self.push_hover_snapshot(HoverSnapshot {
            start: write_node.location().start_offset(),
            end: write_node.location().start_offset() + write_node.name().as_slice().len(),
            name: String::from_utf8_lossy(write_node.name().as_slice()).to_string(),
            target: HoverTarget::Value(value_type.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
        self.push_source_definition_snapshot(
            write_node.location().start_offset(),
            write_node.location().start_offset() + write_node.name().as_slice().len(),
            offset_to_location(parse_result.source(), write_node.location().start_offset()),
        );
        value_type
    }

    pub(in crate::inference) fn infer_constant_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_or_write_node()
            .expect("must be ConstantOrWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        self.infer_constant_name_write_result(
            class_name,
            &const_name,
            &write_node.value(),
            "or",
            None,
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_constant_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_and_write_node()
            .expect("must be ConstantAndWriteNode");
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        self.infer_constant_name_write_result(
            class_name,
            &const_name,
            &write_node.value(),
            "and",
            None,
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_constant_path_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_path_write_node()
            .expect("must be ConstantPathWriteNode");
        let target = write_node.target().as_node();
        let path = self
            .resolve_self_class_const_path(&target, class_name, scope)
            .unwrap_or_else(|| self.resolve_constant_path(&target, parse_result));
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "assign",
            None,
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_constant_path_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_path_or_write_node()
            .expect("must be ConstantPathOrWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "or",
            None,
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_constant_path_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_path_and_write_node()
            .expect("must be ConstantPathAndWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "and",
            None,
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_constant_path_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_constant_path_operator_write_node()
            .expect("must be ConstantPathOperatorWriteNode");
        let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        self.infer_constant_path_write_result(
            class_name,
            &path,
            &write_node.value(),
            "operator",
            Some(&operator_name),
            Some(offset_to_location(
                parse_result.source(),
                write_node.location().start_offset(),
            )),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_constant_path_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        // `self.class::CONST` has an unresolvable raw path ("Unknown"), but inside an instance method `self.class` is effectively the current class — so rewrite the path to `<class_name>::CONST`.
        let path = self
            .resolve_self_class_const_path(node, class_name, scope)
            .unwrap_or_else(|| self.resolve_constant_path(node, parse_result));
        let ty = self.resolve_constant_type_in_scope(&path, class_name);
        self.push_constant_path_hover_snapshots(node, &path, class_name, &ty, parse_result, scope);
        self.push_constant_path_definition_snapshots(node, &path, class_name, &ty, parse_result);
        ty
    }
}
