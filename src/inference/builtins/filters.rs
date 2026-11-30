//! Filtering methods (`select`, `reject`, `find`, `grep`, `partition`).

use crate::inference::*;

#[derive(Clone, Debug, PartialEq, Eq)]
enum CollectionFilterPredicate {
    KindOf {
        var_name: String,
        target_name: String,
        positive: bool,
    },
    RegexpMatch {
        var_name: String,
        positive: bool,
    },
    RespondTo {
        var_name: String,
        method_names: Vec<String>,
        positive: bool,
    },
    Truthy {
        var_name: String,
        positive: bool,
    },
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn refine_find_ifnone_return(
        &mut self,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        method_return: Type,
    ) -> Type {
        if !matches!(method_name, "find" | "detect") {
            return method_return;
        }

        let Some(init_type) = self.get_init_arg_type(call_node, class_name, parse_result, scope)
        else {
            return method_return;
        };
        let Type::Proc(proc_type) = init_type else {
            return method_return;
        };

        let ifnone_return = proc_type.return_type;
        match Self::without_nil(&method_return) {
            Some(found_type) => found_type.union_with(ifnone_return),
            None => ifnone_return,
        }
    }

    pub(in crate::inference) fn resolve_grep_no_block(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let elem_type = self.grep_pattern_element_type(
            class_name,
            receiver_type,
            call_node,
            method_name,
            parse_result,
            scope,
        )?;
        Some(Type::Array(Some(Box::new(elem_type))))
    }

    pub(in crate::inference) fn refine_grep_block_param_types(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<Type>> {
        if !matches!(method_name, "grep" | "grep_v") {
            return None;
        }
        let elem_type = self.grep_pattern_element_type(
            class_name,
            receiver_type,
            call_node,
            method_name,
            parse_result,
            scope,
        )?;
        Some(vec![elem_type])
    }

    fn grep_pattern_element_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg = call_node.arguments()?.arguments().iter().next()?;
        if self.node_is_regexp_pattern(class_name, &arg, parse_result, scope) {
            let receiver_type = Self::normalize_union_receiver(receiver_type);
            let elem_type = Self::enumerable_element_type(&receiver_type);
            return match method_name {
                "grep" => Self::narrow_type_by_regexp_match(&elem_type),
                "grep_v" => Self::remaining_after_regexp_match(&elem_type),
                _ => None,
            };
        }

        let target_name = self.kind_of_target_name_from_pattern(class_name, &arg, parse_result)?;
        let receiver_type = Self::normalize_union_receiver(receiver_type);
        let elem_type = Self::enumerable_element_type(&receiver_type);
        match method_name {
            "grep" => self.narrow_type_by_kind_of_filter(&elem_type, &target_name),
            "grep_v" => self.remaining_after_kind_of_target(&elem_type, &target_name),
            _ => None,
        }
    }

