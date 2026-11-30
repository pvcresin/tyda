//! Nodes whose type does not depend on the scope.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn literal_integer_type_from_digits(
        negative: bool,
        digits: &[u32],
    ) -> Type {
        let magnitude = match digits {
            [] => return Type::LiteralInteger(0),
            [low] => *low as u64,
            [low, high] => (*low as u64) | ((*high as u64) << 32),
            _ => return Type::Integer,
        };

        if negative {
            if magnitude < (1u64 << 63) {
                Type::LiteralInteger(-(magnitude as i64))
            } else if magnitude == (1u64 << 63) {
                Type::LiteralInteger(i64::MIN)
            } else {
                Type::Integer
            }
        } else if magnitude <= i64::MAX as u64 {
            Type::LiteralInteger(magnitude as i64)
        } else {
            Type::Integer
        }
    }

    pub(in crate::inference) fn context_free_node_type_cached(
        &mut self,
        node: &Node<'_>,
    ) -> Option<Type> {
        if self.record_hover_snapshots || !self.inline_assertion_comments.is_empty() {
            return None;
        }

        if !Self::is_context_free_cache_worthy(node) {
            return Self::infer_context_free_node_type(node);
        }

        let kind = Self::context_free_node_kind_tag(node)?;
        let loc = node.location();
        let key = (loc.start_offset(), loc.end_offset(), kind);
        if let Some(cached) = self.context_free_type_cache.get(&key) {
            return Some(cached.clone());
        }

        let ty = Self::infer_context_free_node_type(node)?;
        self.context_free_type_cache.insert(key, ty.clone());
        Some(ty)
    }

    fn is_context_free_cache_worthy(node: &Node<'_>) -> bool {
        matches!(node, Node::ArrayNode { .. } | Node::HashNode { .. })
    }

    fn context_free_node_kind_tag(node: &Node<'_>) -> Option<u8> {
        Some(match node {
            Node::NilNode { .. } => 1,
            Node::TrueNode { .. } => 2,
            Node::FalseNode { .. } => 3,
            Node::IntegerNode { .. } => 4,
            Node::FloatNode { .. } => 5,
            Node::StringNode { .. } => 6,
            Node::SymbolNode { .. } => 7,
            Node::ArrayNode { .. } => 8,
            Node::HashNode { .. } => 9,
            Node::RegularExpressionNode { .. } => 10,
            Node::RationalNode { .. } => 11,
            Node::ImaginaryNode { .. } => 12,
            Node::SourceEncodingNode { .. } => 13,
            Node::SourceFileNode { .. } => 14,
            Node::SourceLineNode { .. } => 15,
            _ => return None,
        })
    }

    pub(in crate::inference) fn infer_context_free_node_type(node: &Node<'_>) -> Option<Type> {
        let Some(_infer_guard) = InferNodeGuard::enter() else {
            return Some(Type::Untyped);
        };
        match node {
            Node::NilNode { .. }
            | Node::TrueNode { .. }
            | Node::FalseNode { .. }
            | Node::IntegerNode { .. }
            | Node::FloatNode { .. }
            | Node::StringNode { .. }
            | Node::SymbolNode { .. } => Self::literal_singleton_type_from_node(node),
            Node::ArrayNode { .. } => Self::infer_context_free_array_node_type(node),
            Node::HashNode { .. } => Self::infer_context_free_hash_node_type(node),
            Node::RegularExpressionNode { .. } => Some(Type::Class(Sym::new("Regexp"))),
            Node::RationalNode { .. } => Some(Type::Class(Sym::new("Rational"))),
            Node::ImaginaryNode { .. } => Some(Type::Class(Sym::new("Complex"))),
            Node::SourceEncodingNode { .. } => Some(Type::Class(Sym::new("Encoding"))),
            Node::SourceFileNode { .. } => Some(Type::String),
            Node::SourceLineNode { .. } => Some(Type::Integer),
            _ => None,
        }
    }

    fn infer_context_free_array_node_type(node: &Node<'_>) -> Option<Type> {
        let array_node = node.as_array_node().expect("must be ArrayNode");
        let elem_types: Vec<Type> = array_node
            .elements()
            .iter()
            .map(|elem| Self::infer_context_free_node_type(&elem))
            .collect::<Option<_>>()?;

        if elem_types.is_empty() {
            return Some(Type::Tuple(Vec::new()));
        }

        let projected = elem_types.iter().map(Self::type_complexity).sum::<usize>() + 1;
        if projected > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
            let merged = Type::from_type_vec(elem_types);
            Some(Type::Array(Some(Box::new(merged))))
        } else {
            Some(Type::Tuple(elem_types))
        }
    }

    fn infer_context_free_hash_node_type(node: &Node<'_>) -> Option<Type> {
        let hash_node = node.as_hash_node().expect("must be HashNode");
        let elements: Vec<_> = hash_node.elements().iter().collect();

        if elements.is_empty() {
            return Some(Type::Hash(
                Some(Box::new(Type::Untyped)),
                Some(Box::new(Type::Untyped)),
            ));
        }

        let mut all_static_keys = true;
        let preserve_record_shape = elements.len() <= Self::MAX_PRECISE_RECORD_LITERAL_FIELDS;
        if !preserve_record_shape {
            crate::guard_stats::hit(crate::guard_stats::Guard::RecordLiteralFields);
        }
        let mut record_fields = Vec::new();
        let mut key_types = Vec::new();
        let mut value_types = Vec::new();

        for elem in &elements {
            let Node::AssocNode { .. } = elem else {
                return None;
            };
            let assoc = elem.as_assoc_node().expect("must be AssocNode");
            if Self::assoc_uses_hash_value_omission(elem, &assoc) {
                return None;
            }
            let key = assoc.key();
            let value = assoc.value();

            let val_type = if preserve_record_shape {
                Self::infer_context_free_node_type(&value)?
            } else {
                Self::widened_static_literal_node_type(&value)
                    .or_else(|| Self::infer_context_free_node_type(&value).map(|ty| ty.widen()))?
            };

            if preserve_record_shape {
                if let Some(key) = Self::record_key_from_node(&key) {
                    record_fields.push(RecordField {
                        key,
                        value: val_type.clone(),
                        optional: false,
                    });
                } else {
                    all_static_keys = false;
                }
            } else if !matches!(key, Node::SymbolNode { .. } | Node::StringNode { .. }) {
                all_static_keys = false;
            }

            let key_type = if preserve_record_shape {
                Self::infer_context_free_node_type(&key)?
            } else {
                Self::widened_static_literal_node_type(&key)
                    .or_else(|| Self::infer_context_free_node_type(&key).map(|ty| ty.widen()))?
            };
            Type::merge_into_vec(&mut key_types, key_type);
            Type::merge_into_vec(&mut value_types, val_type);
        }

        if all_static_keys && !record_fields.is_empty() {
            Some(Type::Record(record_fields))
        } else {
            let k = Type::from_type_vec(key_types);
            let v = Type::from_type_vec(value_types);
            Some(Type::Hash(Some(Box::new(k)), Some(Box::new(v))))
        }
    }

    pub(in crate::inference) fn assoc_uses_hash_value_omission(
        node: &Node<'_>,
        assoc: &ruby_prism::AssocNode<'_>,
    ) -> bool {
        if matches!(assoc.value(), Node::ImplicitNode { .. }) {
            return true;
        }
        let assoc_loc = node.location();
        let key_loc = assoc.key().location();
        if assoc_loc.start_offset() == key_loc.start_offset()
            && assoc_loc.end_offset() == key_loc.end_offset()
        {
            return true;
        }
        let raw = std::str::from_utf8(node.location().as_slice()).unwrap_or_default();
        let trimmed = raw.trim_end();
        trimmed.ends_with(':') && !trimmed.contains("=>")
    }
}
