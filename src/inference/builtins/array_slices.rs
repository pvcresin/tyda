//! Array slicing and filling with static indices.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_array_fill_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::is_array_like_type(receiver_type) {
            return None;
        }

        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        let (selector_nodes, value_type) =
            if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
                let index_type = self.array_fill_index_param_type(
                    class_name,
                    receiver_type,
                    &arg_nodes,
                    parse_result,
                    scope,
                );
                let (block_return, _, _) = self.infer_block_return_with_scope_and_param_types(
                    class_name,
                    &block,
                    &[index_type],
                    parse_result,
                    scope,
                );
                (arg_nodes.as_slice(), block_return)
            } else {
                let [value_node, selector_nodes @ ..] = arg_nodes.as_slice() else {
                    return None;
                };
                (
                    selector_nodes,
                    self.infer_node_type(class_name, value_node, parse_result, scope),
                )
            };

        let selected_indices = self.array_fill_static_indices(
            class_name,
            receiver_type,
            selector_nodes,
            parse_result,
            scope,
        );
        Some(Self::array_fill_receiver_type(
            receiver_type,
            selected_indices.as_deref(),
            selector_nodes.is_empty(),
            &value_type,
        ))
    }

    fn array_fill_index_param_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        selector_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let indexes = self.array_fill_static_indices(
            class_name,
            receiver_type,
            selector_nodes,
            parse_result,
            scope,
        );
        let Some(indexes) = indexes.filter(|indexes| !indexes.is_empty()) else {
            return Type::Integer;
        };
        Type::from_type_vec_preserve_untyped(
            indexes
                .into_iter()
                .filter_map(|index| i64::try_from(index).ok())
                .map(Type::LiteralInteger)
                .collect(),
        )
    }

    fn array_fill_static_indices(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        selector_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<usize>> {
        let len = Self::static_array_len(receiver_type)?;
        match selector_nodes {
            [] => Some((0..len).collect()),
            [range_node] if range_node.as_range_node().is_some() => self
                .static_integer_range_indices(
                    class_name,
                    range_node,
                    len,
                    true,
                    parse_result,
                    scope,
                ),
            [start_node] => {
                let start =
                    self.literal_integer_from_node(class_name, start_node, parse_result, scope)?;
                let start = Self::fill_start_index(start, len)?;
                if start > len {
                    Some(Vec::new())
                } else {
                    Some((start..len).collect())
                }
            }
            [start_node, length_node] => {
                let start =
                    self.literal_integer_from_node(class_name, start_node, parse_result, scope)?;
                let length =
                    self.literal_integer_from_node(class_name, length_node, parse_result, scope)?;
                if length <= 0 {
                    return Some(Vec::new());
                }
                let start = Self::fill_start_index(start, len)?;
                let length = usize::try_from(length).ok()?;
                Some((start..start.saturating_add(length)).collect())
            }
            _ => None,
        }
    }

    fn array_fill_receiver_type(
        receiver_type: &Type,
        selected_indices: Option<&[usize]>,
        fills_all: bool,
        value_type: &Type,
    ) -> Type {
        match receiver_type {
            Type::Tuple(elems) => {
                if let Some(indices) = selected_indices {
                    return Self::apply_array_fill_to_tuple(elems, indices, value_type);
                }
                if fills_all {
                    return Type::Tuple(vec![value_type.clone(); elems.len()]);
                }
                let elem_type =
                    Self::extract_element_type(receiver_type).union_with(value_type.clone());
                Type::Array(Some(Box::new(elem_type)))
            }
            Type::Array(_) => {
                let elem_type = if fills_all {
                    value_type.clone()
                } else {
                    Self::extract_element_type(receiver_type).union_with(value_type.clone())
                };
                Type::Array(Some(Box::new(elem_type)))
            }
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| {
                        Self::array_fill_receiver_type(
                            part,
                            selected_indices,
                            fills_all,
                            value_type,
                        )
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn apply_array_fill_to_tuple(elems: &[Type], indices: &[usize], value_type: &Type) -> Type {
        let mut updated = elems.to_vec();
        for index in indices {
            while updated.len() < *index {
                updated.push(Type::Nil);
            }
            if *index == updated.len() {
                updated.push(value_type.clone());
            } else if let Some(slot) = updated.get_mut(*index) {
                *slot = value_type.clone();
            }
        }
        Type::Tuple(updated)
    }

    fn fill_start_index(start: i64, len: usize) -> Option<usize> {
        if start < 0 {
            let len = i64::try_from(len).ok()?;
            usize::try_from((len + start).max(0)).ok()
        } else {
            usize::try_from(start).ok()
        }
    }

    pub(in crate::inference) fn array_slice_bang_result(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => {
                match self.static_array_slice_selection(
                    class_name,
                    arg_nodes,
                    elems.len(),
                    parse_result,
                    scope,
                ) {
                    Some(StaticArraySliceSelection::Element(Some(index))) => {
                        Some(elems.get(index).cloned().unwrap_or(Type::Nil))
                    }
                    Some(StaticArraySliceSelection::Element(None)) => Some(Type::Nil),
                    Some(StaticArraySliceSelection::Many(Some(indices))) => Some(Type::Tuple(
                        indices
                            .into_iter()
                            .filter_map(|index| elems.get(index).cloned())
                            .collect(),
                    )),
                    Some(StaticArraySliceSelection::Many(None)) => Some(Type::Nil),
                    None => Self::array_slice_bang_dynamic_result(receiver_type, arg_nodes),
                }
            }
            Type::Array(_) => Self::array_slice_bang_dynamic_result(receiver_type, arg_nodes),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        self.array_slice_bang_result(
                            class_name,
                            part,
                            arg_nodes,
                            parse_result,
                            scope,
                        )
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn array_slice_bang_receiver_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => {
                match self.static_array_slice_selection(
                    class_name,
                    arg_nodes,
                    elems.len(),
                    parse_result,
                    scope,
                ) {
                    Some(StaticArraySliceSelection::Element(Some(index))) => {
                        Some(Self::remove_tuple_indices(elems, &[index]))
                    }
                    Some(StaticArraySliceSelection::Many(Some(indices))) => {
                        Some(Self::remove_tuple_indices(elems, &indices))
                    }
                    Some(_) => Some(receiver_type.clone()),
                    None => Some(Self::rebuild_array_with_elem(
                        receiver_type,
                        &Self::extract_element_type(receiver_type),
                    )),
                }
            }
            Type::Array(Some(inner)) => Some(Type::Array(Some(inner.clone()))),
            Type::Array(None) => Some(Type::Array(None)),
            Type::Union(parts) => Some(Self::union_preserving_array_variants(
                parts
                    .iter()
                    .filter_map(|part| {
                        self.array_slice_bang_receiver_type(
                            class_name,
                            part,
                            arg_nodes,
                            parse_result,
                            scope,
                        )
                    })
                    .collect(),
            )),
            _ => None,
        }
    }

    fn array_slice_bang_dynamic_result(
        receiver_type: &Type,
        arg_nodes: &[Node<'_>],
    ) -> Option<Type> {
        let elem_type = Self::extract_element_type(receiver_type);
        match arg_nodes {
            [single] if single.as_range_node().is_none() => Some(elem_type.union_with(Type::Nil)),
            [range] if range.as_range_node().is_some() => {
                Some(Type::Array(Some(Box::new(elem_type))).union_with(Type::Nil))
            }
            [_, _] => Some(Type::Array(Some(Box::new(elem_type))).union_with(Type::Nil)),
            _ => None,
        }
    }

    pub(in crate::inference) fn static_array_slice_selection(
        &mut self,
        class_name: &str,
        arg_nodes: &[Node<'_>],
        len: usize,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<StaticArraySliceSelection> {
        match arg_nodes {
            [range_node] if range_node.as_range_node().is_some() => self
                .static_array_range_slice_indices(class_name, range_node, len, parse_result, scope)
                .map(StaticArraySliceSelection::Many),
            [index_node] => {
                let index =
                    self.literal_integer_from_node(class_name, index_node, parse_result, scope)?;
                Some(StaticArraySliceSelection::Element(Self::tuple_fetch_index(
                    &Type::LiteralInteger(index),
                    len,
                )))
            }
            [start_node, length_node] => {
                let start =
                    self.literal_integer_from_node(class_name, start_node, parse_result, scope)?;
                let length =
                    self.literal_integer_from_node(class_name, length_node, parse_result, scope)?;
                Some(StaticArraySliceSelection::Many(
                    Self::static_slice_start_length_indices(start, length, len),
                ))
            }
            _ => None,
        }
    }

    fn static_array_range_slice_indices(
        &mut self,
        class_name: &str,
        range_node: &Node<'_>,
        len: usize,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Option<Vec<usize>>> {
        let range = range_node.as_range_node()?;
        let start = if let Some(left) = range
            .left()
            .filter(|left| !matches!(left, Node::ErrorRecoveryNode { .. }))
        {
            let start = self.literal_integer_from_node(class_name, &left, parse_result, scope)?;
            let Some(start) = Self::slice_start_index(start, len) else {
                return Some(None);
            };
            start
        } else {
            0
        };
        let mut end = if let Some(right) = range
            .right()
            .filter(|right| !matches!(right, Node::ErrorRecoveryNode { .. }))
        {
            let end = self.literal_integer_from_node(class_name, &right, parse_result, scope)?;
            if end < 0
                && i64::try_from(len)
                    .ok()?
                    .checked_add(end)
                    .is_some_and(|idx| idx < 0)
            {
                return Some(Some(Vec::new()));
            }
            let Some(end) = Self::range_end_index(end, len) else {
                return Some(None);
            };
            end
        } else if len == 0 {
            0
        } else {
            len - 1
        };
        if range.is_exclude_end() {
            if end == 0 {
                return Some(Some(Vec::new()));
            }
            end -= 1;
        }
        if start > len {
            return Some(None);
        }
        if start == len || len == 0 || end < start {
            return Some(Some(Vec::new()));
        }
        Some(Some((start..=end.min(len.saturating_sub(1))).collect()))
    }

    fn static_slice_start_length_indices(
        start: i64,
        length: i64,
        len: usize,
    ) -> Option<Vec<usize>> {
        if length < 0 {
            return None;
        }
        let start = Self::slice_start_index(start, len)?;
        if start > len {
            return None;
        }
        let length = usize::try_from(length).ok()?;
        let end = start.saturating_add(length).min(len);
        Some((start..end).collect())
    }

    fn static_integer_range_indices(
        &mut self,
        class_name: &str,
        range_node: &Node<'_>,
        len: usize,
        allow_extension: bool,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<usize>> {
        let range = range_node.as_range_node()?;
        let left = range
            .left()
            .filter(|left| !matches!(left, Node::ErrorRecoveryNode { .. }))?;
        let right = range
            .right()
            .filter(|right| !matches!(right, Node::ErrorRecoveryNode { .. }))?;
        let start = self.literal_integer_from_node(class_name, &left, parse_result, scope)?;
        let end = self.literal_integer_from_node(class_name, &right, parse_result, scope)?;

        let start = if allow_extension {
            Self::range_fill_start_index(start, len)?
        } else {
            Self::slice_start_index(start, len)?
        };
        let mut end = Self::range_end_index(end, len)?;
        if range.is_exclude_end() {
            if end == 0 {
                return Some(Vec::new());
            }
            end -= 1;
        }
        if !allow_extension && start > len {
            return None;
        }
        if !allow_extension && (start == len || len == 0) {
            return Some(Vec::new());
        }
        if end < start {
            return Some(Vec::new());
        }
        let end = if allow_extension {
            end
        } else {
            end.min(len.saturating_sub(1))
        };
        Some((start..=end).collect())
    }

    fn slice_start_index(start: i64, len: usize) -> Option<usize> {
        let normalized = if start < 0 {
            i64::try_from(len).ok()?.checked_add(start)?
        } else {
            start
        };
        if normalized < 0 {
            return None;
        }
        usize::try_from(normalized).ok()
    }

    fn range_fill_start_index(start: i64, len: usize) -> Option<usize> {
        let normalized = if start < 0 {
            i64::try_from(len).ok()?.checked_add(start)?
        } else {
            start
        };
        if normalized < 0 {
            return None;
        }
        usize::try_from(normalized).ok()
    }

    fn range_end_index(end: i64, len: usize) -> Option<usize> {
        let normalized = if end < 0 {
            i64::try_from(len).ok()?.checked_add(end)?
        } else {
            end
        };
        if normalized < 0 {
            return None;
        }
        usize::try_from(normalized).ok()
    }

    fn remove_tuple_indices(elems: &[Type], indices: &[usize]) -> Type {
        Type::Tuple(
            elems
                .iter()
                .enumerate()
                .filter(|(index, _)| !indices.contains(index))
                .map(|(_, elem)| elem.clone())
                .collect(),
        )
    }

    pub(in crate::inference) fn literal_integer_from_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<i64> {
        match self.infer_node_type(class_name, node, parse_result, scope) {
            Type::LiteralInteger(value) => Some(value),
            Type::LiteralFloat(value) => Self::literal_float_to_i64(&value),
            _ => None,
        }
    }

    pub(in crate::inference) fn call_args_use_literal_float_integer_conversion(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        let Some(args) = call_node.arguments() else {
            return false;
        };
        let mut saw_float = false;
        let all_convertible = args.arguments().iter().all(|arg| {
            if let Some(range) = arg.as_range_node() {
                let left_ok = range
                    .left()
                    .filter(|left| !matches!(left, Node::ErrorRecoveryNode { .. }))
                    .is_none_or(|left| {
                        let ty = self.infer_node_type(class_name, &left, parse_result, scope);
                        saw_float |= Self::type_has_literal_float_integer_conversion(&ty);
                        Self::literal_integer_convertible_value(&ty).is_some()
                    });
                let right_ok = range
                    .right()
                    .filter(|right| !matches!(right, Node::ErrorRecoveryNode { .. }))
                    .is_none_or(|right| {
                        let ty = self.infer_node_type(class_name, &right, parse_result, scope);
                        saw_float |= Self::type_has_literal_float_integer_conversion(&ty);
                        Self::literal_integer_convertible_value(&ty).is_some()
                    });
                return left_ok && right_ok;
            }

            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let Some(expr) = splat.expression() else {
                    return false;
                };
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                saw_float |= Self::type_has_literal_float_integer_conversion(&ty);
                return Self::integer_args_from_static_type(&ty).is_some();
            }

            let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
            saw_float |= Self::type_has_literal_float_integer_conversion(&ty);
            Self::literal_integer_convertible_value(&ty).is_some()
        });
        all_convertible && saw_float
    }

    fn type_has_literal_float_integer_conversion(ty: &Type) -> bool {
        match ty {
            Type::LiteralFloat(value) => Self::literal_float_to_i64(value).is_some(),
            Type::Union(parts) | Type::Tuple(parts) => parts
                .iter()
                .any(Self::type_has_literal_float_integer_conversion),
            _ => false,
        }
    }
}
