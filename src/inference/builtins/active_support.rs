//! Core extensions from Active Support.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_active_support_block_method(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !self.rails_feature_enabled() || !matches!(method_name, "index_by" | "index_with") {
            return None;
        }
        let block = call_node.block()?.as_block_node()?;
        let receiver_type = Self::normalize_union_receiver(receiver_type);
        let elem_type = Self::extract_element_type(&receiver_type);
        let (block_return_type, control_type) = self.infer_block_return_with_param_types(
            class_name,
            &block,
            std::slice::from_ref(&elem_type),
            parse_result,
            scope,
        );
        let result = match method_name {
            "index_by" => Type::Hash(Some(Box::new(block_return_type)), Some(Box::new(elem_type))),
            "index_with" => {
                Type::Hash(Some(Box::new(elem_type)), Some(Box::new(block_return_type)))
            }
            _ => return None,
        };
        Some(Self::include_optional_control_type(result, &control_type))
    }

    pub(in crate::inference) fn resolve_active_support_no_block_method(
        &self,
        receiver_type: &Type,
        method_name: &str,
        call_arg_types: &[Type],
    ) -> Option<Type> {
        if !self.rails_feature_enabled() {
            return None;
        }
        match method_name {
            "index_with" => {
                let receiver_type = Self::normalize_union_receiver(receiver_type);
                let elem_type = Self::extract_element_type(&receiver_type);
                let value_type = call_arg_types.first().cloned().unwrap_or(Type::Untyped);
                Some(Type::Hash(
                    Some(Box::new(elem_type)),
                    Some(Box::new(value_type)),
                ))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn active_support_array_wrap_type(arg_type: Type) -> Type {
        match arg_type {
            Type::Nil => Type::Tuple(Vec::new()),
            Type::Array(_) | Type::Tuple(_) => arg_type,
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(Self::active_support_array_wrap_type)
                    .collect(),
            ),
            other => Type::Array(Some(Box::new(other))),
        }
    }

    pub(in crate::inference) fn active_support_compact_blank_type(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Tuple(elems) => {
                let mut kept = Vec::new();
                let mut exact_length = true;
                for elem in elems {
                    if let Some(ty) = Self::compact_blank_element_type(elem) {
                        if Self::type_may_be_blank(elem) {
                            exact_length = false;
                        }
                        kept.push(ty);
                    }
                }
                if exact_length {
                    Type::Tuple(kept)
                } else {
                    Type::Array(Some(Box::new(Type::from_type_vec_preserve_untyped(kept))))
                }
            }
            Type::Array(Some(inner)) => Self::compact_blank_element_type(inner)
                .map(|ty| Type::Array(Some(Box::new(ty))))
                .unwrap_or_else(|| Type::Tuple(Vec::new())),
            Type::Array(None) => receiver_type.clone(),
            Type::Record(fields) => {
                let compacted = fields
                    .iter()
                    .filter_map(|field| {
                        Self::compact_blank_element_type(&field.value).map(|value| RecordField {
                            key: field.key.clone(),
                            value,
                            optional: field.optional || Self::type_may_be_blank(&field.value),
                        })
                    })
                    .collect();
                Type::Record(compacted)
            }
            Type::Hash(key, Some(value)) => Self::compact_blank_element_type(value)
                .map(|value| Type::Hash(key.clone(), Some(Box::new(value))))
                .unwrap_or_else(|| Type::Record(Vec::new())),
            Type::Hash(_, None) => receiver_type.clone(),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(Self::active_support_compact_blank_type)
                    .collect(),
            ),
            _ => receiver_type.clone(),
        }
    }

    fn compact_blank_element_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Nil | Type::False => None,
            Type::LiteralString(value) if value.is_empty() => None,
            Type::Tuple(elems) if elems.is_empty() => None,
            Type::Record(fields) if fields.is_empty() => None,
            Type::Union(parts) => {
                let kept: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::compact_blank_element_type)
                    .collect();
                (!kept.is_empty()).then(|| Type::from_type_vec_preserve_untyped(kept))
            }
            _ => Some(ty.clone()),
        }
    }

    fn type_may_be_blank(ty: &Type) -> bool {
        match ty {
            Type::Nil | Type::False => true,
            Type::String
            | Type::Array(_)
            | Type::Hash(_, _)
            | Type::Untyped
            | Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockYieldRef(..)
            | Type::BlockCallRef(..)
            | Type::BlockReturnRef
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _) => true,
            Type::LiteralString(value) => value.is_empty(),
            Type::Tuple(elems) => elems.is_empty(),
            Type::Record(fields) => fields.is_empty(),
            Type::Union(parts) => parts.iter().any(Self::type_may_be_blank),
            _ => false,
        }
    }
}
