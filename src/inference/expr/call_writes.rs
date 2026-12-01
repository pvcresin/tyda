//! Operator and conditional writes through a call or an index (`a.b += 1`, `h[k] ||= v`).

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_call_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_call_or_write_node()
            .expect("must be CallOrWriteNode");
        let read_name = String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
        self.infer_call_write_result(
            class_name,
            write_node.receiver(),
            &read_name,
            &write_node.value(),
            "or",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_call_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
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
        )
    }

    pub(in crate::inference) fn infer_call_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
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
        )
    }

    pub(in crate::inference) fn infer_index_or_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_index_or_write_node()
            .expect("must be IndexOrWriteNode");
        self.infer_index_write_result(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            &write_node.value(),
            "or",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_index_and_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_index_and_write_node()
            .expect("must be IndexAndWriteNode");
        self.infer_index_write_result(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            &write_node.value(),
            "and",
            None,
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        )
    }

    pub(in crate::inference) fn infer_index_operator_write_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let write_node = node
            .as_index_operator_write_node()
            .expect("must be IndexOperatorWriteNode");
        let operator_name = self.operator_name_from_range(
            parse_result,
            write_node.binary_operator_loc().start_offset(),
            write_node.binary_operator_loc().end_offset(),
        );
        self.infer_index_write_result(
            class_name,
            write_node.receiver(),
            write_node.arguments(),
            &write_node.value(),
            "operator",
            Some(&operator_name),
            write_node.is_safe_navigation(),
            parse_result,
            scope,
        )
    }
}
