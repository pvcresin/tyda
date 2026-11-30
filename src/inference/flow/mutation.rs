//! In-place changes to arrays, hashes, and aliased values.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    /// Writes the value an in-place change (`<<`, `[]=`, `merge!`) leaves in `target`, which
    /// held `existing` before it.
    /// An array or tuple, maybe `nil`, with at least one array member.
    fn is_array_or_nil(ty: &Type) -> bool {
        let members = match ty {
            Type::Union(parts) => parts.as_slice(),
            other => std::slice::from_ref(other),
        };
        members
            .iter()
            .any(|member| matches!(member, Type::Tuple(_) | Type::Array(Some(_))))
            && members
                .iter()
                .all(|member| matches!(member, Type::Tuple(_) | Type::Array(Some(_)) | Type::Nil))
    }

    /// `existing` after `appended` elements were added any number of times. The elements already
    /// there merge as an array's elements do; the appended ones keep an `untyped` member, as a
    /// tuple element would.
    fn array_of_any_length(existing: &Type, appended: Vec<Type>) -> Type {
        let mut kept = Vec::new();
        let mut others = Vec::new();
        let members = match existing {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        for member in members {
            match member {
                Type::Tuple(items) => kept.extend(items),
                Type::Array(Some(inner)) => kept.push(*inner),
                other => others.push(other),
            }
        }
        let mut elements = appended;
        if !kept.is_empty() {
            elements.push(Type::from_type_vec(kept));
        }
        others.push(Type::Array(Some(Box::new(
            Type::from_type_vec_preserve_untyped(elements),
        ))));
        Type::from_type_vec_preserve_untyped(others)
    }

    pub(in crate::inference) fn write_alias_target(
        &mut self,
        class_name: &str,
        scope: &mut Scope,
        target: &AliasTarget,
        existing: &Type,
        ty: Type,
    ) {
        match target {
            AliasTarget::Local(name) => {
                scope.set(name, ty.clone());
            }
            AliasTarget::Ivar(name) => {
                if !scope.singleton_dispatch {
                    // Parameter refs already in the value are `initialize`'s; only refs the
                    // change adds name this method's parameters.
                    let inherits_param_refs = self
                        .registry
                        .lookup_ivar_type(class_name, name)
                        .is_some_and(|current| {
                            TypeRegistry::type_contains_param_ref_static(&current)
                        });
                    let changed = if inherits_param_refs {
                        ty.clone()
                    } else {
                        Self::ivar_value_outside_initialize(scope, ty.clone())
                    };
                    // The change reaches only the object the ivar held here; values other
                    // writes leave in it (`@x = nil` in `initialize`) stay.
                    let summary = match self.registry.lookup_ivar_type(class_name, name) {
                        Some(Type::Union(members)) if !matches!(existing, Type::Union(_)) => {
                            let mut parts: Vec<Type> = members
                                .into_iter()
                                .filter(|member| member != existing)
                                .collect();
                            parts.push(changed);
                            Type::from_type_vec(parts)
                        }
                        _ => changed,
                    };
                    if !self.replaying_method_body
                        && let Some(method_name) = scope.method_name.as_deref()
                        && method_name != "initialize"
                    {
                        let before = self.registry.lookup_ivar_type(class_name, name);
                        self.ivar_mutations_by_method
                            .entry((class_name.to_string(), method_name.to_string()))
                            .or_default()
                            .push((name.clone(), before, summary.clone()));
                    }
                    self.registry.replace_ivar_type(class_name, name, summary);
                } else {
                    self.write_singleton_ivar_after_change(class_name, scope, name, existing, &ty);
                }
                // A later read in the same method sees the value after the in-place change.
                if scope.self_facts.contains_key(name) {
                    scope.set_self_fact(name, ty.clone());
                }
            }
            AliasTarget::Constant { owner, name } => {
                self.set_constant_value(owner, name, ty.clone(), None, ConstantAlias::None);
            }
        }
        self.sync_alias_views(scope, target, &ty);
    }

    /// A singleton method may run any number of times after the class body set the ivar, so an
    /// array it changes in place holds the elements of every version, in any number.
    fn write_singleton_ivar_after_change(
        &mut self,
        class_name: &str,
        scope: &Scope,
        name: &str,
        existing: &Type,
        changed: &Type,
    ) {
        if !changed.is_array_or_tuple() {
            return;
        }
        let changed = Self::value_stored_outside_method(scope, changed.clone());
        // Other writes (`@hooks = nil` elsewhere) stay in the value.
        let stored = self
            .singleton_ivars
            .get(&(class_name.to_string(), name.to_string()))
            .map(|types| Type::from_type_vec_preserve_untyped(types.clone()))
            .or_else(|| self.registry.lookup_singleton_ivar_type(class_name, name));
        let before = match stored {
            Some(stored) => Type::from_type_vec_preserve_untyped(vec![stored, existing.clone()]),
            None => existing.clone(),
        };
        let summary = Type::array_after_changes_any_times(&before, &changed);
        self.singleton_ivars.insert(
            (class_name.to_string(), name.to_string()),
            vec![summary.clone()],
        );
        let exported = if Self::type_complexity(&summary) <= Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
            summary
        } else {
            Type::Untyped
        };
        self.registry
            .replace_singleton_ivar_type(class_name, name, exported);
    }

    /// `@x << v` in a singleton method on an ivar this file never gave a value: another file may
    /// set it to an array, so the change waits for the merge
    /// (`TypeRegistry::apply_pending_ivar_appends`).
    fn record_pending_ivar_append(
        &mut self,
        class_name: &str,
        ivar_read: &ruby_prism::InstanceVariableReadNode<'_>,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let Some(appended) = self.mutating_receiver_type_for_call(
            class_name,
            &Type::Tuple(Vec::new()),
            call_node,
            method_name,
            parse_result,
            scope,
        ) else {
            return;
        };
        if !appended.is_array_or_tuple() || appended == Type::Tuple(Vec::new()) {
            return;
        }
        let appended = Self::value_stored_outside_method(scope, appended);
        let ivar = Sym::new(String::from_utf8_lossy(ivar_read.name().as_slice()));
        self.registry.add_pending_ivar_append(
            class_name,
            crate::registry::PendingIvarAppend { ivar, appended },
        );
    }

    /// A value a method puts into an ivar, as other methods read it: they do not know this
    /// method's parameters or block.
    fn value_stored_outside_method(scope: &Scope, value: Type) -> Type {
        Self::substitute_block_return_ref(
            Self::ivar_value_outside_initialize(scope, value),
            &Type::Untyped,
        )
    }

    fn is_exact_array_like(ty: &Type) -> bool {
        matches!(ty, Type::Tuple(_) | Type::Array(_))
    }

    pub(crate) const TUPLE_PUSH_COMPLEXITY_LIMIT: usize = 64;

    pub(crate) const TYPE_COMPLEXITY_DEPTH_LIMIT: usize = 8;

    fn apply_array_push(existing: Type, arg_ty: Type) -> Type {
        match existing {
            Type::Tuple(mut elems) => {
                let projected_complexity = elems.iter().map(Self::type_complexity).sum::<usize>()
                    + Self::type_complexity(&arg_ty)
                    + 1;
                if projected_complexity > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
                    elems.push(arg_ty);
                    let merged = Type::from_type_vec(elems);
                    return Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))));
                }
                elems.push(arg_ty);
                Type::Tuple(elems)
            }
            Type::Array(Some(inner)) => {
                let merged = Self::array_element_with(*inner, vec![arg_ty]);
                Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))))
            }
            Type::Array(None) => Type::Array(Some(Box::new(arg_ty))),
            other => other,
        }
    }

    /// An array's element type once `added` elements join it. An `untyped` element stands for
    /// elements not known yet, so it stays: dropping it would settle the array as holding only
    /// the added ones.
    fn array_element_with(inner: Type, added: Vec<Type>) -> Type {
        if inner == Type::Untyped || inner.has_untyped_member() {
            let mut parts = vec![inner];
            parts.extend(added);
            Type::from_type_vec_preserve_untyped(parts)
        } else {
            added.into_iter().fold(inner, Type::union_with)
        }
    }

    fn apply_array_push_many(existing: Type, arg_types: Vec<Type>) -> Type {
        arg_types.into_iter().fold(existing, Self::apply_array_push)
    }

    fn apply_array_unshift(existing: Type, arg_types: Vec<Type>) -> Type {
        if arg_types.is_empty() {
            return existing;
        }

        match existing {
            Type::Tuple(elems) => {
                let projected_complexity = elems
                    .iter()
                    .chain(arg_types.iter())
                    .map(Self::type_complexity)
                    .sum::<usize>()
                    + 1;
                if projected_complexity > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
                    let merged = Type::from_type_vec(arg_types.into_iter().chain(elems).collect());
                    return Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))));
                }
                Type::Tuple(arg_types.into_iter().chain(elems).collect())
            }
            Type::Array(Some(inner)) => {
                let merged = Self::array_element_with(*inner, arg_types);
                Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))))
            }
            Type::Array(None) => Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                Type::from_type_vec(arg_types),
            )))),
            Type::Union(parts) => Self::union_preserving_array_variants(
                parts
                    .into_iter()
                    .map(|part| Self::apply_array_unshift(part, arg_types.clone()))
                    .collect(),
            ),
            other => other,
        }
    }

    fn apply_array_concat(existing: Type, arg_ty: Type) -> Type {
        if let Some(arg_elem) = Self::array_concat_union_element_type(&arg_ty) {
            return Self::apply_array_concat_element(existing, arg_elem);
        }

        match (existing, arg_ty) {
            (Type::Tuple(mut elems), Type::Tuple(args)) => {
                elems.extend(args);
                let projected_complexity = elems.iter().map(Self::type_complexity).sum::<usize>();
                if projected_complexity > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
                    let merged = Type::from_type_vec(elems);
                    Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))))
                } else {
                    Type::Tuple(elems)
                }
            }
            (Type::Tuple(elems), Type::Array(Some(inner))) => {
                let mut elem_types = elems;
                elem_types.push(*inner);
                Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                    Type::from_type_vec(elem_types),
                ))))
            }
            (Type::Array(Some(inner)), Type::Tuple(args)) => Type::Array(Some(Box::new(
                Self::cap_collection_growth_type(Self::array_element_with(*inner, args)),
            ))),
            (Type::Array(Some(inner)), Type::Array(Some(arg_inner))) => {
                Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                    Self::array_element_with(*inner, vec![*arg_inner]),
                ))))
            }
            (Type::Array(None), Type::Tuple(args)) => {
                Type::Array(Some(Box::new(Type::from_type_vec(args))))
            }
            (Type::Array(None), Type::Array(Some(inner))) => Type::Array(Some(inner)),
            // Another method's return adds its elements once the returns are known, as
            // `push(*arg)` does; an argument of unknown shape adds elements of unknown type.
            (existing @ (Type::Tuple(_) | Type::Array(_)), arg_ty)
                if !matches!(arg_ty, Type::Tuple(_) | Type::Array(_)) =>
            {
                let element = if Self::is_part_of_method_return(&arg_ty) {
                    Type::SplatRef(Box::new(Type::Tuple(vec![arg_ty])))
                } else {
                    Type::Untyped
                };
                Self::apply_array_concat_element(existing, element)
            }
            (existing, _) => existing,
        }
    }

    /// A method's return, or a part of it taken by destructuring, which resolves once every
    /// return is known.
    pub(in crate::inference) fn is_part_of_method_return(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..) => true,
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _) => Self::is_part_of_method_return(subject),
            _ => false,
        }
    }

    fn array_concat_union_element_type(arg_ty: &Type) -> Option<Type> {
        let Type::Union(parts) = arg_ty else {
            return None;
        };
        let mut elem_types = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                Type::Tuple(elems) => elem_types.push(Type::from_type_vec(elems.clone())),
                Type::Array(Some(inner)) => elem_types.push(inner.as_ref().clone()),
                Type::Array(None) => elem_types.push(Type::Untyped),
                _ => return None,
            }
        }
        Some(Type::from_type_vec(elem_types))
    }

    fn apply_array_concat_element(existing: Type, arg_elem: Type) -> Type {
        match existing {
            Type::Tuple(mut elems) => {
                elems.push(arg_elem);
                Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                    Type::from_type_vec(elems),
                ))))
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                Self::cap_collection_growth_type(Self::array_element_with(*inner, vec![arg_elem])),
            ))),
            Type::Array(None) => Type::Array(Some(Box::new(arg_elem))),
            other => other,
        }
    }

    /// The array once elements of unknown type join it. `Array[untyped]` with no element
    /// type would read as an array with no elements yet.
    pub(in crate::inference) fn array_with_unknown_elements(existing: Type) -> Type {
        let mut elems = match existing {
            Type::Tuple(elems) => elems,
            Type::Array(Some(inner)) => vec![*inner],
            Type::Array(None) => Vec::new(),
            Type::Union(parts) => {
                return Type::from_type_vec_preserve_untyped(
                    parts
                        .into_iter()
                        .map(Self::array_with_unknown_elements)
                        .collect(),
                );
            }
            other => return other,
        };
        elems.push(Type::Untyped);
        Type::Array(Some(Box::new(Self::cap_collection_growth_type(
            Type::from_type_vec_preserve_untyped(elems),
        ))))
    }

    fn apply_array_concat_many(existing: Type, arg_types: Vec<Type>) -> Type {
        arg_types
            .into_iter()
            .fold(existing, Self::apply_array_concat)
    }

    fn apply_array_insert(existing: Type, index_type: &Type, arg_types: Vec<Type>) -> Type {
        if arg_types.is_empty() {
            return existing;
        }

        match existing {
            Type::Tuple(mut elems) => {
                let Type::LiteralInteger(index) = index_type else {
                    elems.extend(arg_types);
                    return Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                        Type::from_type_vec(elems),
                    ))));
                };
                let Ok(index) = usize::try_from(*index) else {
                    elems.extend(arg_types);
                    return Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                        Type::from_type_vec(elems),
                    ))));
                };
                if index > elems.len() {
                    elems.push(Type::Nil);
                    elems.extend(arg_types);
                    return Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                        Type::from_type_vec(elems),
                    ))));
                }
                let projected_complexity = elems
                    .iter()
                    .chain(arg_types.iter())
                    .map(Self::type_complexity)
                    .sum::<usize>()
                    + 1;
                if projected_complexity > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
                    elems.splice(index..index, arg_types);
                    let merged = Type::from_type_vec(elems);
                    return Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))));
                }
                elems.splice(index..index, arg_types);
                Type::Tuple(elems)
            }
            Type::Array(Some(inner)) => {
                let merged = Self::array_element_with(*inner, arg_types);
                Type::Array(Some(Box::new(Self::cap_collection_growth_type(merged))))
            }
            Type::Array(None) => Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                Type::from_type_vec(arg_types),
            )))),
            Type::Union(parts) => Self::union_preserving_array_variants(
                parts
                    .into_iter()
                    .map(|part| Self::apply_array_insert(part, index_type, arg_types.clone()))
                    .collect(),
            ),
            other => other,
        }
    }

    fn apply_array_replace(existing: Type, arg_type: Type) -> Type {
        match arg_type {
            Type::Tuple(_) | Type::Array(_) => arg_type,
            Type::Union(parts) if parts.iter().all(Self::is_array_like_type) => {
                Self::union_preserving_array_variants(parts)
            }
            _ => existing,
        }
    }

    fn apply_array_index_write(existing: Type, key_type: Type, value: Type) -> Type {
        match existing {
            Type::Tuple(mut elems) => match key_type {
                Type::LiteralInteger(index) if index >= 0 && (index as usize) < elems.len() => {
                    elems[index as usize] = value;
                    Type::Tuple(elems)
                }
                Type::LiteralInteger(index) if index >= 0 && (index as usize) == elems.len() => {
                    Self::apply_array_push(Type::Tuple(elems), value)
                }
                _ => {
                    elems.push(value);
                    Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                        Type::from_type_vec(elems),
                    ))))
                }
            },
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                Self::cap_collection_growth_type(inner.union_with(value)),
            ))),
            Type::Array(None) => Type::Array(Some(Box::new(value))),
            other => other,
        }
    }

    /// A slice takes an Array value's elements and any other value as one element.
    fn apply_array_slice_write(existing: Type, value: Type) -> Type {
        let mut elems = match existing {
            Type::Tuple(elems) => elems,
            Type::Array(Some(inner)) => vec![*inner],
            _ => Vec::new(),
        };
        match value {
            Type::Tuple(values) => elems.extend(values),
            Type::Array(Some(inner)) => elems.push(*inner),
            Type::Array(None) => elems.push(Type::Untyped),
            other => elems.push(other),
        }
        Type::Array(Some(Box::new(Self::cap_collection_growth_type(
            Type::from_type_vec_preserve_untyped(elems),
        ))))
    }

    pub(in crate::inference) fn cap_collection_growth_type(ty: Type) -> Type {
        if Self::type_complexity(&ty) > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
            Type::Untyped
        } else {
            ty
        }
    }

    pub(in crate::inference) fn type_complexity(ty: &Type) -> usize {
        Self::type_complexity_inner(ty, 0)
    }

    fn type_complexity_inner(ty: &Type, depth: usize) -> usize {
        if depth > Self::TYPE_COMPLEXITY_DEPTH_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexityDepth);
            return Self::TUPLE_PUSH_COMPLEXITY_LIMIT + 1;
        }
        match ty {
            Type::Tuple(elems) => {
                1 + elems
                    .iter()
                    .map(|t| Self::type_complexity_inner(t, depth + 1))
                    .sum::<usize>()
            }
            Type::Array(Some(inner)) => 1 + Self::type_complexity_inner(inner, depth + 1),
            Type::Hash(Some(k), Some(v)) => {
                1 + Self::type_complexity_inner(k, depth + 1)
                    + Self::type_complexity_inner(v, depth + 1)
            }
            Type::Record(fields) => {
                1 + fields
                    .iter()
                    .map(|f| Self::type_complexity_inner(&f.value, depth + 1))
                    .sum::<usize>()
            }
            Type::Union(parts) | Type::Intersection(parts) => {
                1 + parts
                    .iter()
                    .map(|t| Self::type_complexity_inner(t, depth + 1))
                    .sum::<usize>()
            }
            Type::Generic { args, .. } => {
                1 + args
                    .iter()
                    .map(|t| Self::type_complexity_inner(t, depth + 1))
                    .sum::<usize>()
            }
            _ => 1,
        }
    }

    pub(in crate::inference) fn record_key_from_node(node: &Node<'_>) -> Option<RecordKey> {
        match node {
            Node::SymbolNode { .. } => {
                let sym = node.as_symbol_node()?;
                Some(RecordKey::Symbol(
                    String::from_utf8_lossy(sym.unescaped()).to_string(),
                ))
            }
            Node::StringNode { .. } => {
                let string = node.as_string_node()?;
                Some(RecordKey::String(
                    String::from_utf8_lossy(string.unescaped()).to_string(),
                ))
            }
            _ => {
                let raw = String::from_utf8_lossy(node.location().as_slice()).to_string();
                let label = raw.trim_end_matches(':');
                if !label.is_empty() && label != raw {
                    Some(RecordKey::Symbol(label.to_string()))
                } else {
                    None
                }
            }
        }
    }

    pub(in crate::inference) fn call_receiver_is_empty_hash_literal(
        call_node: &ruby_prism::CallNode<'_>,
    ) -> bool {
        call_node.receiver().is_some_and(|receiver| {
            receiver
                .as_hash_node()
                .is_some_and(|hash| hash.elements().is_empty())
        })
    }

    pub(in crate::inference) fn pattern_record_key_from_node(node: &Node<'_>) -> Option<RecordKey> {
        if let Some(key) = Self::record_key_from_node(node) {
            return Some(key);
        }
        let raw = String::from_utf8_lossy(node.location().as_slice()).to_string();
        let symbol = raw.trim_start_matches(':').trim_end_matches(':');
        if !symbol.is_empty()
            && symbol
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '!' | '?' | '='))
        {
            return Some(RecordKey::Symbol(symbol.to_string()));
        }
        None
    }

    pub(in crate::inference) fn receiver_is_singleton_dispatch(
        node: &Node<'_>,
        singleton_context: bool,
    ) -> bool {
        matches!(
            node,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) || (singleton_context && matches!(node, Node::SelfNode { .. }))
            || node.as_call_node().is_some_and(|call| {
                String::from_utf8_lossy(call.name().as_slice()) == "class"
                    && call
                        .receiver()
                        .is_some_and(|receiver| matches!(receiver, Node::SelfNode { .. }))
            })
    }

    pub(in crate::inference) fn apply_record_write(
        existing: Type,
        key: RecordKey,
        value: Type,
    ) -> Type {
        match existing {
            Type::Record(mut fields) => {
                if let Some(field) = fields.iter_mut().find(|field| field.key == key) {
                    field.value = value;
                    field.optional = false;
                } else {
                    fields.push(RecordField {
                        key,
                        value,
                        optional: false,
                    });
                }
                let projected_complexity = fields
                    .iter()
                    .map(|f| Self::type_complexity(&f.value))
                    .sum::<usize>();
                if projected_complexity > Self::TUPLE_PUSH_COMPLEXITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::TypeComplexity);
                    let key_ty = Type::from_type_vec(
                        fields
                            .iter()
                            .map(|f| Self::record_key_type(&f.key))
                            .collect(),
                    );
                    let value_ty =
                        Type::from_type_vec(fields.into_iter().map(|f| f.value).collect());
                    return Type::Hash(Some(Box::new(key_ty)), Some(Box::new(value_ty)));
                }
                Type::Record(fields)
            }
            Type::Hash(key_type, value_type) => {
                let merged_key = Self::merge_optional_boxed_type_refining_untyped(
                    key_type,
                    Self::record_key_type(&key),
                );
                let merged_value =
                    Self::merge_optional_boxed_type_refining_untyped(value_type, value);
                Type::Hash(
                    Some(Box::new(Self::cap_collection_growth_type(merged_key))),
                    Some(Box::new(Self::cap_collection_growth_type(merged_value))),
                )
            }
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| Self::apply_record_write(part, key.clone(), value.clone()))
                    .collect(),
            ),
            other => other,
        }
    }

    fn apply_dynamic_hash_write(existing: Type, key_type: Type, value: Type) -> Type {
        match existing {
            Type::Record(fields) if fields.is_empty() => Type::Hash(
                Some(Box::new(Self::cap_collection_growth_type(key_type))),
                Some(Box::new(Self::cap_collection_growth_type(value))),
            ),
            Type::Record(fields) => {
                let existing_key_type = Self::record_fields_key_type(&fields);
                let existing_value_type = Self::record_fields_value_type(fields);
                Type::Hash(
                    Some(Box::new(Self::cap_collection_growth_type(
                        existing_key_type.union_with(key_type),
                    ))),
                    Some(Box::new(Self::cap_collection_growth_type(
                        existing_value_type.union_with(value),
                    ))),
                )
            }
            Type::Hash(key, value_type) => Type::Hash(
                Some(Box::new(Self::cap_collection_growth_type(
                    Self::merge_optional_boxed_type_refining_untyped(key, key_type),
                ))),
                Some(Box::new(Self::cap_collection_growth_type(
                    Self::merge_optional_boxed_type_refining_untyped(value_type, value),
                ))),
            ),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| {
                        Self::apply_dynamic_hash_write(part, key_type.clone(), value.clone())
                    })
                    .collect(),
            ),
            other => other,
        }
    }

    fn apply_index_write(
        existing: Type,
        key: Option<RecordKey>,
        key_type: Type,
        value: Type,
    ) -> Type {
        match existing {
            Type::Tuple(_) | Type::Array(_) => {
                Self::apply_array_index_write(existing, key_type, value)
            }
            other => {
                if let Some(key) = key {
                    Self::apply_record_write(other, key, value)
                } else {
                    Self::apply_dynamic_hash_write(other, key_type, value)
                }
            }
        }
    }

    pub(in crate::inference) fn record_key_type(key: &RecordKey) -> Type {
        match key {
            RecordKey::Symbol(name) => Type::LiteralSymbol(Sym::new(name)),
            RecordKey::String(name) => Type::LiteralString(name.clone()),
        }
    }

    pub(in crate::inference) fn upsert_record_field(
        fields: &mut Vec<RecordField>,
        field: RecordField,
    ) {
        if let Some(existing) = fields.iter_mut().find(|f| f.key == field.key) {
            *existing = field;
        } else {
            fields.push(field);
        }
    }

    pub(in crate::inference) fn unwrap_index_write_receiver<'src>(
        mut node: Node<'src>,
    ) -> Node<'src> {
        loop {
            if let Node::ParenthesesNode { .. } = &node
                && let Some(body) = node.as_parentheses_node().and_then(|paren| paren.body())
            {
                node = body;
                continue;
            } else if let Node::StatementsNode { .. } = &node
                && let Some(inner) = node
                    .as_statements_node()
                    .and_then(|statements| statements.body().iter().last())
            {
                node = inner;
                continue;
            } else if let Node::ElseNode { .. } = &node
                && let Some(inner) = node
                    .as_else_node()
                    .and_then(|else_node| else_node.statements())
                    .and_then(|statements| statements.body().iter().last())
            {
                node = inner;
                continue;
            }
            return node;
        }
    }

    fn apply_index_write_through_if_receiver(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        key_node: Option<&Node<'_>>,
        result_type: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let if_node = receiver.as_if_node().expect("must be IfNode");
        self.infer_node_type(class_name, &if_node.predicate(), parse_result, scope);
        let narrowing = self.extract_condition_narrowing(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
            self.supports_pattern_matching(),
        );
        let mut then_scope = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            &if_node.predicate(),
            ConditionOutcome::Truthy,
            parse_result,
            &mut then_scope,
        );
        if let Some(n) = &narrowing
            && let Some(ty) = &n.then_ty
        {
            then_scope.narrow_subject(&n.subject, ty.clone());
        }
        self.apply_compound_branch_narrowings(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
            &mut then_scope,
            true,
        );
        if let Some(statements) = if_node.statements()
            && let Some(then_recv) = statements.body().iter().last()
        {
            self.apply_index_write_to_expression_receiver(
                class_name,
                &then_recv,
                key_node,
                result_type.clone(),
                parse_result,
                &mut then_scope,
            );
        }
        let mut else_scope = scope.fork_for_branch();
        self.apply_condition_effects(
            class_name,
            &if_node.predicate(),
            ConditionOutcome::Falsy,
            parse_result,
            &mut else_scope,
        );
        if let Some(n) = &narrowing
            && let Some(ty) = &n.else_ty
        {
            else_scope.narrow_subject(&n.subject, ty.clone());
        }
        self.apply_compound_branch_narrowings(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
            &mut else_scope,
            false,
        );
        if let Some(else_clause) = if_node.subsequent() {
            let else_recv = match &else_clause {
                Node::ElseNode { .. } => else_clause
                    .as_else_node()
                    .and_then(|else_node| else_node.statements())
                    .and_then(|statements| statements.body().iter().last()),
                _ => Some(else_clause),
            };
            if let Some(else_recv) = else_recv {
                self.apply_index_write_to_expression_receiver(
                    class_name,
                    &else_recv,
                    key_node,
                    result_type,
                    parse_result,
                    &mut else_scope,
                );
            }
        }
        *scope = self.merge_scope_locals(scope, &then_scope, &else_scope);
    }

    fn apply_index_write_to_expression_receiver(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        key_node: Option<&Node<'_>>,
        result_type: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        match receiver {
            Node::ParenthesesNode { .. } => {
                if let Some(body) = receiver
                    .as_parentheses_node()
                    .and_then(|paren| paren.body())
                {
                    self.apply_index_write_to_expression_receiver(
                        class_name,
                        &body,
                        key_node,
                        result_type,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::StatementsNode { .. } => {
                if let Some(inner) = receiver
                    .as_statements_node()
                    .and_then(|statements| statements.body().iter().last())
                {
                    self.apply_index_write_to_expression_receiver(
                        class_name,
                        &inner,
                        key_node,
                        result_type,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::ElseNode { .. } => {
                if let Some(inner) = receiver
                    .as_else_node()
                    .and_then(|else_node| else_node.statements())
                    .and_then(|statements| statements.body().iter().last())
                {
                    self.apply_index_write_to_expression_receiver(
                        class_name,
                        &inner,
                        key_node,
                        result_type,
                        parse_result,
                        scope,
                    );
                }
            }
            Node::IfNode { .. } => {
                self.apply_index_write_through_if_receiver(
                    class_name,
                    receiver,
                    key_node,
                    result_type,
                    parse_result,
                    scope,
                );
            }
            _ => {
                let Some(key_node) = key_node else {
                    return;
                };
                if let Some((target, existing)) =
                    self.resolve_alias_assignment_source(class_name, receiver, parse_result, scope)
                {
                    self.apply_index_write_to_alias_target(
                        class_name,
                        scope,
                        (target, existing),
                        IndexWriteKey {
                            node: key_node,
                            slice: false,
                            known_type: None,
                        },
                        result_type,
                        parse_result,
                    );
                }
            }
        }
    }

    pub(in crate::inference) fn apply_index_write_side_effect(
        &mut self,
        class_name: &str,
        receiver: Option<Node<'_>>,
        arguments: Option<ruby_prism::ArgumentsNode<'_>>,
        result_type: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        self.apply_index_write_side_effect_with_key_type(
            class_name,
            receiver,
            arguments,
            None,
            result_type,
            parse_result,
            scope,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn apply_index_write_side_effect_with_key_type(
        &mut self,
        class_name: &str,
        receiver: Option<Node<'_>>,
        arguments: Option<ruby_prism::ArgumentsNode<'_>>,
        known_key_type: Option<Type>,
        result_type: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(receiver_node) = receiver else {
            return;
        };
        let receiver_node = Self::unwrap_index_write_receiver(receiver_node);
        let key_node = arguments
            .as_ref()
            .and_then(|args| args.arguments().iter().next());
        if let Node::IfNode { .. } = receiver_node {
            self.apply_index_write_through_if_receiver(
                class_name,
                &receiver_node,
                key_node.as_ref(),
                result_type,
                parse_result,
                scope,
            );
            return;
        }
        if let Some((target, existing)) =
            self.resolve_alias_assignment_source(class_name, &receiver_node, parse_result, scope)
        {
            let Some(key_node) = key_node else {
                return;
            };
            let slice = arguments.as_ref().is_some_and(|args| {
                Self::index_write_is_slice(&args.arguments().iter().collect::<Vec<_>>())
            });
            self.apply_index_write_to_alias_target(
                class_name,
                scope,
                (target, existing),
                IndexWriteKey {
                    node: &key_node,
                    slice,
                    known_type: known_key_type,
                },
                result_type,
                parse_result,
            );
            return;
        }

        self.apply_indexed_receiver_index_write_side_effect(
            class_name,
            &receiver_node,
            arguments,
            result_type,
            parse_result,
            scope,
        );
    }

    /// `a[start, length] = v` and `a[range] = v` replace a slice rather than one element.
    pub(in crate::inference) fn index_write_is_slice(arg_nodes: &[Node<'_>]) -> bool {
        match arg_nodes {
            [_, _, _] => true,
            [key, _] => matches!(key, Node::RangeNode { .. }),
            _ => false,
        }
    }

    pub(in crate::inference) fn apply_index_write_to_alias_target(
        &mut self,
        class_name: &str,
        scope: &mut Scope,
        target_and_existing: (AliasTarget, Type),
        key: IndexWriteKey<'_, '_>,
        result_type: Type,
        parse_result: &ParseResult<'_>,
    ) {
        let (target, existing) = target_and_existing;
        if key.slice && matches!(existing, Type::Tuple(_) | Type::Array(_)) {
            let new_type = Self::apply_array_slice_write(existing.clone(), result_type);
            self.write_alias_target(class_name, scope, &target, &existing, new_type);
            return;
        }
        let IndexWriteKey {
            node: key_node,
            known_type,
            ..
        } = key;
        let key = Self::record_key_from_node(key_node);
        let key_type = key
            .as_ref()
            .map(Self::record_key_type)
            .or(known_type)
            .unwrap_or_else(|| self.infer_node_type(class_name, key_node, parse_result, scope));
        self.write_indexed_alias_value(
            class_name,
            scope,
            (target, existing),
            (key, key_type),
            result_type,
        );
    }

    fn write_indexed_alias_value(
        &mut self,
        class_name: &str,
        scope: &mut Scope,
        target_and_existing: (AliasTarget, Type),
        key_and_type: (Option<RecordKey>, Type),
        result_type: Type,
    ) {
        let (target, existing) = target_and_existing;
        let (key, key_type) = key_and_type;
        let new_type = Self::apply_index_write(existing.clone(), key, key_type, result_type);
        self.write_alias_target(class_name, scope, &target, &existing, new_type);
    }

    fn indexed_alias_access<'src>(
        &mut self,
        class_name: &str,
        node: &Node<'src>,
        parse_result: &ParseResult<'src>,
        scope: &Scope,
    ) -> Option<(AliasTarget, Type, Option<RecordKey>, Type, Type)> {
        let Node::CallNode { .. } = node else {
            return None;
        };
        let call = node.as_call_node()?;
        if String::from_utf8_lossy(call.name().as_slice()) != "[]" || call.block().is_some() {
            return None;
        }
        let container_node = call.receiver()?;
        let (target, existing) =
            self.resolve_alias_assignment_source(class_name, &container_node, parse_result, scope)?;
        let args = call.arguments()?;
        let arg_nodes: Vec<Node<'src>> = args.arguments().iter().collect();
        let [key_node] = arg_nodes.as_slice() else {
            return None;
        };
        let key = Self::record_key_from_node(key_node);
        let key_type = key
            .as_ref()
            .map(Self::record_key_type)
            .unwrap_or_else(|| self.infer_node_type(class_name, key_node, parse_result, scope));
        let value_type =
            self.infer_index_current_type(class_name, &existing, &arg_nodes, parse_result, scope);
        let value_type = Self::without_nil(&value_type).unwrap_or_else(|| value_type.clone());
        Some((target, existing, key, key_type, value_type))
    }

    fn apply_indexed_receiver_index_write_side_effect(
        &mut self,
        class_name: &str,
        indexed_receiver: &Node<'_>,
        arguments: Option<ruby_prism::ArgumentsNode<'_>>,
        result_type: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<()> {
        let (target, existing, outer_key, outer_key_type, current_value_type) =
            self.indexed_alias_access(class_name, indexed_receiver, parse_result, scope)?;
        let arguments = arguments?;
        let inner_key_node = arguments.arguments().iter().next()?;
        let inner_key = Self::record_key_from_node(&inner_key_node);
        let inner_key_type = inner_key
            .as_ref()
            .map(Self::record_key_type)
            .unwrap_or_else(|| {
                self.infer_node_type(class_name, &inner_key_node, parse_result, scope)
            });
        let updated_value =
            Self::apply_index_write(current_value_type, inner_key, inner_key_type, result_type);
        self.write_indexed_alias_value(
            class_name,
            scope,
            (target, existing),
            (outer_key, outer_key_type),
            updated_value,
        );
        Some(())
    }

    pub(in crate::inference) fn apply_receiver_mutating_call_side_effect(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        if !Self::is_receiver_mutating_collection_method(&method_name) {
            return;
        }

        let Some(receiver) = call_node.receiver() else {
            return;
        };
        if method_name == "clear"
            && !scope.singleton_dispatch
            && call_node
                .arguments()
                .is_none_or(|arguments| arguments.arguments().is_empty())
            && !self.array_clear_has_ruby_override()
            && let Some(ivar_read) = receiver.as_instance_variable_read_node()
        {
            let ivar_name = String::from_utf8_lossy(ivar_read.name().as_slice()).to_string();
            if let Some(current) = self.current_ivar_type(class_name, scope, &ivar_name)
                && let Some(summary) = Self::array_summary_after_clear(&current)
            {
                scope.set_self_fact(&ivar_name, Type::Tuple(Vec::new()));
                self.registry
                    .replace_ivar_type(class_name, &ivar_name, summary);
            }
            return;
        }
        if let Some((target, existing)) =
            self.resolve_alias_assignment_source(class_name, &receiver, parse_result, scope)
        {
            let Some(mut new_type) = self.mutating_receiver_type_for_call(
                class_name,
                &existing,
                call_node,
                &method_name,
                parse_result,
                scope,
            ) else {
                return;
            };
            // An ivar this method did not write keeps its value outside the block's flow, so a
            // block or loop body that may run any number of times appends to an array of any
            // length here, as the join after the body does for a local.
            if let AliasTarget::Ivar(name) = &target
                && scope.jump_entry_locals.is_some()
                && !scope.self_facts.contains_key(name)
                && Self::is_array_or_nil(&existing)
                && let Some(Type::Tuple(appended)) = self.mutating_receiver_type_for_call(
                    class_name,
                    &Type::Tuple(Vec::new()),
                    call_node,
                    &method_name,
                    parse_result,
                    scope,
                )
                && !appended.is_empty()
            {
                new_type = Self::array_of_any_length(&existing, appended);
            }
            self.write_alias_target(class_name, scope, &target, &existing, new_type);
            return;
        }
        if scope.singleton_dispatch
            && let Some(ivar_read) = receiver.as_instance_variable_read_node()
        {
            self.record_pending_ivar_append(
                class_name,
                &ivar_read,
                call_node,
                &method_name,
                parse_result,
                scope,
            );
            return;
        }

        self.apply_indexed_receiver_mutating_call_side_effect(
            class_name,
            &receiver,
            call_node,
            &method_name,
            parse_result,
            scope,
        );
    }

    fn apply_indexed_receiver_mutating_call_side_effect(
        &mut self,
        class_name: &str,
        indexed_receiver: &Node<'_>,
        mutating_call: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<()> {
        let (target, existing, key, key_type, current_value_type) =
            self.indexed_alias_access(class_name, indexed_receiver, parse_result, scope)?;
        let new_value_type = self.mutating_receiver_type_for_call(
            class_name,
            &current_value_type,
            mutating_call,
            method_name,
            parse_result,
            scope,
        )?;
        self.write_indexed_alias_value(
            class_name,
            scope,
            (target, existing),
            (key, key_type),
            new_value_type,
        );
        Some(())
    }

    pub(in crate::inference) fn is_receiver_mutating_collection_method(method_name: &str) -> bool {
        matches!(
            method_name,
            "map!"
                | "collect!"
                | "compact!"
                | "flatten!"
                | "<<"
                | "push"
                | "append"
                | "concat"
                | "select!"
                | "filter!"
                | "reject!"
                | "delete_if"
                | "keep_if"
                | "shift"
                | "pop"
                | "delete"
                | "delete_at"
                | "slice!"
                | "unshift"
                | "prepend"
                | "insert"
                | "replace"
                | "clear"
                | "fill"
                | "store"
                | "transform_values!"
                | "transform_keys!"
                | "add"
                | "merge!"
                | "update"
                | "merge"
                | "subtract"
        ) || Self::is_array_mutating_identity_method(method_name)
    }

    pub(in crate::inference) fn array_clear_has_ruby_override(&self) -> bool {
        self.instance_method_has_source_override("Array", "clear")
    }

    pub(in crate::inference) fn array_map_has_ruby_override(&self) -> bool {
        self.instance_method_has_source_override("Array", "map")
    }

    fn array_summary_after_clear(receiver_type: &Type) -> Option<Type> {
        match receiver_type {
            Type::Union(parts) => {
                let cleared = parts
                    .iter()
                    .map(Self::array_summary_after_clear)
                    .collect::<Option<Vec<_>>>()?;
                Some(Type::from_type_vec_preserve_untyped(cleared))
            }
            Type::Array(_) | Type::Tuple(_) => Some(Self::rebuild_array_with_elem(
                receiver_type,
                &Self::extract_element_type(receiver_type),
            )),
            _ => None,
        }
    }

    pub(in crate::inference) fn is_string_mutating_write_method(method_name: &str) -> bool {
        matches!(
            method_name,
            "<<" | "concat" | "insert" | "prepend" | "replace"
        )
    }

    fn mutating_receiver_type_for_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if method_name == "clear"
            && call_node
                .arguments()
                .is_none_or(|arguments| arguments.arguments().is_empty())
            && !self.array_clear_has_ruby_override()
            && Self::is_array_like_type(receiver_type)
        {
            return Some(Type::Tuple(Vec::new()));
        }

        if method_name == "fill" && Self::is_array_like_type(receiver_type) {
            return self.resolve_array_fill_call(
                class_name,
                receiver_type,
                call_node,
                parse_result,
                scope,
            );
        }

        if method_name == "compact!" && call_node.block().is_none() {
            return match receiver_type {
                Type::Tuple(_) | Type::Array(_) => Some(Self::compacted_array_type(receiver_type)),
                Type::Record(_) | Type::Hash(_, _) => Some(Self::compact_hash_type(receiver_type)),
                _ => None,
            };
        }

        if method_name == "flatten!" && call_node.block().is_none() {
            return match receiver_type {
                Type::Tuple(_) | Type::Array(_) => self.flatten_call_result(
                    class_name,
                    receiver_type,
                    call_node,
                    parse_result,
                    scope,
                ),
                _ => None,
            };
        }

        if method_name == "delete" {
            if Self::is_array_like_type(receiver_type) {
                return self.array_delete_receiver_type(
                    class_name,
                    receiver_type,
                    call_node,
                    parse_result,
                    scope,
                );
            }
            if Self::type_is_hash_like(receiver_type) {
                return self.hash_delete_receiver_type(
                    class_name,
                    receiver_type,
                    call_node,
                    parse_result,
                    scope,
                );
            }
        }

        if Self::type_is_hash_like(receiver_type) {
            match method_name {
                "store" if call_node.block().is_none() => {
                    return self.hash_store_receiver_type(
                        class_name,
                        receiver_type,
                        call_node,
                        parse_result,
                        scope,
                    );
                }
                "merge!" | "update" => {
                    return self.resolve_hash_merge(
                        class_name,
                        receiver_type,
                        call_node,
                        parse_result,
                        scope,
                    );
                }
                "replace" if call_node.block().is_none() => {
                    return self.resolve_hash_replace(class_name, call_node, parse_result, scope);
                }
                _ => {}
            }
        }

        if call_node.block().is_none()
            && matches!(method_name, "shift" | "pop" | "delete_at" | "slice!")
            && Self::is_array_like_type(receiver_type)
        {
            return self.array_extract_receiver_type(
                class_name,
                receiver_type,
                call_node,
                method_name,
                parse_result,
                scope,
            );
        }

        if call_node.block().is_none()
            && matches!(
                method_name,
                "<<" | "push" | "append" | "concat" | "unshift" | "prepend" | "insert" | "replace"
            )
            && Self::is_array_like_type(receiver_type)
        {
            return self.array_mutating_write_receiver_type(
                class_name,
                receiver_type,
                call_node,
                method_name,
                parse_result,
                scope,
            );
        }

        if call_node.block().is_none()
            && Self::is_string_mutating_write_method(method_name)
            && matches!(receiver_type, Type::String | Type::LiteralString(_))
        {
            // `String#<<`/`concat`/`insert`/`prepend`/`replace` return `self`, but they mutate the contents, so a literal receiver (`s = ""`) is no longer accurate afterward.
            // Widen to the base `String` type rather than echoing the stale pre-mutation literal.
            return Some(Type::String);
        }

        if call_node.block().is_none()
            && Self::type_is_set_like(receiver_type)
            && let Some(set_type) = self.resolve_set_mutating_call(
                class_name,
                receiver_type,
                call_node,
                method_name,
                parse_result,
                scope,
            )
        {
            return Some(set_type);
        }

        if Self::is_array_mutating_identity_method(method_name) {
            return Self::array_mutating_identity_receiver_type(receiver_type, method_name);
        }

        if let Some(block) = call_node.block().and_then(|block| block.as_block_node()) {
            return self.mutating_receiver_type_from_block(
                class_name,
                receiver_type,
                method_name,
                &block,
                parse_result,
                scope,
            );
        }

        let sym_name = Self::block_argument_symbol_name(call_node)?;
        self.mutating_receiver_type_from_symbol_proc(receiver_type, method_name, &sym_name)
    }

    fn mutating_receiver_type_from_block(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if matches!(method_name, "map!" | "collect!") {
            let elem_type = Self::static_tuple_row_element_type(receiver_type)
                .unwrap_or_else(|| Self::enumerable_element_type(receiver_type));
            let param_types = Self::array_block_param_types(
                receiver_type,
                &elem_type,
                Self::block_positional_param_count(block),
            );
            let (block_return, _, _) = self.infer_block_return_with_scope_and_param_types(
                class_name,
                block,
                &param_types,
                parse_result,
                scope,
            );
            return Some(Type::Array(Some(Box::new(block_return))));
        }

        if method_name == "transform_values!" {
            let (_, value_type) = Self::exact_key_value_types_of(receiver_type);
            let (block_return, _, _) = self.infer_block_return_with_scope_and_param_types(
                class_name,
                block,
                std::slice::from_ref(&value_type),
                parse_result,
                scope,
            );
            return Self::rebuild_hash_with_value_type(receiver_type, &block_return);
        }

        if method_name == "transform_keys!" {
            let (key_type, _) = Self::exact_key_value_types_of(receiver_type);
            let (block_return, _, _) = self.infer_block_return_with_scope_and_param_types(
                class_name,
                block,
                std::slice::from_ref(&key_type),
                parse_result,
                scope,
            );
            return Self::rebuild_hash_with_key_type(receiver_type, &block_return);
        }

        let hash_filter_result = if matches!(
            method_name,
            "select!" | "filter!" | "reject!" | "delete_if" | "keep_if"
        ) {
            Self::hash_filter_receiver_type(receiver_type)
        } else {
            None
        };
        if let Some(result) = hash_filter_result {
            return Some(result);
        }

        Self::array_filter_keeps_predicate_true(method_name)?;
        if !Self::is_exact_array_like(receiver_type) {
            return None;
        }
        let elem_type = Self::static_tuple_row_element_type(receiver_type)
            .unwrap_or_else(|| Self::extract_element_type(receiver_type));
        let param_types = Self::array_block_param_types(
            receiver_type,
            &elem_type,
            Self::block_positional_param_count(block),
        );
        let (_, _, block_scope) = self.infer_block_return_with_scope_and_param_types(
            class_name,
            block,
            &param_types,
            parse_result,
            scope,
        );
        self.refine_array_filter_type_from_block(
            class_name,
            receiver_type,
            method_name,
            block,
            parse_result,
            &block_scope,
            &elem_type,
        )
        .or_else(|| Some(Self::rebuild_array_with_elem(receiver_type, &elem_type)))
    }

    fn mutating_receiver_type_from_symbol_proc(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        sym_name: &str,
    ) -> Option<Type> {
        let receiver_type = Self::normalize_union_receiver(receiver_type);
        let elem_type = Self::extract_element_type(&receiver_type);

        if matches!(method_name, "map!" | "collect!") {
            let mapped = self.resolve_symbol_proc_return_type(&elem_type, sym_name);
            return Some(Type::Array(Some(Box::new(mapped))));
        }

        if method_name == "transform_values!" {
            return self.rebuild_hash_transform_values_symbol_proc(&receiver_type, sym_name);
        }

        if method_name == "transform_keys!" {
            return self.rebuild_hash_transform_keys_symbol_proc(&receiver_type, sym_name);
        }

        let hash_filter_result = if matches!(
            method_name,
            "select!" | "filter!" | "reject!" | "delete_if" | "keep_if"
        ) {
            Self::hash_filter_receiver_type(&receiver_type)
        } else {
            None
        };
        if let Some(result) = hash_filter_result {
            return Some(result);
        }

        if Self::array_filter_keeps_predicate_true(method_name).is_some()
            && Self::is_exact_array_like(&receiver_type)
            && let Some(result) =
                self.refine_symbol_proc_filter_call_return(&receiver_type, method_name, sym_name)
        {
            return Self::without_nil(&result);
        }

        None
    }

    fn hash_store_receiver_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let args = call_node.arguments()?;
        let arg_nodes: Vec<_> = args.arguments().iter().collect();
        let [key_node, value_node] = arg_nodes.as_slice() else {
            return None;
        };
        let key = Self::record_key_from_node(key_node);
        let key_type = key
            .as_ref()
            .map(Self::record_key_type)
            .unwrap_or_else(|| self.infer_node_type(class_name, key_node, parse_result, scope));
        let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
        Some(Self::apply_index_write(
            receiver_type.clone(),
            key,
            key_type,
            value_type,
        ))
    }

    pub(in crate::inference) fn array_mutating_write_receiver_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();

        match method_name {
            "<<" => {
                let [arg_node] = arg_nodes.as_slice() else {
                    return None;
                };
                let arg_type = self.infer_node_type(class_name, arg_node, parse_result, scope);
                Some(Self::apply_array_push(receiver_type.clone(), arg_type))
            }
            "push" | "append" => {
                if let Some(parts) =
                    self.infer_splat_element_parts(class_name, &arg_nodes, parse_result, scope)
                {
                    let mut all_parts = Vec::with_capacity(parts.len() + 1);
                    all_parts.push(receiver_type.clone());
                    all_parts.extend(parts);
                    return Some(self.splat_array_capped(all_parts));
                }
                let arg_types =
                    self.infer_arg_node_types(class_name, &arg_nodes, parse_result, scope);
                Some(Self::apply_array_push_many(
                    receiver_type.clone(),
                    arg_types,
                ))
            }
            "unshift" | "prepend" => {
                let arg_types =
                    self.infer_arg_node_types(class_name, &arg_nodes, parse_result, scope);
                Some(Self::apply_array_unshift(receiver_type.clone(), arg_types))
            }
            "concat" => {
                let arg_types =
                    self.infer_arg_node_types(class_name, &arg_nodes, parse_result, scope);
                Some(Self::apply_array_concat_many(
                    receiver_type.clone(),
                    arg_types,
                ))
            }
            "insert" => {
                let [index_node, value_nodes @ ..] = arg_nodes.as_slice() else {
                    return None;
                };
                let index_type = self.infer_node_type(class_name, index_node, parse_result, scope);
                let arg_types =
                    self.infer_arg_node_types(class_name, value_nodes, parse_result, scope);
                Some(Self::apply_array_insert(
                    receiver_type.clone(),
                    &index_type,
                    arg_types,
                ))
            }
            "replace" => {
                let [arg_node] = arg_nodes.as_slice() else {
                    return None;
                };
                let arg_type = self.infer_node_type(class_name, arg_node, parse_result, scope);
                Some(Self::apply_array_replace(receiver_type.clone(), arg_type))
            }
            _ => None,
        }
    }

    fn infer_arg_node_types(
        &mut self,
        class_name: &str,
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Vec<Type> {
        let mut types = Vec::new();
        for arg in arg_nodes {
            if let Node::SplatNode { .. } = arg {
                let splat = arg.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    let inner = self.infer_node_type(class_name, &expr, parse_result, scope);
                    let inner = self.try_resolve_receiver_inline(class_name, &inner);
                    match self.splat_elements(&inner) {
                        SplatElements::Exact(elems) => types.extend(elems),
                        SplatElements::Open(elem) => types.push(elem),
                    }
                    continue;
                }
            }
            types.push(self.infer_node_type(class_name, arg, parse_result, scope));
        }
        types
    }

    fn array_extract_receiver_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        match method_name {
            "shift" | "pop" => {
                let take_first = method_name == "shift";
                match arg_nodes.as_slice() {
                    [] => Some(Self::array_remove_edge_receiver_type(
                        receiver_type,
                        take_first,
                        1,
                    )),
                    [count_node] => {
                        let count_type =
                            self.infer_node_type(class_name, count_node, parse_result, scope);
                        match count_type {
                            Type::LiteralInteger(value) if value >= 0 => {
                                let count = usize::try_from(value).ok()?;
                                Some(Self::array_remove_edge_receiver_type(
                                    receiver_type,
                                    take_first,
                                    count,
                                ))
                            }
                            _ => Some(Self::rebuild_array_with_elem(
                                receiver_type,
                                &Self::extract_element_type(receiver_type),
                            )),
                        }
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
                Some(Self::array_delete_at_receiver_type(
                    receiver_type,
                    &index_type,
                ))
            }
            "slice!" => self.array_slice_bang_receiver_type(
                class_name,
                receiver_type,
                &arg_nodes,
                parse_result,
                scope,
            ),
            _ => None,
        }
    }

    fn array_remove_edge_receiver_type(
        receiver_type: &Type,
        take_first: bool,
        count: usize,
    ) -> Type {
        match receiver_type {
            Type::Tuple(elems) => {
                let kept = if take_first {
                    elems.iter().skip(count).cloned().collect()
                } else {
                    let end = elems.len().saturating_sub(count);
                    elems[..end].to_vec()
                };
                Type::Tuple(kept)
            }
            Type::Array(Some(inner)) => Type::Array(Some(inner.clone())),
            Type::Array(None) => Type::Array(None),
            Type::Union(parts) => Self::union_preserving_array_variants(
                parts
                    .iter()
                    .map(|part| Self::array_remove_edge_receiver_type(part, take_first, count))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn array_delete_at_receiver_type(receiver_type: &Type, index_type: &Type) -> Type {
        match receiver_type {
            Type::Tuple(elems) => {
                let Type::LiteralInteger(index) = index_type else {
                    return Self::rebuild_array_with_elem(
                        receiver_type,
                        &Self::extract_element_type(receiver_type),
                    );
                };
                let len = i64::try_from(elems.len()).unwrap_or(i64::MAX);
                let normalized = if *index < 0 { len + *index } else { *index };
                let Ok(index) = usize::try_from(normalized) else {
                    return receiver_type.clone();
                };
                if index >= elems.len() {
                    return receiver_type.clone();
                }
                let mut kept = elems.clone();
                kept.remove(index);
                Type::Tuple(kept)
            }
            Type::Array(Some(inner)) => Type::Array(Some(inner.clone())),
            Type::Array(None) => Type::Array(None),
            Type::Union(parts) => Self::union_preserving_array_variants(
                parts
                    .iter()
                    .map(|part| Self::array_delete_at_receiver_type(part, index_type))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn array_delete_receiver_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        if arg_nodes.len() != 1 {
            return None;
        }
        let arg_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
        Some(Self::array_delete_value_receiver_type(
            receiver_type,
            &arg_type,
        ))
    }

    fn array_delete_value_receiver_type(receiver_type: &Type, arg_type: &Type) -> Type {
        match receiver_type {
            Type::Tuple(elems) => {
                let kept: Vec<Type> = elems
                    .iter()
                    .filter(|elem| *elem != arg_type)
                    .cloned()
                    .collect();
                if kept.len() == elems.len() {
                    receiver_type.clone()
                } else {
                    Type::Tuple(kept)
                }
            }
            Type::Array(Some(inner)) => Type::Array(Some(inner.clone())),
            Type::Array(None) => Type::Array(None),
            Type::Union(parts) => Self::union_preserving_array_variants(
                parts
                    .iter()
                    .map(|part| Self::array_delete_value_receiver_type(part, arg_type))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn hash_delete_receiver_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let arg_nodes: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        if arg_nodes.len() != 1 {
            return None;
        }
        let key_type = self.infer_node_type(class_name, &arg_nodes[0], parse_result, scope);
        Some(Self::hash_delete_receiver_type_from_key(
            receiver_type,
            &key_type,
        ))
    }

    fn hash_delete_receiver_type_from_key(receiver_type: &Type, key_type: &Type) -> Type {
        match receiver_type {
            Type::Record(fields) => {
                let Some(key) = Self::record_key_from_literal_type(key_type) else {
                    return receiver_type.clone();
                };
                Type::Record(
                    fields
                        .iter()
                        .filter(|field| field.key != key)
                        .cloned()
                        .collect(),
                )
            }
            Type::Hash(_, _) => receiver_type.clone(),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| Self::hash_delete_receiver_type_from_key(part, key_type))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    pub(in crate::inference) fn block_argument_symbol_name(
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Option<String> {
        let block_arg = call_node.block()?.as_block_argument_node()?;
        let expr = block_arg.expression()?;
        let sym = expr.as_symbol_node()?;
        Some(String::from_utf8_lossy(sym.unescaped()).to_string())
    }
}
