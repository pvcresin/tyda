//! Array methods and tuple types.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn transpose_call_result(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(rows) => Self::transpose_fixed_rows(rows),
            Type::Array(Some(row_type)) => Self::transpose_array_row_type(row_type),
            Type::Array(None) => Some(Self::array_of_arrays_type(Type::Untyped)),
            Type::Union(parts) => {
                let mut transposed = Vec::new();
                for part in parts {
                    transposed.push(Self::transpose_call_result(part)?);
                }
                Some(Type::from_type_vec_preserve_untyped(transposed))
            }
            _ => None,
        }
    }

    fn transpose_array_row_type(row_type: &Type) -> Option<Type> {
        if let Some(slots) = Self::fixed_row_slots(row_type) {
            return Some(Self::transpose_columns_to_tuple(
                slots.into_iter().map(|slot| vec![slot]).collect(),
            ));
        }

        Self::array_like_element_type(row_type).map(Self::array_of_arrays_type)
    }

    fn transpose_fixed_rows(rows: &[Type]) -> Option<Type> {
        if rows.is_empty() {
            return Some(Type::Tuple(Vec::new()));
        }

        let mut columns: Option<Vec<Vec<Type>>> = None;
        for row in rows {
            let slots = Self::fixed_row_slots(row)?;
            Self::merge_transpose_slots(&mut columns, slots)?;
        }

        Some(Self::transpose_columns_to_tuple(columns?))
    }

    fn fixed_row_slots(row_type: &Type) -> Option<Vec<Type>> {
        match row_type {
            Type::Tuple(elems) => Some(elems.clone()),
            Type::Union(parts) => {
                let mut columns: Option<Vec<Vec<Type>>> = None;
                for part in parts {
                    let slots = Self::fixed_row_slots(part)?;
                    Self::merge_transpose_slots(&mut columns, slots)?;
                }
                columns.map(|columns| {
                    columns
                        .into_iter()
                        .map(Type::from_type_vec_preserve_untyped)
                        .collect()
                })
            }
            _ => None,
        }
    }

    fn merge_transpose_slots(columns: &mut Option<Vec<Vec<Type>>>, slots: Vec<Type>) -> Option<()> {
        if let Some(columns) = columns {
            if columns.len() != slots.len() {
                return None;
            }
            for (column, slot) in columns.iter_mut().zip(slots) {
                Type::merge_into_vec(column, slot);
            }
        } else {
            *columns = Some(slots.into_iter().map(|slot| vec![slot]).collect());
        }
        Some(())
    }

    fn transpose_columns_to_tuple(columns: Vec<Vec<Type>>) -> Type {
        Type::Tuple(
            columns
                .into_iter()
                .map(|types| {
                    Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(types))))
                })
                .collect(),
        )
    }

    fn array_like_element_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Array(Some(inner)) => Some(*inner.clone()),
            Type::Array(None) => Some(Type::Untyped),
            Type::Tuple(elems) => Some(Type::from_type_vec_preserve_untyped(elems.clone())),
            Type::Union(parts) => {
                let mut elem_types = Vec::new();
                for part in parts {
                    Type::merge_into_vec(&mut elem_types, Self::array_like_element_type(part)?);
                }
                Some(Type::from_type_vec_preserve_untyped(elem_types))
            }
            _ => None,
        }
    }

    fn array_of_arrays_type(elem_type: Type) -> Type {
        Type::Array(Some(Box::new(Type::Array(Some(Box::new(elem_type))))))
    }

    pub(in crate::inference) fn resolve_array_set_operation(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(
            method_name,
            "union" | "|" | "intersection" | "&" | "difference" | "-"
        ) {
            return None;
        }

        let receiver_type = self.resolve_receiver_method_refs(receiver_type);
        let receiver_elems = Self::static_array_elements(&receiver_type)?;
        let arg_types: Vec<Type> = call_node
            .arguments()
            .map(|args| {
                args.arguments()
                    .iter()
                    .map(|arg| {
                        let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
                        self.resolve_receiver_method_refs(&ty)
                    })
                    .collect()
            })
            .unwrap_or_default();

        if matches!(method_name, "|" | "&" | "-") && arg_types.len() != 1 {
            return None;
        }

        let arg_elem_sets: Vec<Vec<Type>> = arg_types
            .iter()
            .map(Self::static_array_elements)
            .collect::<Option<_>>()?;

        let elems = match method_name {
            "union" | "|" => Self::static_array_union_elements(receiver_elems, &arg_elem_sets),
            "intersection" | "&" => {
                Self::static_array_intersection_elements(receiver_elems, &arg_elem_sets)
            }
            "difference" | "-" => {
                Self::static_array_difference_elements(receiver_elems, &arg_elem_sets)
            }
            _ => return None,
        };
        Some(Self::array_type_from_static_elements(elems))
    }

    pub(in crate::inference) fn resolve_array_product_no_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "product"
            || call_node.block().is_some()
        {
            return None;
        }
        let elem_type = self.array_product_element_type(
            class_name,
            receiver_type,
            call_node,
            parse_result,
            scope,
        )?;
        Some(Type::Array(Some(Box::new(elem_type))))
    }

    pub(in crate::inference) fn resolve_array_zip_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "zip" {
            return None;
        }
        let block = call_node.block()?.as_block_node()?;
        let param_types = self.array_zip_block_param_types(
            class_name,
            receiver_type,
            call_node,
            parse_result,
            scope,
            Self::block_positional_param_count(&block),
        )?;
        let (_, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        Some(Self::include_optional_control_type(
            Type::Nil,
            &control_type,
        ))
    }

    pub(in crate::inference) fn resolve_array_zip_no_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "zip"
            || call_node.block().is_some()
        {
            return None;
        }
        let elem_type =
            self.array_zip_element_type(class_name, receiver_type, call_node, parse_result, scope)?;
        Some(Type::Array(Some(Box::new(elem_type))))
    }

    pub(in crate::inference) fn resolve_array_product_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "product" {
            return None;
        }
        let block = call_node.block()?.as_block_node()?;
        let elem_type = self.array_product_element_type(
            class_name,
            receiver_type,
            call_node,
            parse_result,
            scope,
        )?;
        let param_types = Self::single_yield_array_block_param_types(
            &elem_type,
            Self::block_positional_param_count(&block),
        );
        let (_, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        Some(Self::include_optional_control_type(
            receiver_type.clone(),
            &control_type,
        ))
    }

    pub(in crate::inference) fn array_zip_block_param_types(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        param_count: usize,
    ) -> Option<Vec<Type>> {
        let tuple_type =
            self.array_zip_element_type(class_name, receiver_type, call_node, parse_result, scope)?;
        if param_count >= 2 {
            Some(
                Self::destructure_single_block_param_type(&tuple_type, param_count)
                    .unwrap_or_else(|| vec![tuple_type]),
            )
        } else {
            Some(vec![tuple_type])
        }
    }

    fn array_zip_element_type(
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

        let mut slots = vec![Self::enumerable_element_type(receiver_type)];
        if let Some(args) = call_node.arguments() {
            for arg in args.arguments().iter() {
                if let Node::SplatNode { .. } = &arg {
                    let splat = arg.as_splat_node().expect("must be SplatNode");
                    let expr = splat.expression()?;
                    let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                    let ty = self.resolve_receiver_method_refs(&ty);
                    slots.extend(Self::zip_splat_arg_element_types(&ty)?);
                    continue;
                }

                let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                let elem_type = Self::enumerable_element_type(&ty);
                if matches!(elem_type, Type::Untyped) {
                    return None;
                }
                slots.push(elem_type.union_with(Type::Nil));
            }
        }
        Some(Type::Tuple(slots))
    }

    fn zip_splat_arg_element_types(ty: &Type) -> Option<Vec<Type>> {
        match ty {
            Type::Tuple(elems) => elems
                .iter()
                .map(|elem| Self::array_like_element_type(elem).map(|ty| ty.union_with(Type::Nil)))
                .collect(),
            Type::Union(parts) => {
                let mut merged: Option<Vec<Type>> = None;
                for part in parts {
                    let elems = Self::zip_splat_arg_element_types(part)?;
                    if let Some(slots) = &mut merged {
                        if slots.len() != elems.len() {
                            return None;
                        }
                        for (slot, elem) in slots.iter_mut().zip(elems) {
                            *slot = slot.clone().union_with(elem);
                        }
                    } else {
                        merged = Some(elems);
                    }
                }
                merged
            }
            _ => None,
        }
    }

    fn array_product_element_type(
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

        let mut slots = vec![Self::enumerable_element_type(receiver_type)];
        slots.extend(self.array_product_arg_element_types(
            class_name,
            call_node,
            parse_result,
            scope,
        )?);
        Some(Type::Tuple(slots))
    }

    fn array_product_arg_element_types(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        let mut elem_types = Vec::new();
        let Some(args) = call_node.arguments() else {
            return Some(elem_types);
        };
        for arg in args.arguments().iter() {
            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                elem_types.extend(Self::product_splat_arg_element_types(&ty)?);
                continue;
            }

            let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
            let ty = self.resolve_receiver_method_refs(&ty);
            elem_types.push(Self::array_like_element_type(&ty)?);
        }
        Some(elem_types)
    }

    fn product_splat_arg_element_types(ty: &Type) -> Option<Vec<Type>> {
        match ty {
            Type::Tuple(elems) => elems.iter().map(Self::array_like_element_type).collect(),
            Type::Union(parts) => {
                let mut elem_types = Vec::new();
                for part in parts {
                    for elem in Self::product_splat_arg_element_types(part)? {
                        Type::merge_into_vec(&mut elem_types, elem);
                    }
                }
                Some(elem_types)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_array_arrangement_no_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() || !Self::is_array_arrangement_method(method_name) {
            return None;
        }
        let size = self.array_arrangement_size(
            class_name,
            receiver_type,
            call_node,
            method_name,
            parse_result,
            scope,
        )?;
        let elem_type = Self::array_arrangement_element_type(receiver_type, size);
        Some(Self::enumerator_type(elem_type, receiver_type))
    }

    pub(in crate::inference) fn resolve_array_arrangement_block_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::is_array_arrangement_method(method_name) {
            return None;
        }
        let block = call_node.block()?.as_block_node()?;
        let size = self.array_arrangement_size(
            class_name,
            receiver_type,
            call_node,
            method_name,
            parse_result,
            scope,
        )?;
        let elem_type = Self::array_arrangement_element_type(receiver_type, size);
        let param_types = Self::single_yield_array_block_param_types(
            &elem_type,
            Self::block_positional_param_count(&block),
        );
        let (_, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        Some(Self::include_optional_control_type(
            receiver_type.clone(),
            &control_type,
        ))
    }

    fn is_array_arrangement_method(method_name: &str) -> bool {
        matches!(
            method_name,
            "combination" | "permutation" | "repeated_combination" | "repeated_permutation"
        )
    }

    fn array_arrangement_size(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Option<usize>> {
        if !Self::is_array_like_type(receiver_type) {
            return None;
        }
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        if method_name == "permutation" && arg_nodes.is_empty() {
            return Some(Self::static_array_len(receiver_type));
        }
        if arg_nodes.len() != 1 {
            return None;
        }

        let size_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
        Some(match size_type {
            Type::LiteralInteger(value) if value >= 0 => usize::try_from(value).ok(),
            _ => None,
        })
    }

    pub(in crate::inference) fn static_array_len(ty: &Type) -> Option<usize> {
        match ty {
            Type::Tuple(elems) => Some(elems.len()),
            Type::Union(parts) => {
                let mut len = None;
                for part in parts {
                    let part_len = Self::static_array_len(part)?;
                    if let Some(current) = len {
                        if current != part_len {
                            return None;
                        }
                    } else {
                        len = Some(part_len);
                    }
                }
                len
            }
            _ => None,
        }
    }

    fn array_arrangement_element_type(receiver_type: &Type, size: Option<usize>) -> Type {
        let elem_type = Self::enumerable_element_type(receiver_type);
        if let Some(size) = size {
            Type::Tuple(vec![elem_type; size])
        } else {
            Type::Array(Some(Box::new(elem_type)))
        }
    }

    pub(in crate::inference) fn single_yield_array_block_param_types(
        yield_type: &Type,
        ruby_param_count: usize,
    ) -> Vec<Type> {
        if ruby_param_count >= 2 {
            Self::destructure_single_block_param_type(yield_type, ruby_param_count)
                .unwrap_or_else(|| vec![yield_type.clone()])
        } else if let Type::Tuple(elems) = yield_type {
            vec![Type::Array(Some(Box::new(
                Type::from_type_vec_preserve_untyped(elems.clone()),
            )))]
        } else {
            vec![yield_type.clone()]
        }
    }

    pub(in crate::inference) fn static_array_elements(ty: &Type) -> Option<Vec<Type>> {
        match ty {
            Type::Tuple(elems) => Some(elems.clone()),
            Type::Union(parts) => {
                let mut elems = Vec::new();
                for part in parts {
                    for elem in Self::static_array_elements(part)? {
                        Self::push_unique_static_elem(&mut elems, elem);
                    }
                }
                Some(elems)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn is_array_like_type(ty: &Type) -> bool {
        match ty {
            Type::Array(_) | Type::Tuple(_) => true,
            Type::Union(parts) => parts.iter().all(Self::is_array_like_type),
            _ => false,
        }
    }

    pub(in crate::inference) fn push_unique_static_elem(elems: &mut Vec<Type>, elem: Type) {
        if !elems.iter().any(|existing| existing == &elem) {
            elems.push(elem);
        }
    }

    fn static_elem_sets_contain(elem_sets: &[Vec<Type>], elem: &Type) -> bool {
        elem_sets
            .iter()
            .any(|set| set.iter().any(|candidate| candidate == elem))
    }

    fn static_array_union_elements(
        mut receiver_elems: Vec<Type>,
        arg_elem_sets: &[Vec<Type>],
    ) -> Vec<Type> {
        let mut elems = Vec::new();
        for elem in receiver_elems.drain(..) {
            Self::push_unique_static_elem(&mut elems, elem);
        }
        for arg_elems in arg_elem_sets {
            for elem in arg_elems {
                Self::push_unique_static_elem(&mut elems, elem.clone());
            }
        }
        elems
    }

    fn static_array_intersection_elements(
        receiver_elems: Vec<Type>,
        arg_elem_sets: &[Vec<Type>],
    ) -> Vec<Type> {
        let mut elems = Vec::new();
        for elem in receiver_elems {
            if arg_elem_sets
                .iter()
                .all(|set| set.iter().any(|candidate| candidate == &elem))
            {
                Self::push_unique_static_elem(&mut elems, elem);
            }
        }
        elems
    }

    fn static_array_difference_elements(
        receiver_elems: Vec<Type>,
        arg_elem_sets: &[Vec<Type>],
    ) -> Vec<Type> {
        let mut elems = Vec::new();
        for elem in receiver_elems {
            if !Self::static_elem_sets_contain(arg_elem_sets, &elem) {
                elems.push(elem);
            }
        }
        elems
    }

    pub(in crate::inference) fn array_type_from_static_elements(elems: Vec<Type>) -> Type {
        if elems.is_empty() {
            Type::Tuple(Vec::new())
        } else {
            Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(elems))))
        }
    }

    pub(in crate::inference) fn resolve_array_index(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node.arguments()?.arguments().iter().collect();
        self.resolve_array_slice_result(class_name, receiver_type, &arg_nodes, parse_result, scope)
    }

    fn resolve_array_slice_result(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match receiver_type {
            Type::Array(Some(inner)) => {
                self.generic_array_index_result(class_name, arg_nodes, inner, parse_result, scope)
            }
            Type::Tuple(elems) => {
                self.tuple_array_index_result(class_name, elems, arg_nodes, parse_result, scope)
            }
            Type::Union(parts) => {
                let mut resolved = Vec::new();
                for part in parts {
                    if let Some(ty) = self.resolve_array_slice_result(
                        class_name,
                        part,
                        arg_nodes,
                        parse_result,
                        scope,
                    ) {
                        resolved.push(ty);
                    }
                }
                if resolved.is_empty() {
                    None
                } else {
                    Some(Type::from_type_vec_preserve_untyped(resolved))
                }
            }
            _ => None,
        }
    }

    fn generic_array_index_result(
        &mut self,
        class_name: &str,
        arg_nodes: &[Node<'_>],
        inner: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match arg_nodes {
            [single] if self.node_is_integer_range(class_name, single, parse_result, scope) => {
                Some(Type::Array(Some(Box::new(inner.clone()))).union_with(Type::Nil))
            }
            [single] => {
                let index_type = self.infer_node_type(class_name, single, parse_result, scope);
                let index_type = self.resolve_array_index_argument_type(
                    class_name,
                    scope.singleton_dispatch,
                    &index_type,
                );
                if matches!(
                    index_type,
                    Type::Untyped | Type::Todo | Type::ParamRef(_) | Type::KeywordParamRef(_)
                ) {
                    Some(Type::Untyped)
                } else if matches!(index_type, Type::Integer | Type::LiteralInteger(_))
                    || Self::literal_integer_convertible_value(&index_type).is_some()
                {
                    Some(inner.clone().union_with(Type::Nil))
                } else {
                    None
                }
            }
            [start, length] => {
                let start_type = self.infer_node_type(class_name, start, parse_result, scope);
                let start_type = self.resolve_array_index_argument_type(
                    class_name,
                    scope.singleton_dispatch,
                    &start_type,
                );
                let length_type = self.infer_node_type(class_name, length, parse_result, scope);
                let length_type = self.resolve_array_index_argument_type(
                    class_name,
                    scope.singleton_dispatch,
                    &length_type,
                );
                let has_unresolved_arg = [&start_type, &length_type].into_iter().any(|ty| {
                    matches!(
                        ty,
                        Type::Untyped | Type::Todo | Type::ParamRef(_) | Type::KeywordParamRef(_)
                    )
                });
                if has_unresolved_arg {
                    Some(Type::Untyped)
                } else if [&start_type, &length_type].into_iter().all(|ty| {
                    matches!(ty, Type::Integer | Type::LiteralInteger(_))
                        || Self::literal_integer_convertible_value(ty).is_some()
                }) {
                    Some(Type::Array(Some(Box::new(inner.clone()))).union_with(Type::Nil))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn resolve_array_index_argument_type(
        &self,
        class_name: &str,
        singleton_context: bool,
        ty: &Type,
    ) -> Type {
        if !matches!(ty, Type::IvarRef(_) | Type::GlobalVariableRef(_)) {
            return ty.clone();
        }

        self.registry
            .resolve_deferred_refs_for_context(class_name, singleton_context, ty)
    }

    fn node_is_integer_range(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        let Some(range) = node.as_range_node() else {
            return false;
        };
        let left_ok = range
            .left()
            .filter(|left| !matches!(left, Node::ErrorRecoveryNode { .. }))
            .is_none_or(|left| self.node_is_integer_like(class_name, &left, parse_result, scope));
        let right_ok = range
            .right()
            .filter(|right| !matches!(right, Node::ErrorRecoveryNode { .. }))
            .is_none_or(|right| self.node_is_integer_like(class_name, &right, parse_result, scope));
        left_ok && right_ok
    }

    fn node_is_integer_like(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        let ty = self.infer_node_type(class_name, node, parse_result, scope);
        matches!(ty, Type::Integer | Type::LiteralInteger(_))
            || Self::literal_integer_convertible_value(&ty).is_some()
    }

    fn tuple_array_index_result(
        &mut self,
        class_name: &str,
        elems: &[Type],
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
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
            None => {
                let [index_node] = arg_nodes else {
                    return None;
                };
                if self.node_is_integer_range(class_name, index_node, parse_result, scope) {
                    return Some(
                        Type::Array(Some(Box::new(Type::from_type_vec(elems.to_vec()))))
                            .union_with(Type::Nil),
                    );
                }
                let index_type = self.infer_node_type(class_name, index_node, parse_result, scope);
                match index_type {
                    Type::Integer => {
                        let mut parts = elems.to_vec();
                        parts.push(Type::Nil);
                        Some(Type::from_type_vec_preserve_untyped(parts))
                    }
                    _ => Some(Type::Untyped),
                }
            }
        }
    }

    pub(in crate::inference) fn resolve_array_mutating_read_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() || !Self::is_array_like_type(receiver_type) {
            return None;
        }

        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        match method_name {
            "shift" | "pop" => {
                let take_first = method_name == "shift";
                match arg_nodes.as_slice() {
                    [] => Self::array_shift_pop_one_result(receiver_type, take_first),
                    [count_node] => {
                        let count_type =
                            self.infer_node_type(class_name, count_node, parse_result, scope);
                        let count = match count_type {
                            Type::LiteralInteger(value) if value >= 0 => {
                                usize::try_from(value).ok()
                            }
                            _ => None,
                        };
                        Self::array_shift_pop_many_result(receiver_type, take_first, count)
                    }
                    _ => None,
                }
            }
            "delete_at" => {
                if arg_nodes.len() != 1 {
                    return None;
                }
                let index_type =
                    self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Self::array_delete_at_result(receiver_type, &index_type)
            }
            "slice!" => self.array_slice_bang_result(
                class_name,
                receiver_type,
                &arg_nodes,
                parse_result,
                scope,
            ),
            "delete" => {
                if arg_nodes.len() != 1 {
                    return None;
                }
                let arg_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Some(arg_type.union_with(Type::Nil))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_array_mutating_write_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() {
            return None;
        }
        if method_name == "clear"
            && call_node
                .arguments()
                .is_none_or(|arguments| arguments.arguments().is_empty())
        {
            let resolved_receiver = if matches!(receiver_type, Type::IvarRef(_)) {
                self.try_resolve_receiver_inline(class_name, receiver_type)
            } else {
                receiver_type.clone()
            };
            let result = Type::Tuple(Vec::new());
            let is_array_like = Self::is_array_like_type(&resolved_receiver);
            if is_array_like && !self.array_clear_has_ruby_override() {
                return Some(result);
            }
            return None;
        }
        if !Self::is_array_like_type(receiver_type) {
            // A deferred instance-variable receiver (`@items << x`) isn't array-shaped at this point in the pass, so we can't compute a post-push tuple here.
            // But every method below returns `self`, and the array's static type is the ivar's fully-accumulated element type — exactly what a plain `@items` read resolves to.
            if matches!(receiver_type, Type::IvarRef(_))
                && matches!(
                    method_name,
                    "<<" | "push"
                        | "append"
                        | "concat"
                        | "unshift"
                        | "prepend"
                        | "insert"
                        | "replace"
                )
            {
                return Some(receiver_type.clone());
            }
            return None;
        }
        self.array_mutating_write_receiver_type(
            class_name,
            receiver_type,
            call_node,
            method_name,
            parse_result,
            scope,
        )
    }

    fn array_shift_pop_one_result(receiver_type: &Type, take_first: bool) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) if elems.is_empty() => Some(Type::Nil),
            Type::Tuple(elems) => Some(if take_first {
                elems.first().cloned().unwrap_or(Type::Nil)
            } else {
                elems.last().cloned().unwrap_or(Type::Nil)
            }),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(inner.as_ref().clone().union_with(Type::Nil))
            }
            Type::Array(_) => Some(Type::Untyped),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::array_shift_pop_one_result(part, take_first))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn array_shift_pop_many_result(
        receiver_type: &Type,
        take_first: bool,
        count: Option<usize>,
    ) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => {
                let selected = if let Some(count) = count {
                    if take_first {
                        elems.iter().take(count).cloned().collect()
                    } else {
                        let start = elems.len().saturating_sub(count);
                        elems[start..].to_vec()
                    }
                } else {
                    return Some(Type::Array(Some(Box::new(
                        Type::from_type_vec_preserve_untyped(elems.clone()),
                    ))));
                };
                Some(Type::Tuple(selected))
            }
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(Type::Array(Some(inner.clone())))
            }
            Type::Array(None) => Some(Type::Array(None)),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::array_shift_pop_many_result(part, take_first, count))
                    .collect();
                (!resolved.is_empty()).then(|| Self::union_preserving_array_variants(resolved))
            }
            _ => None,
        }
    }

    fn array_delete_at_result(receiver_type: &Type, index_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => match index_type {
                Type::LiteralInteger(index) => Some(Self::static_array_index_result(elems, *index)),
                Type::Integer => {
                    let mut parts = elems.clone();
                    parts.push(Type::Nil);
                    Some(Type::from_type_vec_preserve_untyped(parts))
                }
                _ => Some(Type::Untyped),
            },
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(inner.as_ref().clone().union_with(Type::Nil))
            }
            Type::Array(_) => Some(Type::Untyped),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::array_delete_at_result(part, index_type))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_array_edge_or_slice_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !matches!(
            method_name,
            "first"
                | "last"
                | "take"
                | "drop"
                | "slice"
                | "values_at"
                | "fetch_values"
                | "min"
                | "max"
                | "minmax"
                | "sum"
        ) {
            return None;
        }

        if call_node.block().is_some() && method_name != "fetch_values" {
            return None;
        }

        if method_name == "sum" {
            if call_node.arguments().is_some() {
                return None;
            }
            return Self::array_numeric_sum_no_arg_result(receiver_type);
        }

        // `min`/`max` with no comparator arg return a single element.
        // On a statically non-empty tuple they never return nil (unlike a general `Array`, which could be empty), so refine away the `?` that RBS's `Enumerable#min: () -> Elem?` would otherwise attach.
        if matches!(method_name, "min" | "max") {
            if call_node.arguments().is_some() {
                return None;
            }
            return Self::array_extreme_no_arg_result(receiver_type);
        }

        if method_name == "minmax" {
            if call_node.arguments().is_some() {
                return None;
            }
            return Self::array_extreme_no_arg_result(receiver_type)
                .map(|ext| Type::Tuple(vec![ext.clone(), ext]));
        }

        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        if method_name == "slice" {
            return self.resolve_array_slice_result(
                class_name,
                receiver_type,
                &arg_nodes,
                parse_result,
                scope,
            );
        }

        if matches!(method_name, "first" | "last") && arg_nodes.is_empty() {
            if method_name == "first"
                && let Some(receiver) = call_node.receiver()
                && let Some(key) = Self::array_guard_key_for_expression(&receiver)
                && let Some(element_type) = scope.array_first_facts.get(&key)
            {
                return Some(element_type.clone());
            }
            return Self::array_edge_no_arg_call_result(receiver_type, method_name);
        }

        if matches!(method_name, "first" | "last" | "take" | "drop") && arg_nodes.len() == 1 {
            let count_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
            if let Type::LiteralInteger(count) = count_type
                && count >= 0
            {
                return Self::static_array_count_slice_result(
                    receiver_type,
                    method_name,
                    count as usize,
                );
            }
            return None;
        }

        if method_name == "values_at" {
            let indexes =
                self.call_literal_integer_args(class_name, call_node, parse_result, scope)?;
            return Self::static_array_values_at_result(receiver_type, &indexes);
        }

        if method_name == "fetch_values" {
            let indexes =
                self.call_literal_integer_args(class_name, call_node, parse_result, scope)?;
            let missing_index_types =
                Self::array_fetch_values_missing_index_types(receiver_type, &indexes);
            let block_type = self.fetch_values_block_return_type(
                class_name,
                call_node,
                &missing_index_types,
                parse_result,
                scope,
            );
            return Self::static_array_fetch_values_result(
                receiver_type,
                &indexes,
                block_type.as_ref(),
            );
        }

        None
    }

    pub(in crate::inference) fn resolve_array_sample_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if call_node.block().is_some() || !Self::is_array_like_type(receiver_type) {
            return None;
        }

        let (positionals, _) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        match positionals.len() {
            0 => Self::array_sample_one_result(receiver_type),
            1 => Some(Self::array_sample_many_result(receiver_type)),
            _ => None,
        }
    }

    fn array_sample_one_result(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) if elems.is_empty() => Some(Type::Nil),
            Type::Tuple(elems) => Some(Type::from_type_vec_preserve_untyped(elems.clone())),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(inner.as_ref().clone().union_with(Type::Nil))
            }
            Type::Array(_) => Some(Type::Untyped),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::array_sample_one_result)
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn array_sample_many_result(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Tuple(elems) if elems.is_empty() => Type::Tuple(Vec::new()),
            Type::Tuple(elems) => Type::Array(Some(Box::new(
                Type::from_type_vec_preserve_untyped(elems.clone()),
            ))),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Type::Array(Some(inner.clone()))
            }
            Type::Array(_) => Type::Array(None),
            Type::Union(parts) => Self::union_preserving_array_variants(
                parts.iter().map(Self::array_sample_many_result).collect(),
            ),
            _ => Type::Untyped,
        }
    }

    fn array_extreme_no_arg_result(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) if elems.is_empty() => None,
            Type::Tuple(elems) => Some(Type::from_type_vec(elems.clone())),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(inner.as_ref().clone().union_with(Type::Nil))
            }
            Type::Array(_) => None,
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::array_extreme_no_arg_result)
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn array_numeric_sum_no_arg_result(receiver_type: &Type) -> Option<Type> {
        let elem_type = match receiver_type {
            Type::Tuple(elems) if elems.is_empty() => return Some(Type::Integer),
            Type::Tuple(elems) => Type::from_type_vec(elems.clone()),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => inner.as_ref().clone(),
            Type::Array(_) => return None,
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(Self::array_numeric_sum_no_arg_result)
                    .collect::<Option<Vec<_>>>()?;
                return Some(Type::from_type_vec_preserve_untyped(resolved));
            }
            _ => return None,
        };
        if !Self::type_is_pure_numeric(&elem_type) {
            return None;
        }
        let init_kind = NumericStepKind::Integer;
        let elem_kind = Self::numeric_step_kind(&elem_type)?;
        let merged = Self::merge_numeric_step_kind(init_kind, elem_kind);
        Some(Self::numeric_step_element_type_from_kind(merged))
    }

    fn type_is_pure_numeric(ty: &Type) -> bool {
        match ty {
            Type::Integer | Type::LiteralInteger(_) | Type::Float | Type::LiteralFloat(_) => true,
            Type::Class(name) => matches!(name.as_str(), "Numeric" | "Rational" | "Complex"),
            Type::Union(parts) => parts.iter().all(Self::type_is_pure_numeric),
            _ => false,
        }
    }

    fn array_edge_no_arg_call_result(receiver_type: &Type, method_name: &str) -> Option<Type> {
        let take_first = match method_name {
            "first" => true,
            "last" => false,
            _ => return None,
        };
        match receiver_type {
            Type::Tuple(elems) if elems.is_empty() => None,
            Type::Tuple(elems) => Some(if take_first {
                elems.first().cloned().unwrap_or(Type::Nil)
            } else {
                elems.last().cloned().unwrap_or(Type::Nil)
            }),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(inner.as_ref().clone().union_with(Type::Nil))
            }
            Type::Array(_) => None,
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::array_edge_no_arg_call_result(part, method_name))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    fn static_array_count_slice_result(
        receiver_type: &Type,
        method_name: &str,
        count: usize,
    ) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => {
                let sliced: Vec<Type> = match method_name {
                    "first" | "take" => elems.iter().take(count).cloned().collect(),
                    "last" => {
                        let start = elems.len().saturating_sub(count);
                        elems[start..].to_vec()
                    }
                    "drop" => elems.iter().skip(count).cloned().collect(),
                    _ => return None,
                };
                Some(Type::Tuple(sliced))
            }
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                Some(Type::Array(Some(inner.clone())))
            }
            Type::Array(_) => None,
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        Self::static_array_count_slice_result(part, method_name, count)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Self::union_preserving_array_variants(resolved))
            }
            _ => None,
        }
    }

    fn static_array_values_at_result(receiver_type: &Type, indexes: &[i64]) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => Some(Type::Tuple(
                indexes
                    .iter()
                    .map(|index| Self::static_array_index_result(elems, *index))
                    .collect(),
            )),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                let elem = inner.as_ref().clone().union_with(Type::Nil);
                Some(Type::Tuple(vec![elem; indexes.len()]))
            }
            Type::Array(_) => None,
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::static_array_values_at_result(part, indexes))
                    .collect();
                (!resolved.is_empty()).then(|| Self::union_preserving_array_variants(resolved))
            }
            _ => None,
        }
    }

    fn static_array_fetch_values_result(
        receiver_type: &Type,
        indexes: &[i64],
        block_type: Option<&Type>,
    ) -> Option<Type> {
        match receiver_type {
            Type::Tuple(elems) => Some(Type::Tuple(
                indexes
                    .iter()
                    .map(|index| {
                        Self::tuple_fetch_index(&Type::LiteralInteger(*index), elems.len())
                            .map(|idx| elems[idx].clone())
                            .or_else(|| block_type.cloned())
                            .unwrap_or(Type::Untyped)
                    })
                    .collect(),
            )),
            Type::Array(Some(inner)) if Self::is_concrete(inner) => {
                let elem = block_type
                    .cloned()
                    .map(|block_type| inner.as_ref().clone().union_with(block_type))
                    .unwrap_or_else(|| inner.as_ref().clone());
                Some(Type::Tuple(vec![elem; indexes.len()]))
            }
            Type::Array(_) => Some(Type::Tuple(vec![Type::Untyped; indexes.len()])),
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        Self::static_array_fetch_values_result(part, indexes, block_type)
                    })
                    .collect();
                (!resolved.is_empty()).then(|| Self::union_preserving_array_variants(resolved))
            }
            _ => None,
        }
    }

    fn array_fetch_values_missing_index_types(receiver_type: &Type, indexes: &[i64]) -> Vec<Type> {
        match receiver_type {
            Type::Tuple(elems) => indexes
                .iter()
                .filter(|index| {
                    Self::tuple_fetch_index(&Type::LiteralInteger(**index), elems.len()).is_none()
                })
                .map(|index| Type::LiteralInteger(*index))
                .collect(),
            Type::Array(_) => indexes
                .iter()
                .map(|index| Type::LiteralInteger(*index))
                .collect(),
            Type::Union(parts) => {
                let mut missing = Vec::new();
                for part in parts {
                    for ty in Self::array_fetch_values_missing_index_types(part, indexes) {
                        Type::merge_into_vec(&mut missing, ty);
                    }
                }
                missing
            }
            _ => Vec::new(),
        }
    }

    fn static_array_index_result(elems: &[Type], index: i64) -> Type {
        let len = i64::try_from(elems.len()).unwrap_or(i64::MAX);
        let normalized = if index < 0 { len + index } else { index };
        if normalized < 0 {
            return Type::Nil;
        }
        elems.get(normalized as usize).cloned().unwrap_or(Type::Nil)
    }

    pub(in crate::inference) fn normalize_union_receiver(receiver_type: &Type) -> Type {
        if let Type::Union(parts) = receiver_type {
            let all_array_like = parts
                .iter()
                .all(|t| matches!(t, Type::Array(_) | Type::Tuple(_)));
            if all_array_like {
                let elem_types: Vec<Type> = parts.iter().map(Self::extract_element_type).collect();
                return Type::Array(Some(Box::new(Type::from_type_vec(elem_types))));
            }
        }
        receiver_type.clone()
    }

    pub(in crate::inference) fn resolve_array_edge_no_arg_call(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        let take_first = match method_name {
            "first" => true,
            "last" => false,
            _ => return None,
        };
        match receiver_type {
            Type::Union(parts) => {
                let mut results = Vec::with_capacity(parts.len());
                for part in parts {
                    results.push(Self::resolve_array_edge_no_arg_call(part, method_name)?);
                }
                Some(Type::from_type_vec(results))
            }
            Type::Tuple(elems) => {
                if elems.is_empty() {
                    Some(Type::Nil)
                } else if take_first {
                    elems.first().cloned()
                } else {
                    elems.last().cloned()
                }
            }
            Type::Array(Some(elem)) => Some(elem.as_ref().clone().union_with(Type::Nil)),
            _ => None,
        }
    }

    pub(in crate::inference) fn strip_filter_map_falsy(ty: Type) -> Type {
        match ty {
            Type::Union(parts) => {
                let kept: Vec<Type> = parts
                    .into_iter()
                    .filter(|t| !matches!(t, Type::Nil | Type::False))
                    .collect();
                Type::from_type_vec(kept)
            }
            Type::Nil | Type::False => Type::Untyped,
            other => other,
        }
    }

    pub(in crate::inference) fn flat_map_block_element_type(ty: Type) -> Type {
        match ty {
            Type::Tuple(elems) => Type::from_type_vec_preserve_untyped(elems),
            Type::Array(Some(inner)) => *inner,
            Type::Array(None) => Type::Untyped,
            Type::Union(parts) => {
                let elems: Vec<Type> = parts
                    .into_iter()
                    .map(Self::flat_map_block_element_type)
                    .collect();
                Type::from_type_vec_preserve_untyped(elems)
            }
            other => other,
        }
    }

    pub(in crate::inference) fn strip_nil_from_array(ty: &Type) -> Type {
        match ty {
            Type::Array(Some(inner)) => {
                let stripped = Self::remove_nil_from_type(inner).unwrap_or(Type::Untyped);
                Type::Array(Some(Box::new(stripped)))
            }
            Type::Tuple(elems) => {
                let mut may_remove_elements = false;
                let stripped: Vec<Type> = elems
                    .iter()
                    .filter_map(|element| {
                        let non_nil = Self::remove_nil_from_type(element);
                        may_remove_elements |= matches!(
                            element,
                            Type::Union(parts)
                            if parts.len() > 1 && parts.contains(&Type::Nil)
                        );
                        non_nil
                    })
                    .collect();
                if may_remove_elements {
                    Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(
                        stripped,
                    ))))
                } else {
                    Type::Tuple(stripped)
                }
            }
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts.iter().map(Self::strip_nil_from_array).collect(),
            ),
            _ => ty.clone(),
        }
    }

    fn remove_nil_from_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Nil => None,
            Type::Union(parts) => {
                let non_nil = parts
                    .iter()
                    .filter_map(Self::remove_nil_from_type)
                    .collect::<Vec<_>>();
                (!non_nil.is_empty()).then(|| Type::from_type_vec_preserve_untyped(non_nil))
            }
            _ => Some(ty.clone()),
        }
    }

    pub(in crate::inference) fn flatten_call_result(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let levels = self.flatten_call_levels(class_name, call_node, parse_result, scope)?;
        let elems: Vec<Type> = levels
            .into_iter()
            .flat_map(|level| Self::flatten_collection_element_types(receiver_type, level))
            .collect();
        Some(Type::Array(Some(Box::new(Type::from_type_vec(elems)))))
    }

    pub(in crate::inference) fn flatten_call_levels(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Option<usize>>> {
        self.flatten_call_levels_with_default(class_name, call_node, parse_result, scope, None)
    }

    pub(in crate::inference) fn flatten_call_levels_with_default(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        default_level: Option<usize>,
    ) -> Option<Vec<Option<usize>>> {
        let Some(args) = call_node.arguments() else {
            return Some(vec![default_level]);
        };
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        if arg_nodes.len() != 1 {
            return None;
        }
        let level_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
        Self::flatten_levels_from_type(&level_type)
    }

    fn flatten_levels_from_type(ty: &Type) -> Option<Vec<Option<usize>>> {
        match ty {
            Type::Nil => Some(vec![None]),
            Type::LiteralInteger(value) => Some(vec![Self::flatten_level_from_integer(*value)]),
            Type::Union(parts) => {
                let mut levels = Vec::new();
                for part in parts {
                    levels.extend(Self::flatten_levels_from_type(part)?);
                }
                levels.sort();
                levels.dedup();
                Some(levels)
            }
            _ => None,
        }
    }

    fn flatten_level_from_integer(value: i64) -> Option<usize> {
        if value < 0 {
            None
        } else {
            Some(usize::try_from(value).unwrap_or(usize::MAX))
        }
    }

    pub(in crate::inference) fn flatten_collection_element_types(
        ty: &Type,
        level: Option<usize>,
    ) -> Vec<Type> {
        match level {
            None => Self::flatten_element_types(ty),
            Some(level) => match ty {
                Type::Tuple(elems) => elems
                    .iter()
                    .flat_map(|elem| Self::flatten_nested_element_types(elem, level))
                    .collect(),
                Type::Array(Some(inner)) => Self::flatten_nested_element_types(inner, level),
                Type::Array(None) => vec![Type::Untyped],
                other => vec![other.clone()],
            },
        }
    }

    pub(in crate::inference) fn flatten_nested_element_types(ty: &Type, level: usize) -> Vec<Type> {
        if level == 0 {
            return vec![ty.clone()];
        }
        match ty {
            Type::Tuple(elems) => elems
                .iter()
                .flat_map(|elem| Self::flatten_nested_element_types(elem, level - 1))
                .collect(),
            Type::Array(Some(inner)) => Self::flatten_nested_element_types(inner, level - 1),
            Type::Array(None) => vec![Type::Untyped],
            Type::Union(parts) => parts
                .iter()
                .flat_map(|part| Self::flatten_nested_element_types(part, level))
                .collect(),
            other => vec![other.clone()],
        }
    }

    fn call_literal_integer_args(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<i64>> {
        let Some(args) = call_node.arguments() else {
            return Some(Vec::new());
        };
        let mut indexes = Vec::new();
        for arg in args.arguments().iter() {
            if let Node::SplatNode { .. } = &arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                indexes.extend(Self::integer_args_from_static_type(&ty)?);
                continue;
            }

            let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
            let index = Self::literal_integer_convertible_value(&ty)?;
            indexes.push(index);
        }
        Some(indexes)
    }

    pub(in crate::inference) fn infer_array_new_type(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        if arg_nodes.len() > 2 {
            return None;
        }

        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            if arg_nodes.len() > 1 {
                return None;
            }
            let (elem_type, control_type) = self.infer_block_return_with_param_types(
                class_name,
                &block,
                &[Type::Integer],
                parse_result,
                scope,
            );
            return Some(Type::Array(Some(Box::new(
                Self::include_optional_control_type(elem_type, &control_type),
            ))));
        }

        match arg_nodes.as_slice() {
            [] => Some(Type::Array(None)),
            [size] => {
                let element_type = Type::Nil;
                if Self::literal_singleton_type_from_node(size) == Some(Type::LiteralInteger(1)) {
                    Some(Type::Tuple(vec![element_type]))
                } else {
                    Some(Type::Array(Some(Box::new(element_type))))
                }
            }
            [_size, default] => {
                let default_type = self.infer_node_type(class_name, default, parse_result, scope);
                if Self::literal_singleton_type_from_node(_size) == Some(Type::LiteralInteger(1)) {
                    Some(Type::Tuple(vec![default_type]))
                } else {
                    Some(Type::Array(Some(Box::new(default_type))))
                }
            }
            _ => None,
        }
    }
}
