//! Calls on an explicit receiver with and without a block, by the kind of method.

use super::*;

impl<'a> InferenceEngine<'a> {
    /// A call with a block: precise results of known block methods, then the receiver's
    /// method with the block's parameter and return types.
    pub(in crate::inference) fn infer_receiver_block_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
        block_uses_rbs_signature: bool,
        first_pass_block_return: &mut Option<Type>,
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let wrap = |ty: Type| call.wrap(ty);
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

    /// A call without a block: folds and conversions, Array and Set methods, enumerators, and
    /// literal operations, then Active Record calculations and the RBS method without a block.
    pub(in crate::inference) fn infer_receiver_blockless_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
        call_kw_arg_types_for_generic: &HashMap<String, Type>,
    ) -> Option<Type> {
        let ReceiverCall {
            node,
            safe_nav_receiver_type,
            ..
        } = *call;
        let wrap = |ty: Type| call.wrap(ty);
        let call_node = node.as_call_node().expect("must be CallNode");
        let result = 'recv: {
            if let Some(result) =
                self.infer_receiver_conversion_call(call, method_name, call_arg_types_for_generic)
            {
                break 'recv result;
            }
            if let Some(result) =
                self.infer_receiver_array_call(call, method_name, call_arg_types_for_generic)
            {
                break 'recv result;
            }
            if let Some(result) =
                self.infer_receiver_enumerator_call(call, method_name, call_arg_types_for_generic)
            {
                break 'recv result;
            }
            if let Some(result) =
                self.infer_receiver_literal_call(call, method_name, call_arg_types_for_generic)
            {
                break 'recv result;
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

    /// Folds and conversions without a block (`inject`, `to_h`, `to_set`, Active Support),
    /// and regexp matches and `scan` on strings.
    fn infer_receiver_conversion_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let receiver = call_node.receiver().unwrap();
        let wrap = |ty: Type| call.wrap(ty);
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
            return None;
        };
        Some(result)
    }

    /// Array and Set methods without a block whose results follow from the receiver's shape:
    /// `product`, `zip`, permutations, `join`, `*`, `transpose`, `grep`, and set operations.
    fn infer_receiver_array_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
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
            return None;
        };
        Some(result)
    }

    /// Enumerators without a block: `step`, chains, lazy enumerators, slices,
    /// `each_slice`, `to_enum`, and `each_entry`.
    fn infer_receiver_enumerator_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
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
            return None;
        };
        Some(result)
    }

    /// Calls on literal strings and numbers folded to literal results: slicing, lines,
    /// `unpack`, repetition, and other literal operations.
    fn infer_receiver_literal_call(
        &mut self,
        call: &ReceiverCall<'_>,
        method_name: &str,
        call_arg_types_for_generic: &[Type],
    ) -> Option<Type> {
        let ReceiverCall {
            class_name,
            node,
            safe_nav_receiver_type,
            parse_result,
            scope,
            ..
        } = *call;
        let call_node = node.as_call_node().expect("must be CallNode");
        let wrap = |ty: Type| call.wrap(ty);
        let result = 'recv: {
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
            return None;
        };
        Some(result)
    }
}
