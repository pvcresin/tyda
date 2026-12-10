//! Set methods.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_set_new_type(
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
        let source_elem_type = match arg_nodes.as_slice() {
            [] => Type::Untyped,
            [enum_node] => {
                let enum_type = self.infer_node_type(class_name, enum_node, parse_result, scope);
                Self::extract_element_type(&enum_type)
            }
            _ => return None,
        };

        let elem_type =
            if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
                let (block_return, control) = self.infer_block_return_with_param_types(
                    class_name,
                    &block,
                    std::slice::from_ref(&source_elem_type),
                    parse_result,
                    scope,
                );
                Self::include_optional_control_type(block_return, &control)
            } else {
                source_elem_type
            };

        Some(Self::set_type(elem_type))
    }

    pub(in crate::inference) fn infer_set_bracket_type(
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
        if arg_nodes.is_empty() {
            return Some(Self::set_type(Type::Untyped));
        }

        let mut elem_types = Vec::new();
        for arg in arg_nodes {
            let elem_type = if let Node::SplatNode { .. } = arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                let expr = splat.expression()?;
                let ty = self.infer_node_type(class_name, &expr, parse_result, scope);
                Self::enumerable_element_type(&ty)
            } else {
                self.infer_node_type(class_name, &arg, parse_result, scope)
            };
            Type::merge_into_vec(&mut elem_types, elem_type);
        }

        Some(Self::set_type(Type::from_type_vec(elem_types)))
    }

    pub(in crate::inference) fn resolve_to_set_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if String::from_utf8_lossy(call_node.name().as_slice()) != "to_set"
            || call_node
                .arguments()
                .is_some_and(|args| args.arguments().iter().next().is_some())
        {
            return None;
        }

        let elem_type = Self::enumerable_element_type(receiver_type);
        if matches!(elem_type, Type::Untyped) {
            return None;
        }

        if let Some(sym_name) = Self::block_argument_symbol_name(call_node) {
            let mapped = self.resolve_symbol_proc_return_type(&elem_type, &sym_name);
            return Some(Self::set_type(mapped));
        }

        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return Some(Self::set_type(elem_type));
        };

        let param_types = Self::enumerable_yield_block_param_types(
            &elem_type,
            Self::block_positional_param_count(&block),
        );
        let (block_return, control) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            &param_types,
            parse_result,
            scope,
        );
        Some(Self::include_optional_control_type(
            Self::set_type(block_return),
            &control,
        ))
    }

    pub(in crate::inference) fn type_is_set_like(ty: &Type) -> bool {
        match ty {
            Type::Union(parts) => parts.iter().all(Self::type_is_set_like),
            _ => Self::nominal_base_name(ty) == Some("Set"),
        }
    }

    pub(in crate::inference) fn set_element_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Union(parts) => {
                let elems: Vec<Type> = parts.iter().filter_map(Self::set_element_type).collect();
                (!elems.is_empty()).then(|| Type::from_type_vec_preserve_untyped(elems))
            }
            _ if Self::nominal_base_name(ty) == Some("Set") => Some(
                Self::extract_type_args(ty)
                    .into_iter()
                    .next()
                    .unwrap_or(Type::Untyped),
            ),
            _ => None,
        }
    }

    pub(in crate::inference) fn set_type(elem_type: Type) -> Type {
        Type::Generic {
            base: Sym::new("Set"),
            args: vec![Self::freeze_refs_for_set_elem(elem_type)].into(),
        }
    }

    fn freeze_refs_for_set_elem(ty: Type) -> Type {
        match ty {
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockCallRef(..)
            | Type::BlockReturnRef
            | Type::PatternIndexRef(_, _)
            | Type::PatternRestRef(_)
            | Type::PatternTrailingRef(_, _)
            | Type::BlockYieldRef(_, _)
            | Type::PatternKeyRef(_, _)
            | Type::PatternKeyRestRef(_, _)
            | Type::SplatRef(_)
            | Type::ReceiverMethodRef(_, _) => Type::Untyped,
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(Self::freeze_refs_for_set_elem)
                    .collect(),
            ),
            other => other,
        }
    }

    pub(in crate::inference) fn merge_set_element_types(existing: Type, added: Type) -> Type {
        match (existing, added) {
            (Type::Untyped, added) => added,
            (existing, Type::Untyped) => existing,
            (existing, added) => Type::from_type_vec_preserve_untyped(vec![existing, added]),
        }
    }

    fn apply_set_add(receiver_type: &Type, elem_type: Type) -> Option<Type> {
        match receiver_type {
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::apply_set_add(part, elem_type.clone()))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ if Self::nominal_base_name(receiver_type) == Some("Set") => {
                let existing = Self::set_element_type(receiver_type).unwrap_or(Type::Untyped);
                Some(Self::set_type(Self::merge_set_element_types(
                    existing, elem_type,
                )))
            }
            _ => None,
        }
    }

    fn apply_set_merge(receiver_type: &Type, enum_type: &Type) -> Option<Type> {
        let elem_type = Self::enumerable_element_type(enum_type);
        Self::apply_set_add(receiver_type, elem_type)
    }

    fn apply_set_subtract(receiver_type: &Type, enum_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::apply_set_subtract(part, enum_type))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ if Self::nominal_base_name(receiver_type) == Some("Set") => {
                let existing = Self::set_element_type(receiver_type).unwrap_or(Type::Untyped);
                let removed = Self::enumerable_element_type(enum_type);
                Some(Self::set_type(Self::set_difference_element_type(
                    &existing, &removed,
                )))
            }
            _ => None,
        }
    }

    fn apply_set_delete(receiver_type: &Type, elem_type: Type) -> Option<Type> {
        match receiver_type {
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::apply_set_delete(part, elem_type.clone()))
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ if Self::nominal_base_name(receiver_type) == Some("Set") => {
                let existing = Self::set_element_type(receiver_type).unwrap_or(Type::Untyped);
                Some(Self::set_type(Self::set_difference_element_type(
                    &existing, &elem_type,
                )))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_set_mutating_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::type_is_set_like(receiver_type) || call_node.block().is_some() {
            return None;
        }
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        match method_name {
            "<<" | "add" if arg_nodes.len() == 1 => {
                let elem_type =
                    self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Self::apply_set_add(receiver_type, elem_type)
            }
            "merge" if arg_nodes.len() == 1 => {
                let enum_type =
                    self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Self::apply_set_merge(receiver_type, &enum_type)
            }
            "subtract" if arg_nodes.len() == 1 => {
                let enum_type =
                    self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Self::apply_set_subtract(receiver_type, &enum_type)
            }
            "delete" if arg_nodes.len() == 1 => {
                let elem_type =
                    self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
                Self::apply_set_delete(receiver_type, elem_type)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_set_operation_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::type_is_set_like(receiver_type) || call_node.block().is_some() {
            return None;
        }
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        let [arg_node] = arg_nodes.as_slice() else {
            return None;
        };
        let arg_type = self.infer_node_type(class_name, arg_node, parse_result, scope);
        let receiver_elem = Self::set_element_type(receiver_type).unwrap_or(Type::Untyped);
        let arg_elem = Self::enumerable_element_type(&arg_type);
        match method_name {
            "union" | "|" | "+" => Some(Self::set_type(Self::merge_set_element_types(
                receiver_elem,
                arg_elem,
            ))),
            "intersection" | "&" => Some(Self::set_type(Self::set_intersection_element_type(
                &receiver_elem,
                &arg_elem,
            ))),
            "difference" | "-" => Some(Self::set_type(Self::set_difference_element_type(
                &receiver_elem,
                &arg_elem,
            ))),
            "^" => Some(Self::set_type(Self::set_symmetric_difference_element_type(
                &receiver_elem,
                &arg_elem,
            ))),
            _ => None,
        }
    }

    fn set_intersection_element_type(left: &Type, right: &Type) -> Type {
        if let Some(left_members) = Self::finite_set_members(left) {
            let kept: Vec<Type> = left_members
                .into_iter()
                .filter(|member| Self::type_may_overlap(member, right))
                .collect();
            return Type::from_type_vec(kept);
        }
        if let Some(right_members) = Self::finite_set_members(right) {
            let kept: Vec<Type> = right_members
                .into_iter()
                .filter(|member| Self::type_may_overlap(left, member))
                .collect();
            return Type::from_type_vec(kept);
        }
        if Self::type_may_overlap(left, right) {
            left.clone()
        } else {
            Type::Untyped
        }
    }

    fn set_difference_element_type(left: &Type, right: &Type) -> Type {
        if let Some(left_members) = Self::finite_set_members(left) {
            let kept: Vec<Type> = left_members
                .into_iter()
                .filter(|member| !Self::type_definitely_covers(right, member))
                .collect();
            return Type::from_type_vec(kept);
        }
        left.clone()
    }

    fn set_symmetric_difference_element_type(left: &Type, right: &Type) -> Type {
        match (
            Self::finite_set_members(left),
            Self::finite_set_members(right),
        ) {
            (Some(left_members), Some(right_members)) => {
                let mut kept = Vec::new();
                for member in &left_members {
                    if !right_members.contains(member) {
                        kept.push(member.clone());
                    }
                }
                for member in right_members {
                    if !left_members.contains(&member) {
                        kept.push(member);
                    }
                }
                Type::from_type_vec(kept)
            }
            _ => Self::merge_set_element_types(left.clone(), right.clone()),
        }
    }

    fn finite_set_members(ty: &Type) -> Option<Vec<Type>> {
        match ty {
            Type::Union(parts) => {
                let mut members = Vec::new();
                for part in parts {
                    let mut part_members = Self::finite_set_members(part)?;
                    members.append(&mut part_members);
                }
                Some(members)
            }
            Type::LiteralInteger(_)
            | Type::LiteralFloat(_)
            | Type::LiteralString(_)
            | Type::LiteralSymbol(_)
            | Type::True
            | Type::False
            | Type::Nil
            | Type::Tuple(_) => Some(vec![ty.clone()]),
            _ => None,
        }
    }
}