    fn node_is_regexp_pattern(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        match node {
            Node::RegularExpressionNode { .. } | Node::InterpolatedRegularExpressionNode { .. } => {
                true
            }
            Node::LocalVariableReadNode { .. } => Self::extract_local_var_name(node)
                .and_then(|name| scope.get(&name))
                .is_some_and(Self::type_is_regexp_like),
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                let raw = self.resolve_constant_path(node, parse_result);
                Self::type_is_regexp_like(&self.resolve_constant_type_in_scope(&raw, class_name))
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let method = String::from_utf8_lossy(call.name().as_slice());
                if !matches!(method.as_ref(), "new" | "compile" | "union") {
                    return false;
                }
                call.receiver().is_some_and(|receiver| {
                    let raw = self.resolve_constant_path(&receiver, parse_result);
                    Self::class_name_base(&raw) == "Regexp"
                })
            }
            _ => false,
        }
    }

    fn kind_of_target_name_from_pattern(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        match node {
            Node::NilNode { .. } => Some("NilClass".to_string()),
            Node::TrueNode { .. } => Some("TrueClass".to_string()),
            Node::FalseNode { .. } => Some("FalseClass".to_string()),
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                let raw = self.resolve_constant_path(node, parse_result);
                match self.resolve_constant_type_in_scope(&raw, class_name) {
                    Type::Singleton(name) | Type::Class(name) => Some(name.to_string()),
                    Type::Nil => Some("NilClass".to_string()),
                    Type::True => Some("TrueClass".to_string()),
                    Type::False => Some("FalseClass".to_string()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn remaining_after_kind_of_target(
        &mut self,
        current: &Type,
        target_name: &str,
    ) -> Option<Type> {
        if matches!(current, Type::Bool) {
            return match target_name {
                "TrueClass" => Some(Type::False),
                "FalseClass" => Some(Type::True),
                _ => Some(current.clone()),
            };
        }
        match current {
            Type::Union(parts) => {
                let mut remaining = Vec::new();
                for part in parts {
                    if !self.type_matches_kind_of_target(part, target_name) {
                        remaining.push(part.clone());
                    }
                }
                match remaining.len() {
                    0 => None,
                    1 => remaining.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(remaining)),
                }
            }
            Type::Untyped | Type::Top => Some(current.clone()),
            _ => {
                (!self.type_matches_kind_of_target(current, target_name)).then_some(current.clone())
            }
        }
    }

    pub(in crate::inference) fn narrow_type_by_respond_to_methods(
        &mut self,
        current: &Type,
        method_names: &[String],
    ) -> Option<Type> {
        let parts: Vec<&Type> = match current {
            Type::Union(parts) => parts.iter().collect(),
            _ => vec![current],
        };
        let mut changed = false;
        let mut filtered = Vec::with_capacity(parts.len());
        for part in parts {
            if self.type_responds_to_any_method(part, method_names) == Some(false) {
                changed = true;
            } else {
                filtered.push(part.clone());
            }
        }
        if !changed {
            return None;
        }
        Some(match filtered.len() {
            0 => Type::Bot,
            1 => filtered.pop().unwrap_or(Type::Bot),
            _ => Type::from_type_vec_preserve_untyped(filtered),
        })
    }

    fn remaining_after_respond_to_methods(
        &mut self,
        current: &Type,
        method_names: &[String],
    ) -> Option<Type> {
        let parts: Vec<&Type> = match current {
            Type::Union(parts) => parts.iter().collect(),
            _ => vec![current],
        };
        let mut changed = false;
        let mut remaining = Vec::with_capacity(parts.len());
        for part in parts {
            if self.type_responds_to_any_method(part, method_names) == Some(true) {
                changed = true;
            } else {
                remaining.push(part.clone());
            }
        }
        if !changed {
            return None;
        }
        Some(match remaining.len() {
            0 => Type::Bot,
            1 => remaining.pop().unwrap_or(Type::Bot),
            _ => Type::from_type_vec_preserve_untyped(remaining),
        })
    }

    pub(in crate::inference) fn type_responds_to_any_method(
        &mut self,
        ty: &Type,
        method_names: &[String],
    ) -> Option<bool> {
        let mut response = None;
        for method_name in method_names {
            let method_response = self.type_responds_to_method(ty, method_name)?;
            if response.is_some_and(|previous| previous != method_response) {
                return None;
            }
            response = Some(method_response);
        }
        response
    }

    pub(in crate::inference) fn type_responds_to_method(
        &mut self,
        ty: &Type,
        method_name: &str,
    ) -> Option<bool> {
        match ty {
            Type::Untyped | Type::Top | Type::Bot => None,
            Type::Union(parts) => {
                let mut response = None;
                for part in parts {
                    let part_response = self.type_responds_to_method(part, method_name)?;
                    if response.is_some_and(|previous| previous != part_response) {
                        return None;
                    }
                    response = Some(part_response);
                }
                response
            }
            _ => {
                if Self::is_unresolved_receiver(ty) {
                    return None;
                }
                let class_name = self.type_to_class_name(ty)?;
                self.ensure_class_available(&class_name);
                if !self.registry.has_class(&class_name) {
                    return None;
                }
                let is_singleton = matches!(ty, Type::Singleton(_));
                let has_custom_respond_to =
                    ["respond_to?", "respond_to_missing?"].iter().any(|method| {
                        self.registry
                            .resolve_method_call_owners(&class_name, method, is_singleton)
                            .iter()
                            .any(|(owner, _)| {
                                !matches!(owner.as_str(), "BasicObject" | "Kernel" | "Object")
                            })
                    });
                if has_custom_respond_to {
                    return None;
                }
                let method_owner = self
                    .registry
                    .resolve_method_call_owners(&class_name, method_name, is_singleton)
                    .into_iter()
                    .next();
                if let Some((owner, singleton)) = method_owner {
                    return Some(
                        self.registry
                            .method_visibility(&owner, method_name, singleton)
                            .is_none(),
                    );
                }
                Some(false)
            }
        }
    }

    fn narrow_type_by_regexp_match(current: &Type) -> Option<Type> {
        match current {
            Type::String | Type::LiteralString(_) | Type::Symbol | Type::LiteralSymbol(_) => {
                Some(current.clone())
            }
            Type::Untyped | Type::Top => Some(current.clone()),
            Type::Union(parts) => {
                let filtered: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::narrow_type_by_regexp_match)
                    .collect();
                match filtered.len() {
                    0 => None,
                    1 => filtered.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(filtered)),
                }
            }
            _ => None,
        }
    }

    fn remaining_after_regexp_match(current: &Type) -> Option<Type> {
        match current {
            Type::Bot => None,
            other => Some(other.clone()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn refine_select_reject_return_from_block(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        block_scope: &Scope,
        elem_type: &Type,
    ) -> Option<Type> {
        let result = self.refine_array_filter_type_from_block(
            class_name,
            receiver_type,
            method_name,
            block,
            parse_result,
            block_scope,
            elem_type,
        )?;
        Some(Self::array_filter_call_result(method_name, result))
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn refine_array_filter_type_from_block(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        block_scope: &Scope,
        elem_type: &Type,
    ) -> Option<Type> {
        if let Some(result) = self.refine_tuple_row_filter_type_from_block(
            class_name,
            receiver_type,
            method_name,
            block,
            parse_result,
            block_scope,
        ) {
            return Some(result);
        }

        let keeps_predicate_true = Self::array_filter_keeps_predicate_true(method_name)?;
        let predicate = self.collection_filter_predicate_matching_subject(
            class_name,
            block,
            parse_result,
            block_scope,
            elem_type,
        )?;

        let elem_type = match predicate {
            CollectionFilterPredicate::KindOf {
                target_name,
                positive,
                ..
            } => {
                let matched = self.narrow_type_by_kind_of_filter(elem_type, &target_name);
                let remaining = self.remaining_after_kind_of_target(elem_type, &target_name);
                if keeps_predicate_true == positive {
                    matched
                } else {
                    remaining
                }
            }
            CollectionFilterPredicate::RegexpMatch { positive, .. } => {
                let matched = Self::narrow_type_by_regexp_match(elem_type);
                let remaining = Self::remaining_after_regexp_match(elem_type);
                if keeps_predicate_true == positive {
                    matched
                } else {
                    remaining
                }
            }
            CollectionFilterPredicate::RespondTo {
                method_names,
                positive,
                ..
            } => {
                let matched = self.narrow_type_by_respond_to_methods(elem_type, &method_names);
                let remaining = self.remaining_after_respond_to_methods(elem_type, &method_names);
                if keeps_predicate_true == positive {
                    matched
                } else {
                    remaining
                }
            }
            CollectionFilterPredicate::Truthy { positive, .. } => {
                if keeps_predicate_true == positive {
                    Self::truthy_only(elem_type)
                } else {
                    Self::falsy_only(elem_type)
                }
            }
        }?;
        Some(Type::Array(Some(Box::new(elem_type))))
    }

    fn refine_tuple_row_filter_type_from_block(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        block_scope: &Scope,
    ) -> Option<Type> {
        let keeps_predicate_true = Self::array_filter_keeps_predicate_true(method_name)?;
        let named_requireds =
            Self::extract_block_required_param_infos_from_source(block, parse_result);
        if named_requireds.len() < 2 {
            return None;
        }

        let predicate =
            self.extract_collection_filter_predicate(class_name, block, parse_result, block_scope)?;
        let var_name = match &predicate {
            CollectionFilterPredicate::KindOf { var_name, .. }
            | CollectionFilterPredicate::RegexpMatch { var_name, .. }
            | CollectionFilterPredicate::RespondTo { var_name, .. }
            | CollectionFilterPredicate::Truthy { var_name, .. } => var_name,
        };
        let target_index = named_requireds
            .iter()
            .position(|(name, _, _)| name == var_name)?;
        let rows = Self::static_array_elements(receiver_type)?;

        let mut kept_rows = Vec::new();
        for row in rows {
            let Type::Tuple(mut slots) = row else {
                return None;
            };
            let slot_type = slots.get(target_index).cloned().unwrap_or(Type::Nil);
            let Some(kept_slot) = self.filter_type_by_collection_predicate(
                &slot_type,
                &predicate,
                keeps_predicate_true,
            ) else {
                continue;
            };
            if target_index < slots.len() {
                slots[target_index] = kept_slot;
            }
            kept_rows.push(Type::Tuple(slots));
        }

        let elem_type = Self::tuple_rows_element_type(&kept_rows).unwrap_or(Type::Untyped);
        Some(Type::Array(Some(Box::new(elem_type))))
    }

    fn filter_type_by_collection_predicate(
        &mut self,
        elem_type: &Type,
        predicate: &CollectionFilterPredicate,
        keeps_predicate_true: bool,
    ) -> Option<Type> {
        match predicate {
            CollectionFilterPredicate::KindOf {
                target_name,
                positive,
                ..
            } => {
                if keeps_predicate_true == *positive {
                    self.narrow_type_by_kind_of_filter(elem_type, target_name)
                } else {
                    self.remaining_after_kind_of_target(elem_type, target_name)
                }
            }
            CollectionFilterPredicate::RegexpMatch { positive, .. } => {
                if keeps_predicate_true == *positive {
                    Self::narrow_type_by_regexp_match(elem_type)
                } else {
                    Self::remaining_after_regexp_match(elem_type)
                }
            }
            CollectionFilterPredicate::RespondTo {
                method_names,
                positive,
                ..
            } => {
                if keeps_predicate_true == *positive {
                    self.narrow_type_by_respond_to_methods(elem_type, method_names)
                } else {
                    self.remaining_after_respond_to_methods(elem_type, method_names)
                }
            }
            CollectionFilterPredicate::Truthy { positive, .. } => {
                if keeps_predicate_true == *positive {
                    Self::truthy_only(elem_type)
                } else {
                    Self::falsy_only(elem_type)
                }
            }
        }
    }

    pub(in crate::inference) fn array_filter_keeps_predicate_true(
        method_name: &str,
    ) -> Option<bool> {
        match method_name {
            "select" | "filter" | "find_all" | "select!" | "filter!" | "keep_if" => Some(true),
            "reject" | "reject!" | "delete_if" => Some(false),
            _ => None,
        }
    }

    pub(in crate::inference) fn array_filter_updates_receiver_shape(method_name: &str) -> bool {
        matches!(
            method_name,
            "select!" | "filter!" | "reject!" | "delete_if" | "keep_if"
        )
    }

    pub(in crate::inference) fn array_filter_call_result(method_name: &str, result: Type) -> Type {
        if matches!(method_name, "select!" | "filter!" | "reject!") {
            result.union_with(Type::Nil)
        } else {
            result
        }
    }

    pub(in crate::inference) fn hash_filter_call_result(
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        if !matches!(
            method_name,
            "select"
                | "filter"
                | "reject"
                | "select!"
                | "filter!"
                | "reject!"
                | "delete_if"
                | "keep_if"
        ) {
            return None;
        }

        let result = Self::hash_filter_receiver_type(receiver_type)?;
        if matches!(method_name, "select!" | "filter!" | "reject!") {
            Some(result.union_with(Type::Nil))
        } else {
            Some(result)
        }
    }

    pub(in crate::inference) fn hash_filter_receiver_type(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Record(_) | Type::Hash(_, _) => {
                let (key_type, value_type) = Self::exact_key_value_types_of(receiver_type);
                Some(Type::Hash(
                    Some(Box::new(key_type)),
                    Some(Box::new(value_type)),
                ))
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::hash_filter_receiver_type)
                    .collect();
                (!resolved.is_empty()).then(|| Type::from_type_vec_preserve_untyped(resolved))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn refine_partition_return_from_block(
        &mut self,
        class_name: &str,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        block_scope: &Scope,
        elem_type: &Type,
    ) -> Option<Type> {
        if method_name != "partition" {
            return None;
        }
        let predicate = self.collection_filter_predicate_matching_subject(
            class_name,
            block,
            parse_result,
            block_scope,
            elem_type,
        )?;

        let (true_elem, false_elem) =
            self.partition_elem_types_from_predicate(elem_type, predicate)?;
        Some(Self::partition_tuple_type(true_elem, false_elem))
    }

    pub(in crate::inference) fn refine_find_return_from_block(
        &mut self,
        class_name: &str,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        block_scope: &Scope,
        elem_type: &Type,
    ) -> Option<Type> {
        if !matches!(method_name, "find" | "detect") {
            return None;
        }
        let predicate = self.collection_filter_predicate_matching_subject(
            class_name,
            block,
            parse_result,
            block_scope,
            elem_type,
        )?;
        let found_elem = self.find_elem_type_from_predicate(elem_type, predicate);
        Some(found_elem.union_with(Type::Nil))
    }

    fn collection_filter_predicate_matching_subject(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        block_scope: &Scope,
        elem_type: &Type,
    ) -> Option<CollectionFilterPredicate> {
        if !Self::collection_filter_can_refine(elem_type) {
            return None;
        }
        let subject_name = self.collection_filter_block_subject_name(block, parse_result)?;
        let predicate =
            self.extract_collection_filter_predicate(class_name, block, parse_result, block_scope)?;
        let var_name = match &predicate {
            CollectionFilterPredicate::KindOf { var_name, .. }
            | CollectionFilterPredicate::RegexpMatch { var_name, .. }
            | CollectionFilterPredicate::RespondTo { var_name, .. }
            | CollectionFilterPredicate::Truthy { var_name, .. } => var_name,
        };
        if *var_name != subject_name {
            return None;
        }
        Some(predicate)
    }

    fn find_elem_type_from_predicate(
        &mut self,
        elem_type: &Type,
        predicate: CollectionFilterPredicate,
    ) -> Type {
        match predicate {
            CollectionFilterPredicate::KindOf {
                target_name,
                positive,
                ..
            } => {
                let selected = if positive {
                    self.narrow_type_by_kind_of_filter(elem_type, &target_name)
                } else {
                    self.remaining_after_kind_of_target(elem_type, &target_name)
                };
                selected.unwrap_or(Type::Nil)
            }
            CollectionFilterPredicate::RegexpMatch { positive, .. } => {
                let selected = if positive {
                    Self::narrow_type_by_regexp_match(elem_type)
                } else {
                    Self::remaining_after_regexp_match(elem_type)
                };
                selected.unwrap_or(Type::Nil)
            }
            CollectionFilterPredicate::RespondTo {
                method_names,
                positive,
                ..
            } => {
                let selected = if positive {
                    self.narrow_type_by_respond_to_methods(elem_type, &method_names)
                } else {
                    self.remaining_after_respond_to_methods(elem_type, &method_names)
                };
                selected.unwrap_or(Type::Nil)
            }
            CollectionFilterPredicate::Truthy { positive, .. } => {
                let selected = if positive {
                    Self::truthy_only(elem_type)
                } else {
                    Self::falsy_only(elem_type)
                };
                selected.unwrap_or(Type::Nil)
            }
        }
    }

    fn partition_elem_types_from_predicate(
        &mut self,
        elem_type: &Type,
        predicate: CollectionFilterPredicate,
    ) -> Option<(Type, Type)> {
        match predicate {
            CollectionFilterPredicate::KindOf {
                target_name,
                positive,
                ..
            } => {
                let matched = self.narrow_type_by_kind_of_filter(elem_type, &target_name)?;
                let remaining = self.remaining_after_kind_of_target(elem_type, &target_name)?;
                if positive {
                    Some((matched, remaining))
                } else {
                    Some((remaining, matched))
                }
            }
            CollectionFilterPredicate::RegexpMatch { positive, .. } => {
                let matched = Self::narrow_type_by_regexp_match(elem_type)?;
                let remaining = Self::remaining_after_regexp_match(elem_type)?;
                if positive {
                    Some((matched, remaining))
                } else {
                    Some((remaining, matched))
                }
            }
            CollectionFilterPredicate::RespondTo {
                method_names,
                positive,
                ..
            } => {
                let matched = self.narrow_type_by_respond_to_methods(elem_type, &method_names)?;
                let remaining =
                    self.remaining_after_respond_to_methods(elem_type, &method_names)?;
                if positive {
                    Some((matched, remaining))
                } else {
                    Some((remaining, matched))
                }
            }
            CollectionFilterPredicate::Truthy { positive, .. } => {
                let truthy = Self::truthy_only(elem_type)?;
                let falsy = Self::falsy_only(elem_type)?;
                if positive {
                    Some((truthy, falsy))
                } else {
                    Some((falsy, truthy))
                }
            }
        }
    }

    pub(in crate::inference) fn partition_tuple_type(true_elem: Type, false_elem: Type) -> Type {
        Type::Tuple(vec![
            Type::Array(Some(Box::new(true_elem))),
            Type::Array(Some(Box::new(false_elem))),
        ])
    }

    fn collection_filter_can_refine(elem_type: &Type) -> bool {
        match elem_type {
            Type::Bool | Type::True | Type::False | Type::Nil => true,
            Type::Union(parts) => {
                parts
                    .iter()
                    .filter(|part| !matches!(part, Type::Untyped | Type::Todo | Type::Top))
                    .take(2)
                    .count()
                    >= 2
            }
            _ => false,
        }
    }

    fn collection_filter_block_subject_name(
        &self,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        let named_requireds =
            Self::extract_block_required_param_infos_from_source(block, parse_result);
        if !named_requireds.is_empty() {
            return (named_requireds.len() == 1).then(|| named_requireds[0].0.clone());
        }

        if let Some(params_node) = block.parameters() {
            if let Some(numbered) = params_node.as_numbered_parameters_node() {
                return (numbered.maximum() == 1).then(|| "_1".to_string());
            }
            if params_node.as_it_parameters_node().is_some() {
                return Some("it".to_string());
            }
            return None;
        }
        self.supports_it_parameter().then(|| "it".to_string())
    }

    fn extract_collection_filter_predicate(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<CollectionFilterPredicate> {
        let body = block.body()?;
        let predicate = if let Node::StatementsNode { .. } = &body {
            let statements = body.as_statements_node()?;
            let mut body_nodes = statements.body().iter();
            let first = body_nodes.next()?;
            if body_nodes.next().is_some() {
                return None;
            }
            first
        } else {
            body
        };
        self.extract_collection_filter_predicate_node(
            class_name,
            &predicate,
            parse_result,
            scope,
            true,
        )
    }

    fn extract_collection_filter_predicate_node(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        positive: bool,
    ) -> Option<CollectionFilterPredicate> {
        if let Some(var_name) = Self::extract_local_var_name(predicate) {
            return Some(CollectionFilterPredicate::Truthy { var_name, positive });
        }

        let call = predicate.as_call_node()?;
        let method = String::from_utf8_lossy(call.name().as_slice()).to_string();
        if method == "!" {
            let receiver = call.receiver()?;
            return self.extract_collection_filter_predicate_node(
                class_name,
                &receiver,
                parse_result,
                scope,
                !positive,
            );
        }
        if method == "nil?" {
            let receiver = call.receiver()?;
            let var_name = Self::extract_local_var_name_in_scope(&receiver, scope)?;
            return Some(CollectionFilterPredicate::KindOf {
                var_name,
                target_name: "NilClass".to_string(),
                positive,
            });
        }
        if call.receiver().is_none()
            && call.arguments().is_none()
            && call.block().is_none()
            && let Some(var_name) = Self::extract_local_var_name_in_scope(predicate, scope)
        {
            return Some(CollectionFilterPredicate::Truthy { var_name, positive });
        }
        if let Some(var_name) = self.regexp_filter_subject_name_from_call(
            class_name,
            &call,
            method.as_str(),
            parse_result,
            scope,
        ) {
            return Some(CollectionFilterPredicate::RegexpMatch { var_name, positive });
        }
        if method == "respond_to?" {
            let receiver = call.receiver()?;
            let var_name = Self::extract_local_var_name_in_scope(&receiver, scope)?;
            let first_arg = call.arguments()?.arguments().iter().next()?;
            let method_names =
                self.static_dispatch_names_from_arg(class_name, &first_arg, parse_result, scope)?;
            return Some(CollectionFilterPredicate::RespondTo {
                var_name,
                method_names,
                positive,
            });
        }
        if !matches!(method.as_str(), "is_a?" | "kind_of?") {
            return None;
        }
        let receiver = call.receiver()?;
        let var_name = Self::extract_local_var_name_in_scope(&receiver, scope)?;
        let first_arg = call.arguments()?.arguments().iter().next()?;
        let target_name =
            self.kind_of_target_name_from_pattern(class_name, &first_arg, parse_result)?;
        Some(CollectionFilterPredicate::KindOf {
            var_name,
            target_name,
            positive,
        })
    }

    fn regexp_filter_subject_name_from_call(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        method: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<String> {
        match method {
            "=~" => self.regexp_binary_subject_name(class_name, call, parse_result, scope),
            "===" => {
                let receiver = call.receiver()?;
                if !self.node_is_regexp_pattern(class_name, &receiver, parse_result, scope) {
                    return None;
                }
                let arg = call.arguments()?.arguments().iter().next()?;
                Self::extract_local_var_name_in_scope(&arg, scope)
            }
            "match" | "match?" => {
                let receiver = call.receiver()?;
                if self.node_is_regexp_pattern(class_name, &receiver, parse_result, scope) {
                    let arg = call.arguments()?.arguments().iter().next()?;
                    return Self::extract_local_var_name_in_scope(&arg, scope);
                }
                let arg = call.arguments()?.arguments().iter().next()?;
                self.node_is_regexp_pattern(class_name, &arg, parse_result, scope)
                    .then(|| Self::extract_local_var_name_in_scope(&receiver, scope))
                    .flatten()
            }
            _ => None,
        }
    }

    fn regexp_binary_subject_name(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<String> {
        let receiver = call.receiver()?;
        let arg = call.arguments()?.arguments().iter().next()?;
        if self.node_is_regexp_pattern(class_name, &arg, parse_result, scope) {
            return Self::extract_local_var_name_in_scope(&receiver, scope);
        }
        if self.node_is_regexp_pattern(class_name, &receiver, parse_result, scope) {
            return Self::extract_local_var_name_in_scope(&arg, scope);
        }
        None
    }

    pub(in crate::inference) fn without_nil(ty: &Type) -> Option<Type> {
        match ty {
            Type::Union(parts) => {
                let non_nil: Vec<Type> = parts
                    .iter()
                    .filter(|t| !matches!(t, Type::Nil))
                    .cloned()
                    .collect();
                if non_nil.is_empty() {
                    None
                } else {
                    Some(Type::from_type_vec_preserve_untyped(non_nil))
                }
            }
            Type::Nil => None,
            other => Some(other.clone()),
        }
    }
}
